use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::process::Command;

use serde_json::Value;
use sha2::{Digest, Sha256};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_UPDATE_URL: &str = "https://api.github.com/repos/waricgo/DirectDesk/releases";

#[derive(Debug, Clone)]
pub struct UpdateCandidate {
    pub available: bool,
    pub current_version: String,
    pub latest_version: String,
    pub notes: String,
    pub download_url: String,
    pub sha256: Option<String>,
    pub size: Option<u64>,
    pub silent_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedSemver {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<String>,
}

fn parse_semver(raw: &str) -> Option<ParsedSemver> {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    let (core, pre) = match cleaned.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (cleaned, None),
    };
    let nums: Vec<u64> = core
        .split('.')
        .map(|s| s.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    if nums.len() < 2 {
        return None;
    }
    Some(ParsedSemver {
        major: nums[0],
        minor: nums[1],
        patch: *nums.get(2).unwrap_or(&0),
        pre: pre
            .map(|p| p.split('.').map(str::to_string).collect())
            .unwrap_or_default(),
    })
}

pub fn compare_semver(a: &str, b: &str) -> Ordering {
    let (Some(pa), Some(pb)) = (parse_semver(a), parse_semver(b)) else {
        return a.cmp(b);
    };
    let core_cmp = (pa.major, pa.minor, pa.patch).cmp(&(pb.major, pb.minor, pb.patch));
    if core_cmp != Ordering::Equal {
        return core_cmp;
    }
    match (pa.pre.is_empty(), pb.pre.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            let len = pa.pre.len().max(pb.pre.len());
            for i in 0..len {
                match (pa.pre.get(i), pb.pre.get(i)) {
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(ia), Some(ib)) => {
                        let cmp = match (ia.parse::<u64>().ok(), ib.parse::<u64>().ok()) {
                            (Some(na), Some(nb)) => na.cmp(&nb),
                            (Some(_), None) => Ordering::Less,
                            (None, Some(_)) => Ordering::Greater,
                            (None, None) => ia.cmp(ib),
                        };
                        if cmp != Ordering::Equal {
                            return cmp;
                        }
                    }
                    (None, None) => {}
                }
            }
            Ordering::Equal
        }
    }
}

fn extract_sha256_field(val: Option<&Value>) -> Option<String> {
    let s = val?.as_str()?.trim();
    if let Some(rest) = s.strip_prefix("sha256:").or_else(|| s.strip_prefix("SHA256:")) {
        if rest.len() == 64 && rest.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(rest.to_lowercase());
        }
    }
    if s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(s.to_lowercase());
    }
    None
}

fn extract_sha256_from_notes(notes: &str, asset_name: &str) -> Option<String> {
    let target = asset_name.to_lowercase();
    for line in notes.lines() {
        let lower = line.to_lowercase();
        if lower.contains(&target) {
            for token in lower.split_whitespace() {
                if token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Some(token.to_string());
                }
            }
        }
    }
    None
}

