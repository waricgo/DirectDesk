use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::crypto::{
    generate_device_id, generate_identity_keypair, PasswordRecord, StoredIdentity,
};
use crate::protocol::{PlatformKind, StreamResolutionPreset, DEFAULT_RELAYS};
use crate::viewport::{SmartFollowStyle, ViewportMode};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedContact {
    pub device_id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<PlatformKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedPeer {
    pub pub_key_spki_b64: String,
    pub fingerprint: String,
    pub device_name: String,
    pub device_id: String,
    pub added_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnConfig {
    pub urls: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub credential: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppConfig {
    pub device_id: String,
    pub device_name: String,
    pub language: Option<String>,
    pub identity: Option<StoredIdentity>,
    pub password_record: Option<PasswordRecord>,
    pub trusted_peers: Vec<TrustedPeer>,
    pub contacts: Vec<SavedContact>,
    pub relays: Vec<String>,
    pub turn_config: Option<TurnConfig>,
    pub update_url: Option<String>,
    pub stream_preset: StreamResolutionPreset,
    pub viewport_mode: ViewportMode,
    pub smart_style: SmartFollowStyle,
}

impl Default for AppConfig {
    fn default() -> Self {
        let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows-PC".to_string());
        Self {
            device_id: generate_device_id(),
            device_name: host,
            language: None,
            identity: generate_identity_keypair().ok(),
            password_record: None,
            trusted_peers: Vec::new(),
            contacts: Vec::new(),
            relays: DEFAULT_RELAYS.iter().map(|s| (*s).to_string()).collect(),
            turn_config: None,
            update_url: None,
            stream_preset: StreamResolutionPreset::Auto,
            viewport_mode: ViewportMode::Fit,
            smart_style: SmartFollowStyle::EdgePan,
        }
    }
}

fn appdata_root() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    appdata_root().join("DirectDesk").join("directdesk-config.json")
}

fn legacy_electron_config_path() -> PathBuf {
    appdata_root()
        .join("directdesk-windows")
        .join("directdesk-config.json")
}

pub fn load_or_init_config() -> AppConfig {
    let primary = config_path();
    let candidate = if primary.exists() {
        Some(primary.clone())
    } else {
        let legacy = legacy_electron_config_path();
        if legacy.exists() {
            Some(legacy)
        } else {
            None
        }
    };

    let mut cfg = candidate
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|txt| serde_json::from_str::<AppConfig>(&txt).ok())
        .unwrap_or_default();

    let mut dirty = !primary.exists();
    if cfg.device_id.len() != 9 {
        cfg.device_id = generate_device_id();
        dirty = true;
    }
    if cfg.identity.is_none() {
        cfg.identity = generate_identity_keypair().ok();
        dirty = true;
    }
    if cfg.relays.is_empty() {
        cfg.relays = DEFAULT_RELAYS.iter().map(|s| (*s).to_string()).collect();
        dirty = true;
    }
    if dirty {
        let _ = save_config(&cfg);
    }
    cfg
}

pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create config dir failed: {e}"))?;
    }
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("serialize config failed: {e}"))?;
    fs::write(&path, json).map_err(|e| format!("write config failed: {e}"))
}
