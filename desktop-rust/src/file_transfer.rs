use std::fs;
use std::path::PathBuf;

use crate::crypto::sha256_hex;
use crate::protocol::{FileChunkHeader, FILE_CHUNK_SIZE};

pub fn encode_file_frame(header: &FileChunkHeader, payload: &[u8]) -> Result<Vec<u8>, String> {
    let header_bytes =
        serde_json::to_vec(header).map_err(|e| format!("header json error: {e}"))?;
    if header_bytes.len() > u16::MAX as usize {
        return Err("file header too large".to_string());
    }
    let mut out = Vec::with_capacity(2 + header_bytes.len() + payload.len());
    out.extend_from_slice(&(header_bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(&header_bytes);
    out.extend_from_slice(payload);
    Ok(out)
}

pub fn decode_file_frame(frame: &[u8]) -> Result<(FileChunkHeader, &[u8]), String> {
    if frame.len() < 2 {
        return Err("corrupt file frame: too short".to_string());
    }
    let header_len = u16::from_be_bytes([frame[0], frame[1]]) as usize;
    if frame.len() < 2 + header_len {
        return Err("corrupt file frame: truncated header".to_string());
    }
    let header: FileChunkHeader = serde_json::from_slice(&frame[2..2 + header_len])
        .map_err(|e| format!("corrupt file header json: {e}"))?;
    Ok((header, &frame[2 + header_len..]))
}

pub fn chunk_bytes_for_transfer(
    transfer_id: &str,
    bytes: &[u8],
    chunk_size: usize,
) -> Result<Vec<(Vec<u8>, u64, u64)>, String> {
    let total_size = bytes.len() as u64;
    let full_sha = sha256_hex(bytes);
    if bytes.is_empty() {
        let header = FileChunkHeader {
            transfer_id: transfer_id.to_string(),
            offset: 0,
            total_size: 0,
            eof: true,
            sha256: Some(full_sha),
        };
        return Ok(vec![(encode_file_frame(&header, &[])?, 0, 0)]);
    }

    let step = chunk_size.max(1024);
    let mut frames = Vec::with_capacity(bytes.len().div_ceil(step));
    let mut offset = 0usize;
    while offset < bytes.len() {
        let end = (offset + step).min(bytes.len());
        let eof = end >= bytes.len();
        let header = FileChunkHeader {
            transfer_id: transfer_id.to_string(),
            offset: offset as u64,
            total_size,
            eof,
            sha256: if eof { Some(full_sha.clone()) } else { None },
        };
        let frame = encode_file_frame(&header, &bytes[offset..end])?;
        frames.push((frame, end as u64, total_size));
        offset = end;
    }
    Ok(frames)
}

pub struct FileReassembler {
    pub transfer_id: String,
    pub file_name: String,
    pub expected_size: u64,
    pub expected_sha256: String,
    buffer: Vec<u8>,
}

impl FileReassembler {
    pub fn new(
        transfer_id: String,
        file_name: String,
        expected_size: u64,
        expected_sha256: String,
    ) -> Self {
        let cap = (expected_size as usize).min(64 * 1024 * 1024);
        Self {
            transfer_id,
            file_name,
            expected_size,
            expected_sha256,
            buffer: Vec::with_capacity(cap),
        }
    }

    pub fn add_frame(
        &mut self,
        header: &FileChunkHeader,
        payload: &[u8],
    ) -> Result<(bool, f32), String> {
        if header.transfer_id != self.transfer_id {
            return Err("mismatched transferId".to_string());
        }
        self.buffer.extend_from_slice(payload);
        let progress = if self.expected_size > 0 {
            (self.buffer.len() as f32 / self.expected_size as f32).clamp(0.0, 1.0)
        } else {
            1.0
        };
        Ok((header.eof, progress))
    }

    pub fn finalize(self) -> Result<Vec<u8>, String> {
        if self.buffer.len() as u64 != self.expected_size {
            return Err(format!(
                "size mismatch: expected {}, got {}",
                self.expected_size,
                self.buffer.len()
            ));
        }
        let actual_sha = sha256_hex(&self.buffer);
        if !actual_sha.eq_ignore_ascii_case(&self.expected_sha256) {
            return Err(format!(
                "SHA-256 mismatch: expected {}, got {}",
                self.expected_sha256, actual_sha
            ));
        }
        Ok(self.buffer)
    }
}

fn resolve_downloads_root(
    userprofile: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> PathBuf {
    userprofile
        .filter(|v| !v.is_empty())
        .or_else(|| home.filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Downloads")
        .join("DirectDesk")
}

pub fn save_received_file(raw_name: &str, bytes: &[u8]) -> Result<String, String> {
    let base_name = std::path::Path::new(raw_name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("received-file");
    let safe_name: String = base_name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect();

    let userprofile = std::env::var_os("USERPROFILE");
    let home = std::env::var_os("HOME");
    let downloads_root = resolve_downloads_root(userprofile.as_deref(), home.as_deref());
    fs::create_dir_all(&downloads_root).map_err(|e| format!("mkdir failed: {e}"))?;

    let mut dest = downloads_root.join(&safe_name);
    if dest.exists() {
        let stem = dest
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_string();
        let ext = dest
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let ts = crate::crypto::now_ms();
        dest = downloads_root.join(format!("{stem}_{ts}{ext}"));
    }

    fs::write(&dest, bytes).map_err(|e| format!("write file failed: {e}"))?;
    Ok(dest.to_string_lossy().to_string())
}

pub fn default_chunk_size() -> usize {
    FILE_CHUNK_SIZE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_chunk_file_roundtrip_and_sha256() {
        let data: Vec<u8> = (0..150_000).map(|i| (i % 251) as u8).collect();
        let expected_sha = sha256_hex(&data);
        let frames = chunk_bytes_for_transfer("t-1", &data, FILE_CHUNK_SIZE).unwrap();
        assert_eq!(frames.len(), 4);

        let mut reasm = FileReassembler::new(
            "t-1".to_string(),
            "test.bin".to_string(),
            data.len() as u64,
            expected_sha,
        );
        let mut done = false;
        for (raw, _, _) in &frames {
            assert!(
                raw.len() < 65_536,
                "framed chunk {} bytes must stay below 64 KiB SCTP max-message-size",
                raw.len()
            );
            let (hdr, payload) = decode_file_frame(raw).unwrap();
            let (is_eof, _) = reasm.add_frame(&hdr, payload).unwrap();
            done = is_eof;
        }
        assert!(done);
        let out = reasm.finalize().unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn resolve_downloads_root_supports_windows_and_unix_home() {
        let win = resolve_downloads_root(
            Some(std::ffi::OsStr::new("C:\\Users\\Alice")),
            Some(std::ffi::OsStr::new("/home/alice")),
        );
        assert_eq!(
            win,
            PathBuf::from("C:\\Users\\Alice")
                .join("Downloads")
                .join("DirectDesk")
        );

        let unix = resolve_downloads_root(None, Some(std::ffi::OsStr::new("/home/alice")));
        assert_eq!(
            unix,
            PathBuf::from("/home/alice")
                .join("Downloads")
                .join("DirectDesk")
        );

        let fallback = resolve_downloads_root(None, None);
        assert_eq!(
            fallback,
            PathBuf::from(".").join("Downloads").join("DirectDesk")
        );
    }
}
