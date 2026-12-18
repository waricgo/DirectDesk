use serde::{Deserialize, Serialize};

pub const DEFAULT_RELAYS: &[&str] = &[
    "wss://relay.damus.io",
    "wss://nos.lol",
    "wss://relay.primal.net",
    "wss://relay.snort.social",
    "wss://offchain.pub",
    "wss://nostr.mom",
];

pub const DEFAULT_STUN_SERVERS: &[&str] = &[
    "stun:stun.l.google.com:19302",
    "stun:stun1.l.google.com:19302",
    "stun:stun2.l.google.com:19302",
    "stun:stun.cloudflare.com:3478",
    "stun:stun.cloudflare.com:443",
];

pub const DEFAULT_TURN_CREDENTIALS_URL: &str =
    "https://directdesk-turn.uzumakiwar.workers.dev/turn-credentials";

pub const NOSTR_EPHEMERAL_KIND: u16 = 25950;
pub const PBKDF2_ITERATIONS: u32 = 600_000;
pub const FILE_CHUNK_SIZE: usize = 48 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformKind {
    Windows,
    Macos,
    Linux,
    Android,
    AndroidTv,
    #[serde(other)]
    Unknown,
}

impl PlatformKind {
    pub fn is_android(self) -> bool {
        matches!(self, PlatformKind::Android | PlatformKind::AndroidTv)
    }

    #[allow(dead_code)]
    pub fn is_desktop(self) -> bool {
        !self.is_android()
    }

    pub fn is_macos(self) -> bool {
        matches!(self, PlatformKind::Macos)
    }

    pub fn label(self) -> &'static str {
        match self {
            PlatformKind::Windows => "windows",
            PlatformKind::Macos => "macos",
            PlatformKind::Linux => "linux",
            PlatformKind::Android => "android",
            PlatformKind::AndroidTv => "android_tv",
            PlatformKind::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum StreamResolutionPreset {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "720p")]
    P720,
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "1440p")]
    P1440,
    #[serde(rename = "original")]
    Original,
}

impl StreamResolutionPreset {
    pub const ALL: [StreamResolutionPreset; 5] = [
        Self::Auto,
        Self::P720,
        Self::P1080,
        Self::P1440,
        Self::Original,
    ];

    pub fn max_height(self) -> Option<u32> {
        match self {
            Self::P720 => Some(720),
            Self::Auto | Self::P1080 => Some(1080),
            Self::P1440 => Some(1440),
            Self::Original => None,
        }
    }

