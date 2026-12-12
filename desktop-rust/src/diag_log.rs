use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const MAX_LOG_BYTES: u64 = 256 * 1024;
const MAX_LINE_CHARS: usize = 900;

static LOG_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static START_TIME: OnceLock<Instant> = OnceLock::new();

fn lock() -> &'static Mutex<()> {
    LOG_LOCK.get_or_init(|| Mutex::new(()))
}

fn elapsed_ms() -> u128 {
    START_TIME.get_or_init(Instant::now).elapsed().as_millis()
}

pub fn log_path() -> PathBuf {
    crate::config::config_path()
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("session.log")
}

pub fn init_session(role: &str) {
    let _ = START_TIME.get_or_init(Instant::now);
    let path = log_path();
    let _guard = lock().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let truncate = fs::metadata(&path)
        .map(|m| m.len() > MAX_LOG_BYTES)
        .unwrap_or(false);
    let mut opts = OpenOptions::new();
    opts.create(true).write(true);
    if truncate {
        opts.truncate(true);
    } else {
        opts.append(true);
    }
    if let Ok(mut f) = opts.open(&path) {
        let banner = format!(
            "\n=== DirectDesk v{} | os={}/{} | role={} ===\n",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            role
        );
        let _ = f.write_all(banner.as_bytes());
    }
}

pub fn log_line(role: &str, msg: &str) {
    let path = log_path();
    let ms = elapsed_ms();
    let clean: String = msg
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .take(MAX_LINE_CHARS)
        .collect();
    let line = format!("[+{ms}ms] [{role}] {clean}\n");
    let _guard = lock().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

pub fn read_recent_log(max_bytes: usize) -> String {
    let path = log_path();
    let _guard = lock().lock().unwrap_or_else(|e| e.into_inner());
    let Ok(bytes) = fs::read(&path) else {
        return "<empty>".to_string();
    };
    if bytes.is_empty() {
        return "<empty>".to_string();
    }
    if bytes.len() <= max_bytes {
        return String::from_utf8_lossy(&bytes).into_owned();
    }
    let mut start = bytes.len() - max_bytes;
    if let Some(nl_rel) = bytes[start..].iter().position(|&b| b == b'\n') {
        start += nl_rel + 1;
    }
    while start < bytes.len() && (bytes[start] & 0xC0) == 0x80 {
        start += 1;
    }
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

pub fn open_log_folder() {
    let path = log_path();
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let _ = fs::create_dir_all(dir);
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("explorer").arg(dir).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(dir).spawn();
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let _ = Command::new("xdg-open").arg(dir).spawn();
    }
}

/// Produces a compact, privacy-safe summary of an SDP (zero IPs, ports, ufrags, pwds, or fingerprints).
pub fn summarize_sdp(sdp: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut codec_pts: Vec<String> = Vec::new();
    let mut host_cands = 0u32;
    let mut srflx_cands = 0u32;
    let mut prflx_cands = 0u32;
    let mut relay_cands = 0u32;

    for raw in sdp.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("m=") {
            // Format: <media> <port> <proto> <fmt...>
            let mut toks = rest.split_whitespace();
            let media = toks.next().unwrap_or("?");
            let _port = toks.next();
            let proto = toks.next().unwrap_or("?");
            let fmts: Vec<&str> = toks.take(8).collect();
            parts.push(format!("m={media} <p> {proto} [{}]", fmts.join(",")));
        } else if matches!(
            line,
            "a=sendonly" | "a=recvonly" | "a=sendrecv" | "a=inactive"
        ) {
            parts.push(line.to_string());
        } else if let Some(rest) = line.strip_prefix("a=rtpmap:") {
            let lower = rest.to_ascii_lowercase();
            if lower.contains("h264") || lower.contains("opus") {
                if let Some((pt, _)) = rest.split_once(' ') {
                    codec_pts.push(pt.to_string());
                }
                parts.push(format!("rtpmap:{rest}"));
            }
        } else if let Some(rest) = line.strip_prefix("a=fmtp:") {
            let pt = rest.split_whitespace().next().unwrap_or("");
            let lower = rest.to_ascii_lowercase();
            if codec_pts.iter().any(|p| p == pt)
                || lower.contains("profile-level-id")
                || lower.contains("useinbandfec")
            {
                parts.push(format!("fmtp:{rest}"));
            }
        } else if line.starts_with("a=candidate:") {
            let mut prev_typ = false;
            for tok in line.split_whitespace() {
                if prev_typ {
                    match tok {
                        "host" => host_cands += 1,
                        "srflx" => srflx_cands += 1,
                        "prflx" => prflx_cands += 1,
                        "relay" => relay_cands += 1,
                        _ => {}
                    }
                    break;
                }
                if tok == "typ" {
                    prev_typ = true;
                }
            }
        }
    }

    parts.push(format!(
        "cands(host={host_cands},srflx={srflx_cands},prflx={prflx_cands},relay={relay_cands})"
    ));
    parts.join(" | ")
}