pub fn parse_update_info(json: &Value, current_version: &str) -> UpdateCandidate {
    let no_update = UpdateCandidate {
        available: false,
        current_version: current_version.to_string(),
        latest_version: current_version.to_string(),
        notes: String::new(),
        download_url: String::new(),
        sha256: None,
        size: None,
        silent_error: false,
    };

    if let Some(arr) = json.as_array() {
        let mut best: Option<UpdateCandidate> = None;
        for item in arr {
            if item.get("draft").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(tag) = item.get("tag_name").and_then(Value::as_str) else {
                continue;
            };
            let Some(assets) = item.get("assets").and_then(Value::as_array) else {
                continue;
            };
            let Some(asset) = assets.iter().find(|a| {
                a.get("name")
                    .and_then(Value::as_str)
                    .map(|n| n.to_lowercase().ends_with(".exe"))
                    .unwrap_or(false)
                    && a.get("browser_download_url").and_then(Value::as_str).is_some()
            }) else {
                continue;
            };

            let notes = item
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let asset_name = asset.get("name").and_then(Value::as_str).unwrap_or("");
            let sha = extract_sha256_field(asset.get("digest"))
                .or_else(|| extract_sha256_from_notes(&notes, asset_name));

            let is_newer_than_best = best
                .as_ref()
                .map(|b| compare_semver(tag, &b.latest_version) == Ordering::Greater)
                .unwrap_or(true);
            if is_newer_than_best {
                best = Some(UpdateCandidate {
                    available: compare_semver(tag, current_version) == Ordering::Greater,
                    current_version: current_version.to_string(),
                    latest_version: tag.trim_start_matches(['v', 'V']).to_string(),
                    notes,
                    download_url: asset["browser_download_url"]
                        .as_str()
                        .unwrap_or("")
                        .to_string(),
                    sha256: sha,
                    size: asset.get("size").and_then(Value::as_u64),
                    silent_error: false,
                });
            }
        }
        return best.unwrap_or(no_update);
    }

    if let Some(obj) = json.as_object() {
        let ver = obj
            .get("version")
            .or_else(|| obj.get("tag_name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let url = obj
            .get("windowsUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if ver.is_empty() || url.is_empty() {
            return no_update;
        }
        return UpdateCandidate {
            available: compare_semver(ver, current_version) == Ordering::Greater,
            current_version: current_version.to_string(),
            latest_version: ver.trim_start_matches(['v', 'V']).to_string(),
            notes: obj
                .get("notes")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
            download_url: url.to_string(),
            sha256: extract_sha256_field(obj.get("windowsSha256")),
            size: None,
            silent_error: false,
        };
    }

    no_update
}

pub fn check_for_updates(custom_url: Option<&str>) -> Result<UpdateCandidate, String> {
    let custom = custom_url.map(str::trim).filter(|s| !s.is_empty());
    let target = custom.unwrap_or(DEFAULT_UPDATE_URL);
    let resp = ureq::get(target)
        .set("User-Agent", &format!("DirectDesk/{APP_VERSION}"))
        .set("Accept", "application/vnd.github+json")
        .call();

    match resp {
        Ok(r) => {
            let val: Value = r
                .into_json()
                .map_err(|e| format!("Invalid update JSON: {e}"))?;
            Ok(parse_update_info(&val, APP_VERSION))
        }
        Err(ureq::Error::Status(404, _)) if custom.is_none() => Ok(UpdateCandidate {
            available: false,
            current_version: APP_VERSION.to_string(),
            latest_version: APP_VERSION.to_string(),
            notes: String::new(),
            download_url: String::new(),
            sha256: None,
            size: None,
            silent_error: true,
        }),
        Err(e) => {
            if custom.is_none() {
                Ok(UpdateCandidate {
                    available: false,
                    current_version: APP_VERSION.to_string(),
                    latest_version: APP_VERSION.to_string(),
                    notes: String::new(),
                    download_url: String::new(),
                    sha256: None,
                    size: None,
                    silent_error: true,
                })
            } else {
                Err(format!("{e}"))
            }
        }
    }
}

pub fn download_and_install_update<F>(info: &UpdateCandidate, mut on_progress: F) -> Result<(), String>
where
    F: FnMut(u8),
{
    if info.download_url.is_empty() {
        return Err("Missing download URL".to_string());
    }
    let resp = ureq::get(&info.download_url)
        .set("User-Agent", &format!("DirectDesk/{APP_VERSION}"))
        .call()
        .map_err(|e| format!("Download failed: {e}"))?;

    let total_bytes = resp
        .header("content-length")
        .and_then(|s| s.parse::<u64>().ok())
        .or(info.size)
        .unwrap_or(0);

    let safe_ver: String = info
        .latest_version
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' })
        .collect();
    let dest_path = std::env::temp_dir().join(format!("DirectDesk-update-{safe_ver}.exe"));
    let mut out = File::create(&dest_path).map_err(|e| format!("Create temp exe failed: {e}"))?;

    let mut reader = resp.into_reader();
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut received = 0u64;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Read stream failed: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])
            .map_err(|e| format!("Write temp exe failed: {e}"))?;
        received += n as u64;
        if total_bytes > 0 {
            let pct = ((received * 100) / total_bytes).min(99) as u8;
            on_progress(pct);
        }
    }
    drop(out);
    on_progress(100);

    if let Some(expected) = &info.sha256 {
        let actual = hex::encode(hasher.finalize());
        if !actual.eq_ignore_ascii_case(expected) {
            let _ = fs::remove_file(&dest_path);
            return Err("SHA-256 verification failed".to_string());
        }
    }

    let current_exe =
        std::env::current_exe().map_err(|e| format!("Failed to locate current exe: {e}"))?;
    let script_path =
        std::env::temp_dir().join(format!("directdesk-apply-{}.cmd", crate::crypto::now_ms()));
    let src_str = dest_path.to_string_lossy().replace('"', "\"\"");
    let dst_str = current_exe.to_string_lossy().replace('"', "\"\"");
    let script = format!(
        "@echo off\r\n\
         setlocal\r\n\
         set /a tries=0\r\n\
         :retry\r\n\
         timeout /t 1 /nobreak >nul\r\n\
         copy /y \"{src_str}\" \"{dst_str}\" >nul 2>&1\r\n\
         if errorlevel 1 (\r\n\
           set /a tries+=1\r\n\
           if %tries% LSS 20 goto retry\r\n\
           exit /b 1\r\n\
         )\r\n\
         del /f /q \"{src_str}\" >nul 2>&1\r\n\
         start \"\" \"{dst_str}\"\r\n\
         del /f /q \"%~f0\" >nul 2>&1\r\n"
    );
    fs::write(&script_path, script).map_err(|e| format!("Write updater script failed: {e}"))?;

    Command::new("cmd.exe")
        .args(["/C", &script_path.to_string_lossy()])
        .spawn()
        .map_err(|e| format!("Launch updater script failed: {e}"))?;

    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn semver_ordering_and_release_sha_extraction() {
        assert_eq!(compare_semver("2.0.0-alpha", "1.0.5-alpha"), Ordering::Greater);
        assert_eq!(compare_semver("2.0.0", "2.0.0-alpha"), Ordering::Greater);
        assert_eq!(compare_semver("v1.0.5-alpha", "1.0.5-alpha"), Ordering::Equal);

        let fake_sha = "d0f974c4cd01f4319443680ffc21905d3e3ce37ad6ae42b5445ae607f60e8645";
        let payload = json!([{
            "tag_name": "v2.0.0-alpha",
            "draft": false,
            "body": format!("Release notes\n{fake_sha}  DirectDesk-Windows-Portable.exe"),
            "assets": [{
                "name": "DirectDesk-Windows-Portable.exe",
                "browser_download_url": "https://example.invalid/DirectDesk-Windows-Portable.exe",
                "size": 10485760
            }]
        }]);
        let info = parse_update_info(&payload, "1.0.5-alpha");
        assert!(info.available);
        assert_eq!(info.latest_version, "2.0.0-alpha");
        assert_eq!(info.sha256.as_deref(), Some(fake_sha));
    }
}