    pub fn target_bitrate_bps(self) -> u32 {
        match self {
            Self::P720 => 2_500_000,
            Self::Auto => 4_500_000,
            Self::P1080 => 6_500_000,
            Self::P1440 => 10_000_000,
            Self::Original => 14_000_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenInfo {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncryptedEnvelope {
    pub v: u8,
    pub sender_session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_session_id: Option<String>,
    pub eph_pub_spki_b64: String,
    pub iv_b64: String,
    pub data_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum UnencryptedHandshakeSignal {
    #[serde(rename = "sig_hello", rename_all = "camelCase")]
    SigHello {
        v: u8,
        sender_session_id: String,
        eph_pub_spki_b64: String,
        sender_role: String,
    },
    #[serde(rename = "sig_hello_ack", rename_all = "camelCase")]
    SigHelloAck {
        v: u8,
        sender_session_id: String,
        target_session_id: String,
        eph_pub_spki_b64: String,
        sender_role: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SignalingPayload {
    Offer {
        sdp: String,
    },
    Answer {
        sdp: String,
    },
    Ice {
        candidate: String,
        #[serde(rename = "sdpMid", skip_serializing_if = "Option::is_none")]
        sdp_mid: Option<String>,
        #[serde(rename = "sdpMLineIndex", skip_serializing_if = "Option::is_none")]
        sdp_mline_index: Option<u16>,
    },
    Bye {
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AndroidNavAction {
    Home,
    Back,
    Recents,
    Notifications,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
    DpadCenter,
    VolUp,
    VolDown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TouchPoint {
    pub x_norm: f64,
    pub y_norm: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlPacket {
    #[serde(rename_all = "camelCase")]
    AuthHello {
        device_id: String,
        device_name: String,
        pub_key_spki_b64: String,
        auth_mode: String,
    },
    #[serde(rename_all = "camelCase")]
    AuthChallenge {
        nonce_b64: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        salt_b64: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        iterations: Option<u32>,
        require_password: bool,
    },
    #[serde(rename_all = "camelCase")]
    AuthResponse {
        #[serde(skip_serializing_if = "Option::is_none")]
        hmac_b64: Option<String>,
        signature_b64: String,
    },
    #[serde(rename_all = "camelCase")]
    AuthResult {
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        screens: Option<Vec<ScreenInfo>>,
        platform: PlatformKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        device_name: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    MouseMove {
        x_norm: f64,
        y_norm: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        screen_id: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    MouseButton {
        button: String,
        down: bool,
        x_norm: f64,
        y_norm: f64,
    },
    #[serde(rename_all = "camelCase")]
    MouseWheel {
        delta_x: f64,
        delta_y: f64,
    },
    #[serde(rename_all = "camelCase")]
    TouchGesture {
        action: String,
        points: Vec<TouchPoint>,
        duration_ms: u64,
    },
    #[serde(rename_all = "camelCase")]
    KeyEvent {
        code: String,
        key: String,
        down: bool,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        alt: bool,
        #[serde(default)]
        shift: bool,
        #[serde(default)]
        meta: bool,
    },
    #[serde(rename_all = "camelCase")]
    TextInput {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    AndroidNav {
        action: AndroidNavAction,
    },
    #[serde(rename_all = "camelCase")]
    SelectScreen {
        screen_id: String,
    },
    #[serde(rename_all = "camelCase")]
    SetStreamConfig {
        preset: StreamResolutionPreset,
        #[serde(skip_serializing_if = "Option::is_none")]
        max_fps: Option<u32>,
    },
    #[serde(rename_all = "camelCase")]
    ClipboardSync {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    FileOffer {
        transfer_id: String,
        name: String,
        size: u64,
        sha256: String,
    },
    #[serde(rename_all = "camelCase")]
    FileAccept {
        transfer_id: String,
        accepted: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    RenegotiateOffer {
        sdp: String,
    },
    #[serde(rename_all = "camelCase")]
    RenegotiateAnswer {
        sdp: String,
    },
    #[serde(rename_all = "camelCase")]
    SessionBye {
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChunkHeader {
    pub transfer_id: String,
    pub offset: u64,
    pub total_size: u64,
    pub eof: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ice_payload_omits_none_fields_on_serialize_and_accepts_null_on_deserialize() {
        let ice_none = SignalingPayload::Ice {
            candidate: "candidate:1 1 udp 2130706431 192.168.1.2 50000 typ host".to_string(),
            sdp_mid: None,
            sdp_mline_index: None,
        };
        let json_str = serde_json::to_string(&ice_none).expect("serialize Ice");
        assert!(
            !json_str.contains("sdpMid"),
            "sdpMid must be omitted when None, got: {json_str}"
        );
        assert!(
            !json_str.contains("sdpMLineIndex"),
            "sdpMLineIndex must be omitted when None, got: {json_str}"
        );

        let ice_some = SignalingPayload::Ice {
            candidate: "candidate:1 1 udp 2130706431 192.168.1.2 50000 typ host".to_string(),
            sdp_mid: Some("0".to_string()),
            sdp_mline_index: Some(0),
        };
        let json_some = serde_json::to_string(&ice_some).expect("serialize Ice with mid");
        assert!(json_some.contains("\"sdpMid\":\"0\""));
        assert!(json_some.contains("\"sdpMLineIndex\":0"));

        let legacy_null_json = r#"{"type":"ice","candidate":"candidate:1 1 udp 1 127.0.0.1 9 typ host","sdpMid":null,"sdpMLineIndex":null}"#;
        let parsed: SignalingPayload =
            serde_json::from_str(legacy_null_json).expect("deserialize legacy null Ice");
        match parsed {
            SignalingPayload::Ice {
                candidate,
                sdp_mid,
                sdp_mline_index,
            } => {
                assert!(candidate.contains("candidate:1"));
                assert_eq!(sdp_mid, None);
                assert_eq!(sdp_mline_index, None);
            }
            _ => panic!("expected Ice variant"),
        }
    }
}