fn nal_name(nal_type: u8) -> &'static str {
    match nal_type {
        1 => "SLICE",
        5 => "IDR",
        6 => "SEI",
        7 => "SPS",
        8 => "PPS",
        9 => "AUD",
        _ => "NAL",
    }
}

pub fn summarize_h264_nals(annex_b: &[u8]) -> String {
    let mut nals: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i + 3 < annex_b.len() && nals.len() < 8 {
        let sc_len = if i + 4 <= annex_b.len()
            && annex_b[i] == 0
            && annex_b[i + 1] == 0
            && annex_b[i + 2] == 0
            && annex_b[i + 3] == 1
        {
            4
        } else if annex_b[i] == 0 && annex_b[i + 1] == 0 && annex_b[i + 2] == 1 {
            3
        } else {
            i += 1;
            continue;
        };
        if i + sc_len < annex_b.len() {
            let nt = annex_b[i + sc_len] & 0x1F;
            nals.push(format!("{}({nt})", nal_name(nt)));
        }
        i += sc_len + 1;
    }
    format!("bytes={} nals=[{}]", annex_b.len(), nals.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_sdp_redacts_ips_and_keeps_codecs() {
        let sample = "\
v=0
o=- 12345 2 IN IP4 192.168.1.42
s=-
c=IN IP4 203.0.113.99
t=0 0
a=ice-ufrag:secretUfrag123
a=ice-pwd:secretPassword456
a=fingerprint:sha-256 AA:BB:CC:DD
m=video 54321 UDP/TLS/RTP/SAVPF 96 97
a=sendonly
a=rtpmap:96 H264/90000
a=fmtp:96 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f
a=rtpmap:97 VP8/90000
a=candidate:1 1 udp 2130706431 192.168.1.42 54321 typ host
a=candidate:2 1 udp 1694498815 203.0.113.99 54321 typ srflx raddr 192.168.1.42 rport 54321
";
        let out = summarize_sdp(sample);
        assert!(!out.contains("192.168.1.42"));
        assert!(!out.contains("203.0.113.99"));
        assert!(!out.contains("54321"));
        assert!(!out.contains("secretUfrag123"));
        assert!(!out.contains("secretPassword456"));
        assert!(!out.contains("AA:BB:CC:DD"));
        assert!(out.contains("m=video <p> UDP/TLS/RTP/SAVPF [96,97]"));
        assert!(out.contains("a=sendonly"));
        assert!(out.contains("rtpmap:96 H264/90000"));
        assert!(out.contains("cands(host=1,srflx=1,prflx=0,relay=0)"));
    }

    #[test]
    fn summarize_h264_nals_parses_annex_b() {
        let buf = [
            0, 0, 0, 1, 0x67, 0x42, 0xE0, 0x1F, // SPS (7)
            0, 0, 0, 1, 0x68, 0xCE, 0x3C, 0x80, // PPS (8)
            0, 0, 1, 0x65, 0x88, 0x84, // IDR (5)
        ];
        let s = summarize_h264_nals(&buf);
        assert_eq!(s, "bytes=22 nals=[SPS(7),PPS(8),IDR(5)]");
    }
}
