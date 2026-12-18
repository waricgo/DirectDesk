use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::sync::{mpsc, oneshot, Mutex, Notify};
use uuid::Uuid;
use webrtc::api::interceptor_registry::configure_rtcp_reports;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_H264, MIME_TYPE_OPUS};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::APIBuilder;
use webrtc::data_channel::data_channel_init::RTCDataChannelInit;
use webrtc::data_channel::data_channel_message::DataChannelMessage;
use webrtc::data_channel::data_channel_state::RTCDataChannelState;
use webrtc::data_channel::RTCDataChannel;
use webrtc::ice::url::{ProtoType as IceProtoType, SchemeType as IceSchemeType, Url as IceUrl};
use webrtc::ice_transport::ice_candidate::RTCIceCandidateInit;
use webrtc::ice_transport::ice_credential_type::RTCIceCredentialType;
use webrtc::ice_transport::ice_gatherer_state::RTCIceGathererState;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::nack::{
    generator::Generator as NackGenerator, responder::Responder as NackResponder,
};
use webrtc::interceptor::registry::Registry;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use webrtc::rtcp::payload_feedbacks::receiver_estimated_maximum_bitrate::ReceiverEstimatedMaximumBitrate;
use webrtc::rtp::codecs::h264::H264Payloader;
use webrtc::rtp::packetizer::{new_packetizer, Packetizer};
use webrtc::rtp::sequence::new_random_sequencer;
use webrtc::rtp_transceiver::rtp_codec::{
    RTCRtpCodecCapability, RTCRtpCodecParameters, RTCRtpHeaderExtensionCapability, RTPCodecType,
};
use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection;
use webrtc::rtp_transceiver::{RTCPFeedback, RTCRtpTransceiverInit};
use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;
use webrtc::track::track_local::{TrackLocal, TrackLocalWriter};

use crate::config::{TrustedPeer, TurnConfig};
use crate::crypto::{
    b64_decode, b64_encode, compute_challenge_hmac, compute_key_fingerprint, compute_pairing_code,
    derive_password_verifier, now_ms, random_bytes, sha256_hex, sign_with_identity,
    verify_challenge_response, verify_identity_signature, AuthRateLimiter, PasswordRecord,
    StoredIdentity,
};
use crate::file_transfer::{
    chunk_bytes_for_transfer, decode_file_frame, default_chunk_size, save_received_file,
    FileReassembler,
};
use crate::i18n::{tr, tr_vars};
use crate::media_types::{compute_encode_dimensions, DecodedRgbaFrame};
use crate::platform::{
    current_platform, enumerate_monitors, get_selected_monitor, inject_key_event,
    inject_mouse_button, inject_mouse_move, inject_mouse_wheel, inject_text,
    on_host_session_ended, run_host_audio_loop, set_control_authorized, set_selected_display_id,
    spawn_client_audio_player, take_last_capture_error, write_clipboard_text, H264Decoder,
    H264Encoder, ScreenCapturer,
};
use crate::nostr::{NostrSignalingClient, SignalingEvent, SignalingRole};
use crate::protocol::{
    ControlPacket, PlatformKind, ScreenInfo, SignalingPayload, StreamResolutionPreset,
    DEFAULT_STUN_SERVERS, DEFAULT_TURN_CREDENTIALS_URL,
};
use crate::rtp_h264::{H264RtpReassembler, RtpVideoPacket};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthDecision {
    Allow,
    AllowTrust,
    Deny,
}

pub struct IncomingAuthPrompt {
    pub device_id: String,
    pub device_name: String,
    #[allow(dead_code)]
    pub pub_key_spki_b64: String,
    pub fingerprint: String,
    pub pairing_code: String,
    pub responder: Option<oneshot::Sender<AuthDecision>>,
}

#[derive(Debug, Clone, Default)]
pub struct SessionStats {
    pub fps: u32,
    #[allow(dead_code)]
    pub rtt_ms: u32,
    pub bitrate_kbps: u32,
}

pub enum UiEvent {
    HostState(String),
    HostWarning(String),
    HostAuthPrompt(IncomingAuthPrompt),
    HostTrustPeerAdded(TrustedPeer),
    HostAuthenticated { peer_name: String },
    HostClosed,
    ClientState(String),
    ClientAuthenticated {
        platform: PlatformKind,
        device_name: Option<String>,
        screens: Vec<ScreenInfo>,
    },
    ClientAuthFailed(String),
    ClientStats(SessionStats),
    ClientClosed(Option<String>),
    ClipboardReceived(#[allow(dead_code)] String),
    FileProgress {
        name: String,
        sending: bool,
        progress: f32,
        saved_path: Option<String>,
    },
}

#[derive(Clone)]
pub struct SessionConfig {
    pub my_device_id: String,
    pub my_device_name: String,
    pub lang: String,
    pub identity: StoredIdentity,
    pub relays: Vec<String>,
    pub turn_config: Option<TurnConfig>,
    pub password_record: Option<PasswordRecord>,
    pub trusted_pub_keys: HashSet<String>,
}

#[derive(Default)]
pub struct LatestFrameSlot {
    pub latest: Option<DecodedRgbaFrame>,
    pub recycle: Option<Vec<u8>>,
}

pub type SharedLatestFrame = Arc<StdMutex<LatestFrameSlot>>;

fn build_webrtc_api() -> Result<webrtc::api::API, String> {
    let mut m = MediaEngine::default();

    // Register H.264 profiles with full NACK/PLI/REMB feedback for crisp zero-smear decoding
    let video_rtcp_feedback = vec![
        RTCPFeedback {
            typ: "goog-remb".to_owned(),
            parameter: "".to_owned(),
        },
        RTCPFeedback {
            typ: "ccm".to_owned(),
            parameter: "fir".to_owned(),
        },
        RTCPFeedback {
            typ: "nack".to_owned(),
            parameter: "".to_owned(),
        },
        RTCPFeedback {
            typ: "nack".to_owned(),
            parameter: "pli".to_owned(),
        },
    ];
    let h264_profiles = [
        (100, "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"),
        (102, "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=640c1f"),
        (104, "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f"),
        (106, "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=4d001f"),
        (108, "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=640032"),
        (110, "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=64001f"),
        (112, "level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42e01f"),
    ];
    for (pt, fmtp) in h264_profiles {
        m.register_codec(
            RTCRtpCodecParameters {
                capability: RTCRtpCodecCapability {
                    mime_type: MIME_TYPE_H264.to_owned(),
                    clock_rate: 90000,
                    channels: 0,
                    sdp_fmtp_line: fmtp.to_owned(),
                    rtcp_feedback: video_rtcp_feedback.clone(),
                },
                payload_type: pt,
                ..Default::default()
            },
            RTPCodecType::Video,
        )
        .map_err(|e| format!("register H264 codec failed: {e}"))?;
    }

    // Register Opus so Android SDP audio m-lines negotiate cleanly
    m.register_codec(
        RTCRtpCodecParameters {
            capability: RTCRtpCodecCapability {
                mime_type: MIME_TYPE_OPUS.to_owned(),
                clock_rate: 48000,
                channels: 2,
                sdp_fmtp_line: "minptime=10;useinbandfec=1".to_owned(),
                rtcp_feedback: vec![],
            },
            payload_type: 111,
            ..Default::default()
        },
        RTPCodecType::Audio,
    )
    .map_err(|e| format!("register Opus codec failed: {e}"))?;

    for uri in [
        "urn:ietf:params:rtp-hdrext:sdes:mid",
        "urn:ietf:params:rtp-hdrext:sdes:rtp-stream-id",
    ] {
        let _ = m.register_header_extension(
            RTCRtpHeaderExtensionCapability {
                uri: uri.to_owned(),
            },
            RTPCodecType::Video,
            None,
        );
        let _ = m.register_header_extension(
            RTCRtpHeaderExtensionCapability {
                uri: uri.to_owned(),
            },
            RTPCodecType::Audio,
            None,
        );
    }

    let mut registry = Registry::new();
    // Custom tuned NACK: skip 2-packet Wi-Fi jitter to avoid false bitrate drops,
    // and request genuine missing packets every 10ms over low-latency LAN/Wi-Fi
    registry.add(Box::new(NackResponder::builder()));
    registry.add(Box::new(
        NackGenerator::builder()
            .with_skip_last_n(2)
            .with_interval(Duration::from_millis(10)),
    ));
    registry = configure_rtcp_reports(registry);

    let mut setting = SettingEngine::default();
    setting.set_ice_timeouts(
        Some(Duration::from_secs(8)),
        Some(Duration::from_secs(16)),
        Some(Duration::from_secs(2)),
    );
    setting.set_ip_filter(Box::new(|ip: IpAddr| match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            let is_fake_ip_tun = o[0] == 198 && (o[1] == 18 || o[1] == 19);
            !v4.is_loopback()
                && !v4.is_link_local()
                && !v4.is_unspecified()
                && !v4.is_multicast()
                && !is_fake_ip_tun
        }
        IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            !v6.is_loopback() && !is_link_local && !v6.is_unspecified() && !v6.is_multicast()
        }
    }));

    Ok(APIBuilder::new()
        .with_media_engine(m)
        .with_interceptor_registry(registry)
        .with_setting_engine(setting)
        .build())
}

async fn gather_and_get_local_sdp(
    pc: &Arc<RTCPeerConnection>,
    desc: RTCSessionDescription,
) -> Result<String, String> {
    let fallback_sdp = desc.sdp.clone();
    let mut gather_done = pc.gathering_complete_promise().await;
    pc.set_local_description(desc)
        .await
        .map_err(|e| format!("set_local_description failed: {e}"))?;
    let _ = tokio::time::timeout(Duration::from_millis(2500), gather_done.recv()).await;
    Ok(pc
        .local_description()
        .await
        .map(|d| d.sdp)
        .unwrap_or(fallback_sdp))
}

const DEFAULT_TURN_CACHE_TTL: Duration = Duration::from_secs(90 * 60);
static DEFAULT_TURN_CACHE: OnceLock<StdMutex<Option<(Instant, Vec<RTCIceServer>)>>> =
    OnceLock::new();

fn turn_cache() -> &'static StdMutex<Option<(Instant, Vec<RTCIceServer>)>> {
    DEFAULT_TURN_CACHE.get_or_init(|| StdMutex::new(None))
}

/// Normalizes and validates a STUN/TURN URL for `webrtc-ice 0.11.0`.
/// Note: `webrtc-ice 0.11.0` rejects `//` after scheme, rejects `?query` on `stun:`,
/// and only implements UDP relay allocation (`turn:...` with UDP transport).
fn normalize_ice_url_for_rust(raw: &str, has_credentials: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let mut normalized = if let Some(rest) = lower.strip_prefix("turns://") {
        format!("turns:{rest}")
    } else if let Some(rest) = lower.strip_prefix("turn://") {
        format!("turn:{rest}")
    } else if let Some(rest) = lower.strip_prefix("stuns://") {
        format!("stuns:{rest}")
    } else if let Some(rest) = lower.strip_prefix("stun://") {
        format!("stun:{rest}")
    } else if lower.starts_with("turns:")
        || lower.starts_with("turn:")
        || lower.starts_with("stuns:")
        || lower.starts_with("stun:")
    {
        let colon = trimmed.find(':')?;
        format!("{}:{}", lower[..colon].trim(), trimmed[colon + 1..].trim())
    } else {
        return None;
    };

    if normalized.starts_with("stun:") || normalized.starts_with("stuns:") {
        if let Some(q) = normalized.find('?') {
            normalized.truncate(q);
        }
    }

    let parsed = IceUrl::parse_url(&normalized).ok()?;
    match parsed.scheme {
        IceSchemeType::Stun => Some(normalized),
        IceSchemeType::Turn => {
            if has_credentials && parsed.proto == IceProtoType::Udp {
                Some(normalized)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn parse_ice_servers_json(json_str: &str) -> Vec<RTCIceServer> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str) else {
        return Vec::new();
    };
    let entries: Vec<&serde_json::Value> = match val.get("iceServers") {
        Some(serde_json::Value::Array(arr)) => arr.iter().collect(),
        Some(obj @ serde_json::Value::Object(_)) => vec![obj],
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for item in entries {
        let username = item
            .get("username")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let credential = item
            .get("credential")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let has_creds = !username.is_empty() && !credential.is_empty();
        let raw_urls: Vec<&str> = match item.get("urls") {
            Some(serde_json::Value::String(s)) => vec![s.as_str()],
            Some(serde_json::Value::Array(arr)) => {
                arr.iter().filter_map(|v| v.as_str()).collect()
            }
            _ => Vec::new(),
        };
        let mut urls = Vec::new();
        for raw in raw_urls {
            if let Some(clean) = normalize_ice_url_for_rust(raw, has_creds) {
                if !urls.contains(&clean) {
                    urls.push(clean);
                }
            }
        }
        if !urls.is_empty() {
            out.push(RTCIceServer {
                urls,
                username,
                credential,
                credential_type: RTCIceCredentialType::Password,
            });
        }
    }
    out
}

fn fetch_default_turn_servers_blocking() -> Vec<RTCIceServer> {
    if let Ok(guard) = turn_cache().lock() {
        if let Some((fetched_at, cached)) = guard.as_ref() {
            if fetched_at.elapsed() < DEFAULT_TURN_CACHE_TTL && !cached.is_empty() {
                return cached.clone();
            }
        }
    }

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(2500))
        .timeout_read(Duration::from_millis(2500))
        .build();
    let resp = agent
        .get(DEFAULT_TURN_CREDENTIALS_URL)
        .set("User-Agent", &format!("DirectDesk/{}", env!("CARGO_PKG_VERSION")))
        .set("Accept", "application/json")
        .call();

    match resp {
        Ok(r) => match r.into_string() {
            Ok(body) => {
                let parsed = parse_ice_servers_json(&body);
                if !parsed.is_empty() {
                    if let Ok(mut guard) = turn_cache().lock() {
                        *guard = Some((Instant::now(), parsed.clone()));
                    }
                }
                parsed
            }
            Err(_) => {
                crate::diag_log::log_line("ICE", "turn_fetch_read_err");
                Vec::new()
            }
        },
        Err(ureq::Error::Status(code, _)) => {
            crate::diag_log::log_line("ICE", &format!("turn_fetch_http_status={code}"));
            Vec::new()
        }
        Err(_) => {
            crate::diag_log::log_line("ICE", "turn_fetch_transport_err");
            Vec::new()
        }
    }
}

fn prefetch_default_turn_servers() {
    std::thread::spawn(|| {
        let _ = fetch_default_turn_servers_blocking();
    });
}

fn build_rtc_config_with_servers(
    turn: &Option<TurnConfig>,
    fallback_servers: Vec<RTCIceServer>,
) -> (RTCConfiguration, usize, usize, bool) {
    let mut ice_servers = vec![RTCIceServer {
        urls: DEFAULT_STUN_SERVERS.iter().map(|s| (*s).to_string()).collect(),
        ..Default::default()
    }];
    let mut turn_server_count = 0usize;
    let mut turn_url_count = 0usize;
    let mut has_custom_turn = false;

    if let Some(t) = turn {
        let username = t.username.trim().to_string();
        let credential = t.credential.trim().to_string();
        let has_creds = !username.is_empty() && !credential.is_empty();
        let mut custom_urls = Vec::new();
        for tok in t
            .urls
            .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        {
            if let Some(clean) = normalize_ice_url_for_rust(tok, has_creds) {
                if !custom_urls.contains(&clean) {
                    custom_urls.push(clean);
                }
            }
        }
        if !custom_urls.is_empty() {
            let turn_only_cnt = custom_urls
                .iter()
                .filter(|u| u.starts_with("turn:"))
                .count();
            turn_url_count += turn_only_cnt;
            if turn_only_cnt > 0 {
                turn_server_count += 1;
                has_custom_turn = true;
            }
            ice_servers.push(RTCIceServer {
                urls: custom_urls,
                username,
                credential,
                credential_type: RTCIceCredentialType::Password,
            });
        }
    }

    if !has_custom_turn {
        for srv in fallback_servers {
            let turn_urls: Vec<String> = srv
                .urls
                .into_iter()
                .filter(|u| u.starts_with("turn:"))
                .collect();
            if !turn_urls.is_empty() && !srv.username.is_empty() && !srv.credential.is_empty() {
                turn_server_count += 1;
                turn_url_count += turn_urls.len();
                ice_servers.push(RTCIceServer {
                    urls: turn_urls,
                    username: srv.username,
                    credential: srv.credential,
                    credential_type: RTCIceCredentialType::Password,
                });
            }
        }
    }

    (
        RTCConfiguration {
            ice_servers,
            ..Default::default()
        },
        turn_server_count,
        turn_url_count,
        has_custom_turn,
    )
}

async fn resolve_rtc_config(turn: &Option<TurnConfig>) -> (RTCConfiguration, usize, usize, bool) {
    let has_custom_input = turn
        .as_ref()
        .is_some_and(|t| !t.urls.trim().is_empty());
    let fallback = if has_custom_input {
        Vec::new()
    } else {
        tokio::task::spawn_blocking(fetch_default_turn_servers_blocking)
            .await
            .unwrap_or_default()
    };
    build_rtc_config_with_servers(turn, fallback)
}

#[derive(Default)]
struct IceCandidateCounters {
    tx_host: AtomicU32,
    tx_srflx: AtomicU32,
    tx_prflx: AtomicU32,
    tx_relay: AtomicU32,
    rx_host: AtomicU32,
    rx_srflx: AtomicU32,
    rx_prflx: AtomicU32,
    rx_relay: AtomicU32,
}

impl IceCandidateCounters {
    fn record_tx(&self, cand_sdp: &str) {
        match crate::diag_log::classify_ice_candidate(cand_sdp) {
            "host" => {
                self.tx_host.fetch_add(1, Ordering::Relaxed);
            }
            "srflx" => {
                self.tx_srflx.fetch_add(1, Ordering::Relaxed);
            }
            "prflx" => {
                self.tx_prflx.fetch_add(1, Ordering::Relaxed);
            }
            "relay" => {
                self.tx_relay.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }

    fn record_rx(&self, cand_sdp: &str) {
        match crate::diag_log::classify_ice_candidate(cand_sdp) {
            "host" => {
                self.rx_host.fetch_add(1, Ordering::Relaxed);
            }
            "srflx" => {
                self.rx_srflx.fetch_add(1, Ordering::Relaxed);
            }
            "prflx" => {
                self.rx_prflx.fetch_add(1, Ordering::Relaxed);
            }
            "relay" => {
                self.rx_relay.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }

    fn summary(&self) -> String {
        format!(
            "ice_trickle tx(h={},s={},p={},r={}) rx(h={},s={},p={},r={})",
            self.tx_host.load(Ordering::Relaxed),
            self.tx_srflx.load(Ordering::Relaxed),
            self.tx_prflx.load(Ordering::Relaxed),
            self.tx_relay.load(Ordering::Relaxed),
            self.rx_host.load(Ordering::Relaxed),
            self.rx_srflx.load(Ordering::Relaxed),
            self.rx_prflx.load(Ordering::Relaxed),
            self.rx_relay.load(Ordering::Relaxed),
        )
    }
}

fn attach_ice_diagnostics(
    role: &'static str,
    pc: &Arc<RTCPeerConnection>,
    counters: Arc<IceCandidateCounters>,
) {
    pc.on_ice_connection_state_change(Box::new(move |st| {
        Box::pin(async move {
            crate::diag_log::log_line(role, &format!("ice_state={st:?}"));
        })
    }));

    let cnt_g = counters.clone();
    pc.on_ice_gathering_state_change(Box::new(move |st| {
        let cnt_c = cnt_g.clone();
        Box::pin(async move {
            if st == RTCIceGathererState::Complete {
                crate::diag_log::log_line(
                    role,
                    &format!("ice_gather={st:?} {}", cnt_c.summary()),
                );
            } else {
                crate::diag_log::log_line(role, &format!("ice_gather={st:?}"));
            }
        })
    }));

    pc.sctp()
        .transport()
        .ice_transport()
        .on_selected_candidate_pair_change(Box::new(move |pair| {
            Box::pin(async move {
                let safe = crate::diag_log::summarize_candidate_pair_display(&pair.to_string());
                crate::diag_log::log_line(role, &format!("ice_selected_pair {safe}"));
            })
        }));
}

struct HostCaptureControl {
    stop: AtomicBool,
    force_keyframe: AtomicBool,
    preset_code: AtomicU32, // 0=auto, 1=720p, 2=1080p, 3=1440p, 4=original
    max_fps: AtomicU32,
    screen_changed: AtomicBool,
}

impl HostCaptureControl {
    fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            force_keyframe: AtomicBool::new(true),
            preset_code: AtomicU32::new(0),
            max_fps: AtomicU32::new(60),
            screen_changed: AtomicBool::new(false),
        }
    }

    fn set_preset(&self, p: StreamResolutionPreset, fps: u32) {
        let code = match p {
            StreamResolutionPreset::Auto => 0,
            StreamResolutionPreset::P720 => 1,
            StreamResolutionPreset::P1080 => 2,
            StreamResolutionPreset::P1440 => 3,
            StreamResolutionPreset::Original => 4,
        };
        self.preset_code.store(code, Ordering::SeqCst);
        self.max_fps.store(fps.clamp(15, 60), Ordering::SeqCst);
        self.force_keyframe.store(true, Ordering::SeqCst);
    }

    fn preset(&self) -> StreamResolutionPreset {
        match self.preset_code.load(Ordering::SeqCst) {
            1 => StreamResolutionPreset::P720,
            2 => StreamResolutionPreset::P1080,
            3 => StreamResolutionPreset::P1440,
            4 => StreamResolutionPreset::Original,
            _ => StreamResolutionPreset::Auto,
        }
    }
}

#[derive(Clone)]
pub struct PeerSessionHandle {
    rt: tokio::runtime::Handle,
    control_dc: Arc<Mutex<Option<Arc<RTCDataChannel>>>>,
    ctrl_tx: mpsc::UnboundedSender<ControlPacket>,
    dc_open_notify: Arc<Notify>,
    file_dc: Arc<Mutex<Option<Arc<RTCDataChannel>>>>,
    pc: Arc<Mutex<Option<Arc<RTCPeerConnection>>>>,
    signaling: Arc<Mutex<Option<NostrSignalingClient>>>,
    remote_peer_id: Arc<Mutex<Option<String>>>,
    capture_ctrl: Arc<HostCaptureControl>,
    muted_audio: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    outgoing_files: Arc<Mutex<HashMap<String, (String, Vec<u8>)>>>,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
    role: SignalingRole,
}

impl PeerSessionHandle {
    fn new(
        rt: tokio::runtime::Handle,
        sig: NostrSignalingClient,
        ui_tx: mpsc::UnboundedSender<UiEvent>,
        role: SignalingRole,
        muted_audio: bool,
    ) -> Self {
        let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel::<ControlPacket>();
        let control_dc: Arc<Mutex<Option<Arc<RTCDataChannel>>>> = Arc::new(Mutex::new(None));
        let dc_open_notify = Arc::new(Notify::new());
        let closed = Arc::new(AtomicBool::new(false));

        // Strict FIFO writer task so control packets never reorder or drop before DC opens
        let dc_w = control_dc.clone();
        let notify_w = dc_open_notify.clone();
        let closed_w = closed.clone();
        rt.spawn(async move {
            while let Some(pkt) = ctrl_rx.recv().await {
                if closed_w.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(txt) = serde_json::to_string(&pkt) else {
                    continue;
                };
                let start = Instant::now();
                let dc = loop {
                    if closed_w.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Some(d) = dc_w.lock().await.clone() {
                        if d.ready_state() == RTCDataChannelState::Open {
                            break Some(d);
                        }
                    }
                    if start.elapsed() > Duration::from_secs(12) {
                        break None;
                    }
                    let _ = tokio::time::timeout(Duration::from_millis(80), notify_w.notified()).await;
                };
                if let Some(dc) = dc {
                    let _ = dc.send_text(txt).await;
                }
            }
        });

        Self {
            rt,
            control_dc,
            ctrl_tx,
            dc_open_notify,
            file_dc: Arc::new(Mutex::new(None)),
            pc: Arc::new(Mutex::new(None)),
            signaling: Arc::new(Mutex::new(Some(sig))),
            remote_peer_id: Arc::new(Mutex::new(None)),
            capture_ctrl: Arc::new(HostCaptureControl::new()),
            muted_audio: Arc::new(AtomicBool::new(muted_audio)),
            closed,
            outgoing_files: Arc::new(Mutex::new(HashMap::new())),
            ui_tx,
            role,
        }
    }

    pub fn send_control(&self, pkt: ControlPacket) {
        let _ = self.ctrl_tx.send(pkt);
    }

    pub fn send_stream_config(&self, preset: StreamResolutionPreset, max_fps: u32) {
        self.send_control(ControlPacket::SetStreamConfig {
            preset,
            max_fps: Some(max_fps),
        });
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted_audio.store(muted, Ordering::Relaxed);
    }

    pub fn send_file(&self, name: String, data: Vec<u8>) {
        let this = self.clone();
        self.rt.spawn(async move {
            let transfer_id = Uuid::new_v4().to_string();
            let sha256 = sha256_hex(&data);
            let size = data.len() as u64;
            this.outgoing_files
                .lock()
                .await
                .insert(transfer_id.clone(), (name.clone(), data));
            let _ = this.ui_tx.send(UiEvent::FileProgress {
                name: name.clone(),
                sending: true,
                progress: 0.0,
                saved_path: None,
            });
            this.send_control(ControlPacket::FileOffer {
                transfer_id,
                name,
                size,
                sha256,
            });
        });
    }

    pub fn close(&self, reason: Option<String>) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.capture_ctrl.stop.store(true, Ordering::SeqCst);
        if self.role == SignalingRole::Host {
            set_control_authorized(false);
            on_host_session_ended();
        }
        let this = self.clone();
        self.rt.spawn(async move {
            let mut sent_dc_bye = false;
            if let Some(dc) = this.control_dc.lock().await.take() {
                if dc.ready_state() == RTCDataChannelState::Open {
                    if let Ok(txt) = serde_json::to_string(&ControlPacket::SessionBye {
                        reason: reason.clone(),
                    }) {
                        if dc.send_text(txt).await.is_ok() {
                            sent_dc_bye = true;
                            tokio::time::sleep(Duration::from_millis(80)).await;
                        }
                    }
                }
                let _ = dc.close().await;
            }
            if let Some(dc) = this.file_dc.lock().await.take() {
                let _ = dc.close().await;
            }
            if let Some(pc) = this.pc.lock().await.take() {
                let _ = pc.close().await;
            }
            if let Some(sig) = this.signaling.lock().await.take() {
                if !sent_dc_bye {
                    if let Some(pid) = this.remote_peer_id.lock().await.clone() {
                        sig.send_encrypted(
                            &pid,
                            &SignalingPayload::Bye {
                                reason: reason.clone(),
                            },
                        )
                        .await;
                        tokio::time::sleep(Duration::from_millis(60)).await;
                    }
                }
                sig.close().await;
            }
            match this.role {
                SignalingRole::Host => {
                    let _ = this.ui_tx.send(UiEvent::HostClosed);
                }
                SignalingRole::Client => {
                    let _ = this.ui_tx.send(UiEvent::ClientClosed(reason));
                }
            }
        });
    }
}

pub fn start_host_session(
    cfg: SessionConfig,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
    egui_ctx: eframe::egui::Context,
) -> Result<PeerSessionHandle, String> {
    let (sig, mut sig_rx) =
        NostrSignalingClient::start(SignalingRole::Host, &cfg.my_device_id, cfg.relays.clone())?;

    let rt = crate::platform::tokio_handle()
        .ok_or_else(|| "Tokio runtime unavailable".to_string())?;
    let handle = PeerSessionHandle::new(
        rt.clone(),
        sig.clone(),
        ui_tx.clone(),
        SignalingRole::Host,
        false,
    );

    let _ = ui_tx.send(UiEvent::HostState(tr(&cfg.lang, "stateWaitingHost")));
    egui_ctx.request_repaint();
    crate::diag_log::init_session("HOST");
    if cfg.turn_config.as_ref().is_none_or(|t| t.urls.trim().is_empty()) {
        prefetch_default_turn_servers();
    }

    let h = handle.clone();
    rt.spawn(async move {
        let rate_limiter = Arc::new(Mutex::new(AuthRateLimiter::new(5, 5 * 60 * 1000)));
        let host_state = Arc::new(Mutex::new(HostAuthState::default()));
        let active_transfers: Arc<Mutex<HashMap<String, FileReassembler>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let remote_peer_id = h.remote_peer_id.clone();
        let pc_peer_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let pending_ice: Arc<Mutex<Vec<RTCIceCandidateInit>>> = Arc::new(Mutex::new(Vec::new()));
        let trusted_set = Arc::new(Mutex::new(cfg.trusted_pub_keys.clone()));
        let ice_buf = Arc::new(Mutex::new(IceCandidateBuffer::default()));
        let last_relay_status = Arc::new(Mutex::new((0usize, cfg.relays.len())));
        let ice_counters: Arc<Mutex<Arc<IceCandidateCounters>>> =
            Arc::new(Mutex::new(Arc::new(IceCandidateCounters::default())));

        while let Some(ev) = sig_rx.recv().await {
            if h.closed.load(Ordering::SeqCst) {
                break;
            }
            match ev {
                SignalingEvent::RelayStatus { open, total } => {
                    *last_relay_status.lock().await = (open, total);
                    if remote_peer_id.lock().await.is_none() {
                        let _ = ui_tx.send(UiEvent::HostState(tr_vars(
                            &cfg.lang,
                            "stateReadyRelays",
                            &[
                                ("open", open.to_string()),
                                ("total", total.to_string()),
                            ],
                        )));
                        egui_ctx.request_repaint();
                    }
                }
                SignalingEvent::PeerReady { peer_session_id } => {
                    if ensure_host_pc(
                        &h,
                        &cfg,
                        &sig,
                        &peer_session_id,
                        &remote_peer_id,
                        &pc_peer_id,
                        &pending_ice,
                        &ice_buf,
                        &ice_counters,
                        &last_relay_status,
                        &rate_limiter,
                        &host_state,
                        &trusted_set,
                        &active_transfers,
                        &ui_tx,
                        &egui_ctx,
                    )
                    .await
                    .is_ok()
                    {
                        let _ = ui_tx.send(UiEvent::HostState(tr(&cfg.lang, "stateIncomingP2P")));
                        egui_ctx.request_repaint();
                    }
                }
                SignalingEvent::Payload {
                    peer_session_id,
                    payload,
                } => {
                    if let SignalingPayload::Bye { reason } = payload {
                        let cur_pc_peer = pc_peer_id.lock().await.clone();
                        if cur_pc_peer.is_none() || cur_pc_peer.as_deref() == Some(&peer_session_id)
                        {
                            let is_authed = host_state.lock().await.authenticated;
                            if is_authed {
                                h.close(reason);
                                break;
                            }
                            crate::diag_log::log_line("HOST", "unauth_bye_reset");
                            reset_unauthenticated_host_pc(
                                &h,
                                &cfg.lang,
                                &remote_peer_id,
                                &pc_peer_id,
                                &pending_ice,
                                &ice_buf,
                                &host_state,
                                &last_relay_status,
                                &ui_tx,
                                &egui_ctx,
                                None,
                            )
                            .await;
                        }
                        continue;
                    }
                    let Ok(pc) = ensure_host_pc(
                        &h,
                        &cfg,
                        &sig,
                        &peer_session_id,
                        &remote_peer_id,
                        &pc_peer_id,
                        &pending_ice,
                        &ice_buf,
                        &ice_counters,
                        &last_relay_status,
                        &rate_limiter,
                        &host_state,
                        &trusted_set,
                        &active_transfers,
                        &ui_tx,
                        &egui_ctx,
                    )
                    .await
                    else {
                        continue;
                    };

                    match payload {
                        SignalingPayload::Offer { sdp } => {
                            crate::diag_log::log_line(
                                "HOST",
                                &format!("offer_rx {}", crate::diag_log::summarize_sdp(&sdp)),
                            );
                            match RTCSessionDescription::offer(sdp) {
                                Ok(desc) => {
                                    if let Err(e) = pc.set_remote_description(desc).await {
                                        crate::diag_log::log_line(
                                            "HOST",
                                            &format!("offer_set_remote_err={e}"),
                                        );
                                        let _ = ui_tx.send(UiEvent::HostState(format!(
                                            "SDP offer error: {e}"
                                        )));
                                        continue;
                                    }
                                    let queued: Vec<_> = pending_ice.lock().await.drain(..).collect();
                                    for c in queued {
                                        if !c.candidate.trim().is_empty() {
                                            let _ = pc.add_ice_candidate(c).await;
                                        }
                                    }
                                    match pc.create_answer(None).await {
                                        Ok(ans) => {
                                            match gather_and_get_local_sdp(&pc, ans).await {
                                                Ok(sdp_str) => {
                                                    crate::diag_log::log_line(
                                                        "HOST",
                                                        &format!(
                                                            "answer_tx {}",
                                                            crate::diag_log::summarize_sdp(&sdp_str)
                                                        ),
                                                    );
                                                    sig.send_encrypted(
                                                        &peer_session_id,
                                                        &SignalingPayload::Answer { sdp: sdp_str },
                                                    )
                                                    .await;
                                                    let buffered = ice_buf
                                                        .lock()
                                                        .await
                                                        .mark_sent_and_drain();
                                                    for cand_payload in buffered {
                                                        sig.send_encrypted(
                                                            &peer_session_id,
                                                            &cand_payload,
                                                        )
                                                        .await;
                                                    }
                                                }
                                                Err(e) => {
                                                    crate::diag_log::log_line(
                                                        "HOST",
                                                        &format!("answer_gather_err={e}"),
                                                    );
                                                    let _ = ui_tx.send(UiEvent::HostState(e));
                                                }
                                            }
                                        }
                                        Err(e) => {
                                            crate::diag_log::log_line(
                                                "HOST",
                                                &format!("create_answer_err={e}"),
                                            );
                                            let _ = ui_tx.send(UiEvent::HostState(format!(
                                                "create_answer error: {e}"
                                            )));
                                        }
                                    }
                                }
                                Err(e) => {
                                    crate::diag_log::log_line(
                                        "HOST",
                                        &format!("offer_parse_err={e}"),
                                    );
                                }
                            }
                        }
                        SignalingPayload::Ice {
                            candidate,
                            sdp_mid,
                            sdp_mline_index,
                        } => {
                            if candidate.trim().is_empty() {
                                continue;
                            }
                            ice_counters.lock().await.record_rx(&candidate);
                            let cand = RTCIceCandidateInit {
                                candidate,
                                sdp_mid,
                                sdp_mline_index,
                                username_fragment: None,
                            };
                            if pc.remote_description().await.is_some() {
                                let _ = pc.add_ice_candidate(cand).await;
                            } else {
                                pending_ice.lock().await.push(cand);
                            }
                        }
                        SignalingPayload::Bye { .. } | SignalingPayload::Answer { .. } => {}
                    }
                }
            }
        }
    });

    Ok(handle)
}

#[derive(Default)]
struct IceCandidateBuffer {
    initial_sdp_sent: bool,
    buffered: Vec<SignalingPayload>,
}

impl IceCandidateBuffer {
    fn reset(&mut self) {
        self.initial_sdp_sent = false;
        self.buffered.clear();
    }

    fn push_or_ready(&mut self, payload: SignalingPayload) -> Option<SignalingPayload> {
        if self.initial_sdp_sent {
            Some(payload)
        } else {
            if self.buffered.len() < 64 {
                self.buffered.push(payload);
            }
            None
        }
    }

    fn mark_sent_and_drain(&mut self) -> Vec<SignalingPayload> {
        self.initial_sdp_sent = true;
        std::mem::take(&mut self.buffered)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum AuthHelloAction {
    Ignore,
    NewChallenge { nonce_b64: String },
    ResendChallenge { nonce_b64: String },
}

#[derive(Default)]
struct HostAuthState {
    nonce_b64: Option<String>,
    peer_hello: Option<(String, String, String, String)>, // device_id, device_name, pub_key, auth_mode
    authenticated: bool,
    prompt_open: bool,
    capture_started: bool,
}

impl HostAuthState {
    fn evaluate_auth_hello(
        &mut self,
        device_id: String,
        device_name: String,
        pub_key_spki_b64: String,
        auth_mode: String,
    ) -> AuthHelloAction {
        if self.authenticated || self.prompt_open {
            return AuthHelloAction::Ignore;
        }
        if let (Some(existing_nonce), Some((_, _, existing_pk, _))) =
            (&self.nonce_b64, &self.peer_hello)
        {
            if existing_pk == &pub_key_spki_b64 {
                return AuthHelloAction::ResendChallenge {
                    nonce_b64: existing_nonce.clone(),
                };
            }
        }
        let nonce_b64 = b64_encode(&random_bytes(32));
        self.nonce_b64 = Some(nonce_b64.clone());
        self.peer_hello = Some((device_id, device_name, pub_key_spki_b64, auth_mode));
        AuthHelloAction::NewChallenge { nonce_b64 }
    }
}

fn should_reset_stale_host_pc(
    has_pc: bool,
    current_pc_peer_id: Option<&str>,
    incoming_peer_id: &str,
    authenticated: bool,
) -> Result<bool, &'static str> {
    if !has_pc {
        return Ok(false);
    }
    if current_pc_peer_id == Some(incoming_peer_id) {
        return Ok(false);
    }
    if authenticated {
        return Err("Host session already authenticated with another peer");
    }
    Ok(true)
}

async fn restore_host_ready_state(
    lang: &str,
    last_relay_status: &Arc<Mutex<(usize, usize)>>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
    egui_ctx: &eframe::egui::Context,
) {
    let (open, total) = *last_relay_status.lock().await;
    if open > 0 {
        let _ = ui_tx.send(UiEvent::HostState(tr_vars(
            lang,
            "stateReadyRelays",
            &[("open", open.to_string()), ("total", total.to_string())],
        )));
    } else {
        let _ = ui_tx.send(UiEvent::HostState(tr(lang, "stateWaitingHost")));
    }
    egui_ctx.request_repaint();
}

#[allow(clippy::too_many_arguments)]
async fn reset_unauthenticated_host_pc(
    h: &PeerSessionHandle,
    lang: &str,
    remote_peer_id: &Arc<Mutex<Option<String>>>,
    pc_peer_id: &Arc<Mutex<Option<String>>>,
    pending_ice: &Arc<Mutex<Vec<RTCIceCandidateInit>>>,
    ice_buf: &Arc<Mutex<IceCandidateBuffer>>,
    host_state: &Arc<Mutex<HostAuthState>>,
    last_relay_status: &Arc<Mutex<(usize, usize)>>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
    egui_ctx: &eframe::egui::Context,
    warning: Option<String>,
) {
    if let Some(old_pc) = h.pc.lock().await.take() {
        let _ = old_pc.close().await;
    }
    if let Some(old_dc) = h.control_dc.lock().await.take() {
        let _ = old_dc.close().await;
    }
    if let Some(old_fdc) = h.file_dc.lock().await.take() {
        let _ = old_fdc.close().await;
    }
    *host_state.lock().await = HostAuthState::default();
    pending_ice.lock().await.clear();
    ice_buf.lock().await.reset();
    *pc_peer_id.lock().await = None;
    *remote_peer_id.lock().await = None;
    restore_host_ready_state(lang, last_relay_status, ui_tx, egui_ctx).await;
    if let Some(msg) = warning {
        let _ = ui_tx.send(UiEvent::HostWarning(msg));
        egui_ctx.request_repaint();
    }
}

#[allow(clippy::too_many_arguments)]
async fn ensure_host_pc(
    h: &PeerSessionHandle,
    cfg: &SessionConfig,
    sig: &NostrSignalingClient,
    target_peer_id: &str,
    remote_peer_id: &Arc<Mutex<Option<String>>>,
    pc_peer_id: &Arc<Mutex<Option<String>>>,
    pending_ice: &Arc<Mutex<Vec<RTCIceCandidateInit>>>,
    ice_buf: &Arc<Mutex<IceCandidateBuffer>>,
    ice_counters: &Arc<Mutex<Arc<IceCandidateCounters>>>,
    last_relay_status: &Arc<Mutex<(usize, usize)>>,
    rate_limiter: &Arc<Mutex<AuthRateLimiter>>,
    host_state: &Arc<Mutex<HostAuthState>>,
    trusted_set: &Arc<Mutex<HashSet<String>>>,
    active_transfers: &Arc<Mutex<HashMap<String, FileReassembler>>>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
    egui_ctx: &eframe::egui::Context,
) -> Result<Arc<RTCPeerConnection>, String> {
    let existing_pc = h.pc.lock().await.clone();
    if let Some(pc) = existing_pc {
        let cur_pid = pc_peer_id.lock().await.clone();
        let is_authed = host_state.lock().await.authenticated;
        match should_reset_stale_host_pc(true, cur_pid.as_deref(), target_peer_id, is_authed) {
            Ok(false) => {
                *remote_peer_id.lock().await = Some(target_peer_id.to_string());
                return Ok(pc);
            }
            Ok(true) => {
                crate::diag_log::log_line(
                    "HOST",
                    "resetting stale unauthenticated PeerConnection for new peer",
                );
                if let Some(old_pc) = h.pc.lock().await.take() {
                    let _ = old_pc.close().await;
                }
                if let Some(old_dc) = h.control_dc.lock().await.take() {
                    let _ = old_dc.close().await;
                }
                if let Some(old_fdc) = h.file_dc.lock().await.take() {
                    let _ = old_fdc.close().await;
                }
                *host_state.lock().await = HostAuthState::default();
                pending_ice.lock().await.clear();
                ice_buf.lock().await.reset();
                *pc_peer_id.lock().await = None;
            }
            Err(reason) => return Err(reason.to_string()),
        }
    }

    *remote_peer_id.lock().await = Some(target_peer_id.to_string());
    *pc_peer_id.lock().await = Some(target_peer_id.to_string());
    ice_buf.lock().await.reset();

    let api = build_webrtc_api()?;
    let (rtc_cfg, turn_srvs, turn_urls, custom_turn) = resolve_rtc_config(&cfg.turn_config).await;
    crate::diag_log::log_line(
        "HOST",
        &format!(
            "ice_cfg stun_urls={} turn_servers={} turn_urls={} custom_turn={}",
            DEFAULT_STUN_SERVERS.len(),
            turn_srvs,
            turn_urls,
            custom_turn
        ),
    );
    let pc = Arc::new(
        api.new_peer_connection(rtc_cfg)
            .await
            .map_err(|e| format!("new_peer_connection failed: {e}"))?,
    );
    *h.pc.lock().await = Some(pc.clone());

    let pc_counters = Arc::new(IceCandidateCounters::default());
    *ice_counters.lock().await = pc_counters.clone();
    attach_ice_diagnostics("HOST", &pc, pc_counters.clone());

    let sig_ice = sig.clone();
    let peer_ice = remote_peer_id.clone();
    let ice_buf_c = ice_buf.clone();
    let ice_cnt_tx = pc_counters.clone();
    pc.on_ice_candidate(Box::new(move |cand| {
        let sig_c = sig_ice.clone();
        let peer_c = peer_ice.clone();
        let buf_c = ice_buf_c.clone();
        let cnt_c = ice_cnt_tx.clone();
        Box::pin(async move {
            if let Some(c) = cand {
                if let Ok(init) = c.to_json() {
                    if init.candidate.trim().is_empty() {
                        return;
                    }
                    cnt_c.record_tx(&init.candidate);
                    let payload = SignalingPayload::Ice {
                        candidate: init.candidate,
                        sdp_mid: init.sdp_mid,
                        sdp_mline_index: init.sdp_mline_index,
                    };
                    if let Some(ready_payload) = buf_c.lock().await.push_or_ready(payload) {
                        if let Some(pid) = peer_c.lock().await.clone() {
                            sig_c.send_encrypted(&pid, &ready_payload).await;
                        }
                    }
                }
            }
        })
    }));

    // Unauthenticated incoming handshake watchdog: never leave Host stuck on "Incoming P2P..."
    {
        let h_wd = h.clone();
        let pc_wd = Arc::downgrade(&pc);
        let lang_wd = cfg.lang.clone();
        let remote_wd = remote_peer_id.clone();
        let pc_pid_wd = pc_peer_id.clone();
        let pend_wd = pending_ice.clone();
        let buf_wd = ice_buf.clone();
        let hs_wd = host_state.clone();
        let relays_wd = last_relay_status.clone();
        let ui_wd = ui_tx.clone();
        let ctx_wd = egui_ctx.clone();
        let cnt_wd = pc_counters.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(25)).await;
            if h_wd.closed.load(Ordering::SeqCst) {
                return;
            }
            if let Some(pc_ref) = pc_wd.upgrade() {
                let is_cur = h_wd
                    .pc
                    .lock()
                    .await
                    .as_ref()
                    .is_some_and(|cur| Arc::ptr_eq(cur, &pc_ref));
                if !is_cur {
                    return;
                }
                let still_waiting = {
                    let hs = hs_wd.lock().await;
                    !hs.authenticated && !hs.prompt_open
                };
                if still_waiting && pc_ref.connection_state() != RTCPeerConnectionState::Connected {
                    crate::diag_log::log_line(
                        "HOST",
                        &format!("unauth_handshake_timeout {}", cnt_wd.summary()),
                    );
                    reset_unauthenticated_host_pc(
                        &h_wd,
                        &lang_wd,
                        &remote_wd,
                        &pc_pid_wd,
                        &pend_wd,
                        &buf_wd,
                        &hs_wd,
                        &relays_wd,
                        &ui_wd,
                        &ctx_wd,
                        Some(tr(&lang_wd, "stateConnectionLost")),
                    )
                    .await;
                }
            }
        });
    }

    let h_state = h.clone();
    let pc_state = Arc::downgrade(&pc);
    let lang_state = cfg.lang.clone();
    let ui_state = ui_tx.clone();
    let ctx_state = egui_ctx.clone();
    let hs_state = host_state.clone();
    let remote_state = remote_peer_id.clone();
    let pc_pid_state = pc_peer_id.clone();
    let pend_state = pending_ice.clone();
    let buf_state = ice_buf.clone();
    let relays_state = last_relay_status.clone();
    let cnt_state = pc_counters.clone();
    pc.on_peer_connection_state_change(Box::new(move |st| {
        let h_c = h_state.clone();
        let pc_w = pc_state.clone();
        let lang_c = lang_state.clone();
        let ui_c = ui_state.clone();
        let ctx_c = ctx_state.clone();
        let hs_c = hs_state.clone();
        let remote_c = remote_state.clone();
        let pc_pid_c = pc_pid_state.clone();
        let pend_c = pend_state.clone();
        let buf_c = buf_state.clone();
        let relays_c = relays_state.clone();
        let cnt_c = cnt_state.clone();
        Box::pin(async move {
            crate::diag_log::log_line("HOST", &format!("pc_state={st:?}"));
            match st {
                RTCPeerConnectionState::Connected => {
                    if let Some(pc_ref) = pc_w.upgrade() {
                        let is_cur = h_c
                            .pc
                            .lock()
                            .await
                            .as_ref()
                            .is_some_and(|cur| Arc::ptr_eq(cur, &pc_ref));
                        if !is_cur {
                            return;
                        }
                    }
                    crate::diag_log::log_line("HOST", &cnt_c.summary());
                    let _ = ui_c.send(UiEvent::HostState(tr(&lang_c, "stateConnected")));
                    ctx_c.request_repaint();
                }
                RTCPeerConnectionState::Failed => {
                    if let Some(pc_ref) = pc_w.upgrade() {
                        let is_cur = h_c
                            .pc
                            .lock()
                            .await
                            .as_ref()
                            .is_some_and(|cur| Arc::ptr_eq(cur, &pc_ref));
                        if !is_cur {
                            return;
                        }
                    }
                    crate::diag_log::log_line("HOST", &cnt_c.summary());
                    let is_authed = hs_c.lock().await.authenticated;
                    if is_authed {
                        h_c.close(Some(tr(&lang_c, "stateConnectionLost")));
                        ctx_c.request_repaint();
                    } else {
                        crate::diag_log::log_line("HOST", "unauth_pc_failed_reset");
                        reset_unauthenticated_host_pc(
                            &h_c,
                            &lang_c,
                            &remote_c,
                            &pc_pid_c,
                            &pend_c,
                            &buf_c,
                            &hs_c,
                            &relays_c,
                            &ui_c,
                            &ctx_c,
                            Some(tr(&lang_c, "stateConnectionLost")),
                        )
                        .await;
                    }
                }
                RTCPeerConnectionState::Disconnected => {
                    // Allow brief transient ICE glitches (8s) to recover before dropping session
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(8)).await;
                        if h_c.closed.load(Ordering::SeqCst) {
                            return;
                        }
                        if let Some(pc_ref) = pc_w.upgrade() {
                            let is_cur = h_c
                                .pc
                                .lock()
                                .await
                                .as_ref()
                                .is_some_and(|cur| Arc::ptr_eq(cur, &pc_ref));
                            if !is_cur {
                                return;
                            }
                            let cur = pc_ref.connection_state();
                            if cur == RTCPeerConnectionState::Disconnected
                                || cur == RTCPeerConnectionState::Failed
                            {
                                let is_authed = hs_c.lock().await.authenticated;
                                if is_authed {
                                    h_c.close(Some(tr(&lang_c, "stateConnectionLost")));
                                    ctx_c.request_repaint();
                                } else {
                                    reset_unauthenticated_host_pc(
                                        &h_c,
                                        &lang_c,
                                        &remote_c,
                                        &pc_pid_c,
                                        &pend_c,
                                        &buf_c,
                                        &hs_c,
                                        &relays_c,
                                        &ui_c,
                                        &ctx_c,
                                        Some(tr(&lang_c, "stateConnectionLost")),
                                    )
                                    .await;
                                }
                            }
                        }
                    });
                }
                _ => {}
            }
        })
    }));

    let h_dc = h.clone();
    let cfg_dc = cfg.clone();
    let rl_dc = rate_limiter.clone();
    let hs_dc = host_state.clone();
    let ts_dc = trusted_set.clone();
    let at_dc = active_transfers.clone();
    let ui_dc = ui_tx.clone();
    let ctx_dc = egui_ctx.clone();
    let pc_dc = pc.clone();
    pc.on_data_channel(Box::new(move |dc: Arc<RTCDataChannel>| {
        let h_c = h_dc.clone();
        let cfg_c = cfg_dc.clone();
        let rl_c = rl_dc.clone();
        let hs_c = hs_dc.clone();
        let ts_c = ts_dc.clone();
        let at_c = at_dc.clone();
        let ui_c = ui_dc.clone();
        let ctx_c = ctx_dc.clone();
        let pc_c = pc_dc.clone();

        let label = dc.label().to_string();
        if label == "control" {
            let h_m = h_c.clone();
            let cfg_m = cfg_c.clone();
            let rl_m = rl_c.clone();
            let hs_m = hs_c.clone();
            let ts_m = ts_c.clone();
            let at_m = at_c.clone();
            let ui_m = ui_c.clone();
            let ctx_m = ctx_c.clone();
            let pc_m = pc_c.clone();
            dc.on_message(Box::new(move |msg: DataChannelMessage| {
                let h_in = h_m.clone();
                let cfg_in = cfg_m.clone();
                let rl_in = rl_m.clone();
                let hs_in = hs_m.clone();
                let ts_in = ts_m.clone();
                let at_in = at_m.clone();
                let ui_in = ui_m.clone();
                let ctx_in = ctx_m.clone();
                let pc_in = pc_m.clone();
                Box::pin(async move {
                    if msg.is_string {
                        if let Ok(txt) = std::str::from_utf8(&msg.data) {
                            if let Ok(pkt) = serde_json::from_str::<ControlPacket>(txt) {
                                handle_host_control_packet(
                                    pkt, &h_in, &pc_in, &cfg_in, &rl_in, &hs_in, &ts_in,
                                    &at_in, &ui_in, &ctx_in,
                                )
                                .await;
                            }
                        }
                    }
                })
            }));

            let h_open = h_c.clone();
            let dc_open = dc.clone();
            dc.on_open(Box::new(move || {
                let h_o = h_open.clone();
                let d_o = dc_open.clone();
                Box::pin(async move {
                    *h_o.control_dc.lock().await = Some(d_o);
                    h_o.dc_open_notify.notify_waiters();
                })
            }));

            Box::pin(async move {
                *h_c.control_dc.lock().await = Some(dc.clone());
                if dc.ready_state() == RTCDataChannelState::Open {
                    h_c.dc_open_notify.notify_waiters();
                }
            })
        } else if label == "file" {
            attach_file_dc_receiver(&dc, at_c, ui_c, ctx_c);
            Box::pin(async move {
                *h_c.file_dc.lock().await = Some(dc);
            })
        } else {
            Box::pin(async {})
        }
    }));

    Ok(pc)
}

#[allow(clippy::too_many_arguments)]
async fn handle_host_control_packet(
    pkt: ControlPacket,
    h: &PeerSessionHandle,
    pc: &Arc<RTCPeerConnection>,
    cfg: &SessionConfig,
    rate_limiter: &Arc<Mutex<AuthRateLimiter>>,
    host_state: &Arc<Mutex<HostAuthState>>,
    trusted_set: &Arc<Mutex<HashSet<String>>>,
    active_transfers: &Arc<Mutex<HashMap<String, FileReassembler>>>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
    egui_ctx: &eframe::egui::Context,
) {
    match pkt {
        ControlPacket::AuthHello {
            device_id,
            device_name,
            pub_key_spki_b64,
            auth_mode,
        } => {
            let (blocked, rem) = rate_limiter
                .lock()
                .await
                .is_blocked(&pub_key_spki_b64, now_ms());
            if blocked {
                h.send_control(ControlPacket::AuthResult {
                    ok: false,
                    reason: Some(format!("Too many attempts. Retry in {rem}s")),
                    screens: None,
                    platform: current_platform(),
                    device_name: None,
                });
                return;
            }
            let action = host_state.lock().await.evaluate_auth_hello(
                device_id,
                device_name,
                pub_key_spki_b64,
                auth_mode,
            );
            let nonce_b64 = match action {
                AuthHelloAction::Ignore => return,
                AuthHelloAction::NewChallenge { nonce_b64 }
                | AuthHelloAction::ResendChallenge { nonce_b64 } => nonce_b64,
            };
            h.send_control(ControlPacket::AuthChallenge {
                nonce_b64,
                salt_b64: cfg.password_record.as_ref().map(|r| r.salt_b64.clone()),
                iterations: cfg.password_record.as_ref().map(|r| r.iterations),
                require_password: cfg.password_record.is_some(),
            });
        }
        ControlPacket::AuthResponse {
            hmac_b64,
            signature_b64,
        } => {
            let (nonce_b64, peer_hello) = {
                let st = host_state.lock().await;
                (st.nonce_b64.clone(), st.peer_hello.clone())
            };
            let (Some(nonce_b64), Some((dev_id, dev_name, pub_key, auth_mode))) =
                (nonce_b64, peer_hello)
            else {
                return;
            };
            let Ok(nonce_bytes) = b64_decode(&nonce_b64) else {
                return;
            };
            if !verify_identity_signature(&pub_key, &nonce_bytes, &signature_b64) {
                h.send_control(ControlPacket::AuthResult {
                    ok: false,
                    reason: Some("Invalid device key signature".to_string()),
                    screens: None,
                    platform: current_platform(),
                    device_name: None,
                });
                return;
            }

            let is_trusted = trusted_set.lock().await.contains(&pub_key);
            let password_ok = match (&cfg.password_record, &hmac_b64) {
                (Some(rec), Some(mac)) => verify_challenge_response(rec, &nonce_b64, mac),
                _ => false,
            };

            let granted = if is_trusted
                && (cfg.password_record.is_none() || password_ok || auth_mode == "prompt")
            {
                true
            } else if cfg.password_record.is_some() && password_ok {
                true
            } else if cfg.password_record.is_some() && auth_mode == "password" {
                let (blocked, left) = rate_limiter
                    .lock()
                    .await
                    .record_failure(&pub_key, now_ms());
                let msg = if blocked {
                    "Too many attempts. Blocked for 5 minutes.".to_string()
                } else {
                    format!("Wrong password (attempts left: {left})")
                };
                h.send_control(ControlPacket::AuthResult {
                    ok: false,
                    reason: Some(msg),
                    screens: None,
                    platform: current_platform(),
                    device_name: None,
                });
                return;
            } else {
                let fp = compute_key_fingerprint(&pub_key);
                let pairing = compute_pairing_code(&cfg.identity.pub_key_spki_b64, &pub_key);
                let (tx, rx) = oneshot::channel();
                host_state.lock().await.prompt_open = true;
                let _ = ui_tx.send(UiEvent::HostAuthPrompt(IncomingAuthPrompt {
                    device_id: dev_id.clone(),
                    device_name: dev_name.clone(),
                    pub_key_spki_b64: pub_key.clone(),
                    fingerprint: fp.clone(),
                    pairing_code: pairing,
                    responder: Some(tx),
                }));
                egui_ctx.request_repaint();
                let dec = rx.await.unwrap_or(AuthDecision::Deny);
                host_state.lock().await.prompt_open = false;
                match dec {
                    AuthDecision::Deny => false,
                    AuthDecision::Allow => true,
                    AuthDecision::AllowTrust => {
                        trusted_set.lock().await.insert(pub_key.clone());
                        let _ = ui_tx.send(UiEvent::HostTrustPeerAdded(TrustedPeer {
                            pub_key_spki_b64: pub_key.clone(),
                            fingerprint: fp,
                            device_name: dev_name.clone(),
                            device_id: dev_id.clone(),
                            added_at: now_ms(),
                        }));
                        true
                    }
                }
            };

            if !granted {
                h.send_control(ControlPacket::AuthResult {
                    ok: false,
                    reason: Some("Access denied by user".to_string()),
                    screens: None,
                    platform: current_platform(),
                    device_name: None,
                });
                h.close(Some("Denied".to_string()));
                return;
            }

            rate_limiter.lock().await.record_success(&pub_key);
            set_control_authorized(true);

            let should_start_capture = {
                let mut st = host_state.lock().await;
                st.authenticated = true;
                let was = st.capture_started;
                st.capture_started = true;
                !was
            };

            if should_start_capture {
                if let Err(err) =
                    start_host_media_tracks_and_renegotiate(h, pc, cfg.lang.clone(), egui_ctx.clone())
                        .await
                {
                    let _ = ui_tx.send(UiEvent::HostState(format!("Media init error: {err}")));
                }
            }

            let mut screens: Vec<ScreenInfo> = enumerate_monitors()
                .iter()
                .map(|m| m.to_screen_info())
                .collect();
            if screens.is_empty() {
                screens.push(ScreenInfo {
                    id: "primary".to_string(),
                    name: "Screen 1 (1920x1080)".to_string(),
                    width: 1920,
                    height: 1080,
                    is_primary: true,
                });
            }
            crate::diag_log::log_line(
                "HOST",
                &format!("auth_result ok=true screens={}", screens.len()),
            );
            h.send_control(ControlPacket::AuthResult {
                ok: true,
                reason: None,
                screens: Some(screens),
                platform: current_platform(),
                device_name: Some(cfg.my_device_name.clone()),
            });
            let _ = ui_tx.send(UiEvent::HostAuthenticated {
                peer_name: dev_name,
            });
            egui_ctx.request_repaint();
            if let Some(sig) = h.signaling.lock().await.take() {
                sig.close().await;
            }
        }
        other => {
            if !host_state.lock().await.authenticated {
                return;
            }
            match other {
                ControlPacket::MouseMove { x_norm, y_norm, .. } => {
                    inject_mouse_move(x_norm, y_norm);
                }
                ControlPacket::MouseButton {
                    button,
                    down,
                    x_norm,
                    y_norm,
                } => {
                    inject_mouse_button(&button, down, x_norm, y_norm);
                }
                ControlPacket::MouseWheel { delta_x, delta_y } => {
                    inject_mouse_wheel(delta_x, delta_y);
                }
                ControlPacket::KeyEvent {
                    code,
                    key,
                    down,
                    ctrl,
                    alt,
                    shift,
                    meta,
                } => {
                    inject_key_event(&code, &key, down, ctrl, alt, shift, meta);
                }
                ControlPacket::TextInput { text } => {
                    inject_text(&text);
                }
                ControlPacket::SelectScreen { screen_id } => {
                    crate::diag_log::log_line("HOST", &format!("select_screen id={screen_id}"));
                    set_selected_display_id(Some(screen_id));
                    h.capture_ctrl.screen_changed.store(true, Ordering::SeqCst);
                    h.capture_ctrl.force_keyframe.store(true, Ordering::SeqCst);
                }
                ControlPacket::SetStreamConfig { preset, max_fps } => {
                    crate::diag_log::log_line(
                        "HOST",
                        &format!("stream_config preset={preset:?} max_fps={max_fps:?}"),
                    );
                    h.capture_ctrl.set_preset(preset, max_fps.unwrap_or(60));
                }
                ControlPacket::ClipboardSync { text } => {
                    write_clipboard_text(&text);
                    let _ = ui_tx.send(UiEvent::ClipboardReceived(text));
                    egui_ctx.request_repaint();
                }
                ControlPacket::FileOffer {
                    transfer_id,
                    name,
                    size,
                    sha256,
                } => {
                    active_transfers.lock().await.insert(
                        transfer_id.clone(),
                        FileReassembler::new(transfer_id.clone(), name, size, sha256),
                    );
                    h.send_control(ControlPacket::FileAccept {
                        transfer_id,
                        accepted: true,
                        reason: None,
                    });
                }
                ControlPacket::FileAccept {
                    transfer_id,
                    accepted,
                    ..
                } => {
                    if accepted {
                        pump_outgoing_file(h.clone(), transfer_id, egui_ctx.clone());
                    } else {
                        h.outgoing_files.lock().await.remove(&transfer_id);
                    }
                }
                ControlPacket::RenegotiateAnswer { sdp } => {
                    crate::diag_log::log_line(
                        "HOST",
                        &format!("reneg_answer_rx {}", crate::diag_log::summarize_sdp(&sdp)),
                    );
                    match RTCSessionDescription::answer(sdp) {
                        Ok(desc) => {
                            if let Err(e) = pc.set_remote_description(desc).await {
                                crate::diag_log::log_line(
                                    "HOST",
                                    &format!("reneg_answer_apply_err={e}"),
                                );
                            } else {
                                crate::diag_log::log_line("HOST", "reneg_answer_apply=ok");
                            }
                        }
                        Err(e) => {
                            crate::diag_log::log_line(
                                "HOST",
                                &format!("reneg_answer_parse_err={e}"),
                            );
                        }
                    }
                }
                ControlPacket::SessionBye { reason } => {
                    h.close(reason);
                }
                _ => {}
            }
        }
    }
}

async fn start_host_media_tracks_and_renegotiate(
    h: &PeerSessionHandle,
    pc: &Arc<RTCPeerConnection>,
    lang: String,
    egui_ctx: eframe::egui::Context,
) -> Result<(), String> {
    let track = Arc::new(TrackLocalStaticRTP::new(
        RTCRtpCodecCapability {
            mime_type: MIME_TYPE_H264.to_owned(),
            clock_rate: 90000,
            channels: 0,
            sdp_fmtp_line:
                "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f".to_owned(),
            rtcp_feedback: vec![],
        },
        "video".to_owned(),
        "DD_STREAM".to_owned(),
    ));

    let rtp_sender = pc
        .add_track(Arc::clone(&track) as Arc<dyn TrackLocal + Send + Sync>)
        .await
        .map_err(|e| format!("add_track video failed: {e}"))?;

    // Drain video RTCP packets and trigger IDR keyframes on PLI/FIR
    let ctrl_rtcp = h.capture_ctrl.clone();
    tokio::spawn(async move {
        let mut buf = vec![0u8; 1500];
        let mut pli_count = 0u64;
        while let Ok((pkts, _)) = rtp_sender.read(&mut buf).await {
            if ctrl_rtcp.stop.load(Ordering::SeqCst) {
                break;
            }
            for pkt in pkts {
                let s = format!("{pkt:?}");
                if s.contains("PictureLossIndication") || s.contains("FullIntraRequest") {
                    pli_count += 1;
                    if pli_count <= 5 || pli_count % 20 == 0 {
                        crate::diag_log::log_line("HOST", &format!("rtcp_rx_pli count={pli_count}"));
                    }
                    ctrl_rtcp.force_keyframe.store(true, Ordering::SeqCst);
                }
            }
        }
    });

    // Add 48 kHz Stereo Opus audio track (WASAPI loopback system audio)
    let audio_track = Arc::new(TrackLocalStaticSample::new(
        RTCRtpCodecCapability {
            mime_type: MIME_TYPE_OPUS.to_owned(),
            clock_rate: 48000,
            channels: 2,
            sdp_fmtp_line: "minptime=10;useinbandfec=1".to_owned(),
            rtcp_feedback: vec![],
        },
        "audio".to_owned(),
        "DD_STREAM".to_owned(),
    ));
    if let Ok(audio_sender) = pc
        .add_track(Arc::clone(&audio_track) as Arc<dyn TrackLocal + Send + Sync>)
        .await
    {
        let ctrl_audio_rtcp = h.capture_ctrl.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 1500];
            while audio_sender.read(&mut buf).await.is_ok() {
                if ctrl_audio_rtcp.stop.load(Ordering::SeqCst) {
                    break;
                }
            }
        });
    }

    // Renegotiate over the open encrypted control DataChannel
    let offer = pc
        .create_offer(None)
        .await
        .map_err(|e| format!("create_offer renegotiate failed: {e}"))?;
    let sdp = offer.sdp.clone();
    pc.set_local_description(offer)
        .await
        .map_err(|e| format!("set_local_description renegotiate failed: {e}"))?;
    crate::diag_log::log_line(
        "HOST",
        &format!("reneg_offer_tx {}", crate::diag_log::summarize_sdp(&sdp)),
    );
    h.send_control(ControlPacket::RenegotiateOffer { sdp });

    // Dedicated OS thread for screen capture + H.264 low-latency encoding + smooth RTP pacing
    let h_cap = h.clone();
    let rt_handle = h.rt.clone();
    let ui_tx_cap = h.ui_tx.clone();
    std::thread::spawn(move || {
        let ui_tx_panic = ui_tx_cap.clone();
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = rt_handle.enter();
            run_host_capture_encode_loop(h_cap, track, rt_handle.clone(), ui_tx_cap, lang, egui_ctx);
        })) {
            let msg = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("unknown panic");
            let _ = ui_tx_panic.send(UiEvent::HostWarning(format!("Video thread panic: {msg}")));
        }
    });

    // Dedicated OS thread for system loopback capture + 48 kHz stereo Opus encoding
    let stop_audio = h.closed.clone();
    let rt_audio = h.rt.clone();
    std::thread::spawn(move || {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = rt_audio.enter();
            run_host_audio_loop(stop_audio, audio_track, rt_audio.clone());
        }));
    });

    Ok(())
}

fn write_host_video_diag(
    monitor: (u32, u32),
    bound: bool,
    encoder: (u32, u32, u32),
    frames: u64,
    rtp_pkts: u64,
    last_err: &str,
) {
    if let Some(dir) = crate::config::config_path().parent() {
        let _ = std::fs::create_dir_all(dir);
        let safe_err: String = last_err.chars().take(180).collect();
        let line = format!(
            "monitor={}x{}, bound={}, encoder={}x{}@{}, frames={}, rtp_pkts={}, last_err={}\n",
            monitor.0, monitor.1, bound, encoder.0, encoder.1, encoder.2, frames, rtp_pkts, safe_err
        );
        let _ = std::fs::write(dir.join("host_video_diag.txt"), line);
    }
}

pub(crate) fn is_fatal_capture_error(cap_err: &str) -> bool {
    if cap_err == "Waiting for first Wayland PipeWire frame" {
        return false;
    }
    if cap_err == "No Linux display capture backend available" {
        return true;
    }
    let lower = cap_err.to_ascii_lowercase();
    [
        "wayland",
        "portal",
        "remotedesktop",
        "remote_desktop",
        "screencast",
        "pipewire",
        "gst-launch",
        "create_session",
        "select_devices",
        "select_sources",
        "open_pipe_wire_remote",
    ]
    .iter()
    .any(|pat| lower.contains(pat))
}

fn run_host_capture_encode_loop(
    h: PeerSessionHandle,
    track: Arc<TrackLocalStaticRTP>,
    rt: tokio::runtime::Handle,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
    lang: String,
    egui_ctx: eframe::egui::Context,
) {
    let ctrl = h.capture_ctrl.clone();
    let mut capturer = ScreenCapturer::new(get_selected_monitor());
    let mut encoder: Option<H264Encoder> = None;
    let mut packetizer = new_packetizer(
        1000,
        0,
        0,
        Box::new(H264Payloader::default()),
        Box::new(new_random_sequencer()),
        90_000,
    );
    let mut active_preset = ctrl.preset();
    let mut active_fps = ctrl.max_fps.load(Ordering::SeqCst).clamp(15, 60);
    let mut last_src_dims: (u32, u32) = (0, 0);
    let mut enc_dims: (u32, u32, u32) = (0, 0, 0);
    let start_instant = Instant::now();
    let mut last_encode_at: Option<Instant> = None;
    let mut last_kf_at = Instant::now() - Duration::from_secs(10);
    let mut frame_idx = 0u64;
    let mut rtp_pkts_sent = 0u64;
    let mut reported_capture_err = false;
    let mut reported_enc_init_err = false;
    let mut reported_encode_err = false;
    let mut reported_rtp_err = false;
    let mut reported_paused_stall = false;
    let mut paused_since: Option<Instant> = None;
    let mut first_bound_logged = false;
    let mut last_diag_err: String;
    let mut last_stats_log = Instant::now();

    crate::diag_log::log_line("HOST", "video_loop_start");
    write_host_video_diag((0, 0), false, (0, 0, 0), 0, 0, "starting");

    while !ctrl.stop.load(Ordering::SeqCst) {
        let frame_start = Instant::now();

        if ctrl.screen_changed.swap(false, Ordering::SeqCst) {
            crate::diag_log::log_line("HOST", "screen_switched");
            capturer.switch_monitor(get_selected_monitor());
            encoder = None;
            last_src_dims = (0, 0);
            enc_dims = (0, 0, 0);
            write_host_video_diag(
                last_src_dims,
                first_bound_logged,
                enc_dims,
                frame_idx,
                rtp_pkts_sent,
                "screen_switched",
            );
        }

        let desired_preset = ctrl.preset();
        let desired_fps = ctrl.max_fps.load(Ordering::SeqCst).clamp(15, 60);
        if desired_preset != active_preset || desired_fps != active_fps {
            active_preset = desired_preset;
            active_fps = desired_fps;
            encoder = None;
        }

        let target_interval = Duration::from_micros(1_000_000 / (active_fps as u64).max(1));
        let bgra = match capturer.capture_bgra(16) {
            Ok(frame) => frame,
            Err(cap_err) => {
                let extra_err = take_last_capture_error();
                let is_wayland_warmup = cap_err == "Waiting for first Wayland PipeWire frame";
                if is_wayland_warmup && start_instant.elapsed() < Duration::from_secs(4) {
                    if let Some(warn) = extra_err {
                        let _ = ui_tx.send(UiEvent::HostWarning(warn));
                        egui_ctx.request_repaint();
                    }
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                let msg = extra_err.unwrap_or_else(|| format!("Screen capture error: {cap_err}"));
                let is_fatal_wayland_or_portal =
                    is_fatal_capture_error(&cap_err) || is_fatal_capture_error(&msg);
                last_diag_err = msg.clone();
                if !reported_capture_err {
                    let _ = ui_tx.send(UiEvent::HostWarning(msg.clone()));
                    egui_ctx.request_repaint();
                    reported_capture_err = true;
                    write_host_video_diag(
                        last_src_dims,
                        first_bound_logged,
                        enc_dims,
                        frame_idx,
                        rtp_pkts_sent,
                        &last_diag_err,
                    );
                }
                if is_fatal_wayland_or_portal {
                    #[cfg(test)]
                    if cap_err == "No Linux display capture backend available" {
                        break;
                    }
                    crate::diag_log::log_line("HOST", &format!("fatal_capture_err={msg}"));
                    let close_reason = if msg.trim().is_empty() {
                        tr(&lang, "captureStopped")
                    } else {
                        msg
                    };
                    h.close(Some(close_reason));
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
        };
        reported_capture_err = false;
        if let Some(warn) = take_last_capture_error() {
            write_host_video_diag(
                last_src_dims,
                first_bound_logged,
                enc_dims,
                frame_idx,
                rtp_pkts_sent,
                &warn,
            );
            let _ = ui_tx.send(UiEvent::HostWarning(warn));
        }

        // Wait until the WebRTC video track is bound (and unpaused) before advancing sequence numbers
        if rt.block_on(track.all_binding_paused()) {
            let stalled = paused_since.get_or_insert_with(Instant::now).elapsed()
                > Duration::from_secs(3);
            if stalled && !reported_paused_stall {
                reported_paused_stall = true;
                last_diag_err = "WebRTC video track binding stalled (>3s)".to_string();
                crate::diag_log::log_line("HOST", "track_binding_stalled >3s");
                let _ = ui_tx.send(UiEvent::HostWarning(last_diag_err.clone()));
                write_host_video_diag(
                    (bgra.width, bgra.height),
                    false,
                    enc_dims,
                    frame_idx,
                    rtp_pkts_sent,
                    &last_diag_err,
                );
            }
            std::thread::sleep(Duration::from_millis(15));
            continue;
        }
        paused_since = None;

        if (bgra.width, bgra.height) != last_src_dims {
            encoder = None;
            last_src_dims = (bgra.width, bgra.height);
        }

        // Throttle unchanged static-screen re-encodes to ~6.5 FPS while keeping dirty frames at 60 FPS
        let force_kf_pending = frame_idx == 0
            || ctrl.force_keyframe.load(Ordering::SeqCst)
            || last_kf_at.elapsed() >= Duration::from_secs(5);
        if bgra.is_duplicate
            && !force_kf_pending
            && encoder.is_some()
            && last_encode_at
                .map(|t| t.elapsed() < Duration::from_millis(150))
                .unwrap_or(false)
        {
            std::thread::sleep(Duration::from_millis(8));
            continue;
        }

        // Ensure encoder matches current capture aspect & preset (with 4-tier fallback ladder)
        if encoder.is_none() {
            let bitrate = active_preset.target_bitrate_bps();
            let (ew, eh) = compute_encode_dimensions(
                bgra.width,
                bgra.height,
                active_preset.max_height(),
                3840,
                2160,
            );
            let (fw720, fh720) =
                compute_encode_dimensions(bgra.width, bgra.height, Some(720), 1280, 1280);
            let (fw_safe, fh_safe) =
                compute_encode_dimensions(bgra.width, bgra.height, Some(720), 1280, 720);

            let candidates = [
                (ew, eh, active_fps, bitrate),
                (ew, eh, 30, bitrate.min(4_500_000)),
                (fw720, fh720, 30, 2_500_000),
                (fw_safe, fh_safe, 24, 2_000_000),
            ];
            let mut last_err = String::new();
            let mut chosen: Option<(H264Encoder, u32, u32, u32)> = None;
            for (cw, ch, cfps, cbps) in candidates {
                match H264Encoder::new(cw, ch, cfps, cbps) {
                    Ok(enc) => {
                        chosen = Some((enc, cw, ch, cfps));
                        break;
                    }
                    Err(e) => {
                        last_err = e;
                    }
                }
            }
            match chosen {
                Some((enc, cw, ch, cfps)) => {
                    encoder = Some(enc);
                    enc_dims = (cw, ch, cfps);
                    reported_enc_init_err = false;
                    ctrl.force_keyframe.store(true, Ordering::SeqCst);
                    crate::diag_log::log_line(
                        "HOST",
                        &format!("encoder_init={}x{}@{} src={}x{}", cw, ch, cfps, bgra.width, bgra.height),
                    );
                }
                None => {
                    let msg = format!("H.264 encoder init error ({ew}x{eh}@{active_fps}): {last_err}");
                    last_diag_err = msg.clone();
                    if !reported_enc_init_err {
                        crate::diag_log::log_line("HOST", &format!("encoder_init_err={msg}"));
                        let _ = ui_tx.send(UiEvent::HostWarning(msg));
                        reported_enc_init_err = true;
                        write_host_video_diag(
                            last_src_dims,
                            true,
                            (ew, eh, active_fps),
                            frame_idx,
                            rtp_pkts_sent,
                            &last_diag_err,
                        );
                    }
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
            }
        }

        let Some(enc) = encoder.as_mut() else {
            continue;
        };

        let ts_100ns = (start_instant.elapsed().as_nanos() / 100) as i64;
        let force_kf = ctrl.force_keyframe.swap(false, Ordering::SeqCst)
            || frame_idx == 0
            || last_kf_at.elapsed() >= Duration::from_secs(5);
        let actual_duration = last_encode_at
            .map(|t| t.elapsed().clamp(target_interval, Duration::from_millis(200)))
            .unwrap_or(target_interval);
        last_encode_at = Some(Instant::now());
        if force_kf {
            last_kf_at = Instant::now();
        }
        frame_idx += 1;

        match enc.encode_bgra(&bgra, ts_100ns, force_kf) {
            Ok(annex_b) => {
                reported_encode_err = false;
                if !annex_b.is_empty() {
                    let nal_summary = if frame_idx <= 3
                        || frame_idx % 100 == 0
                        || last_stats_log.elapsed() >= Duration::from_secs(5)
                    {
                        Some(crate::diag_log::summarize_h264_nals(&annex_b))
                    } else {
                        None
                    };
                    let samples = (actual_duration.as_secs_f64() * 90_000.0).round() as u32;
                    if let Ok(packets) = packetizer.packetize(&Bytes::from(annex_b), samples) {
                        let max_pkt_len = packets.iter().map(|p| p.payload.len()).max().unwrap_or(0);
                        let total_pkts_in_frame = packets.len();
                        let mut frame_pkts_sent = 0u64;
                        let mut frame_pkts_zero = 0u64;
                        let mut send_err: Option<String> = None;
                        let mut send_one = |pkt: &webrtc::rtp::packet::Packet| {
                            match rt.block_on(track.write_rtp(pkt)) {
                                Ok(n) if n > 0 => {
                                    frame_pkts_sent += 1;
                                }
                                Ok(_) => {
                                    frame_pkts_zero += 1;
                                }
                                Err(e) => {
                                    if send_err.is_none() {
                                        send_err = Some(e.to_string());
                                    }
                                }
                            }
                        };

                        if packets.len() <= 8 {
                            for pkt in &packets {
                                send_one(pkt);
                            }
                        } else {
                            // Smooth micro-batch RTP pacing (~32 Mbps, capped at 16ms/frame) prevents
                            // home WAN router TX queue tail-drops on 100+ packet IDR keyframes.
                            let total_bytes: usize =
                                packets.iter().map(|p| p.payload.len() + 28).sum();
                            let total_span_us =
                                ((total_bytes as u64 * 8 * 1_000_000) / 32_000_000).min(16_000);
                            let send_start = Instant::now();
                            let total_pkts = packets.len();
                            let mut sent = 0usize;
                            for chunk in packets.chunks(4) {
                                if ctrl.stop.load(Ordering::Relaxed) {
                                    break;
                                }
                                for pkt in chunk {
                                    send_one(pkt);
                                }
                                sent += chunk.len();
                                if sent < total_pkts && total_span_us > 0 {
                                    let target_us =
                                        (sent as u64 * total_span_us) / (total_pkts as u64);
                                    let target_dur = Duration::from_micros(target_us);
                                    #[cfg(target_os = "windows")]
                                    {
                                        while send_start.elapsed() < target_dur {
                                            if ctrl.stop.load(Ordering::Relaxed) {
                                                break;
                                            }
                                            std::thread::yield_now();
                                        }
                                    }
                                    #[cfg(not(target_os = "windows"))]
                                    {
                                        while let Some(rem) =
                                            target_dur.checked_sub(send_start.elapsed())
                                        {
                                            if ctrl.stop.load(Ordering::Relaxed) {
                                                break;
                                            }
                                            std::thread::sleep(rem.min(Duration::from_micros(500)));
                                        }
                                    }
                                }
                            }
                        }

                        rtp_pkts_sent += frame_pkts_sent;
                        if let Some(ref ns) = nal_summary {
                            last_stats_log = Instant::now();
                            crate::diag_log::log_line(
                                "HOST",
                                &format!(
                                    "frame=#{frame_idx} src={}x{} enc={}x{}@{} kf={force_kf} {ns} pkts={total_pkts_in_frame} max_pkt={max_pkt_len} ok={frame_pkts_sent} zero={frame_pkts_zero} err={send_err:?}",
                                    bgra.width, bgra.height, enc_dims.0, enc_dims.1, enc_dims.2
                                ),
                            );
                        }
                        if let Some(err) = send_err {
                            last_diag_err = format!("RTP send error: {err}");
                            if !reported_rtp_err {
                                reported_rtp_err = true;
                                crate::diag_log::log_line("HOST", &last_diag_err);
                                let _ = ui_tx.send(UiEvent::HostWarning(last_diag_err.clone()));
                                write_host_video_diag(
                                    last_src_dims,
                                    true,
                                    enc_dims,
                                    frame_idx,
                                    rtp_pkts_sent,
                                    &last_diag_err,
                                );
                            }
                        } else if frame_pkts_sent > 0 {
                            reported_rtp_err = false;
                            if !first_bound_logged || frame_idx % 100 == 0 {
                                first_bound_logged = true;
                                write_host_video_diag(
                                    last_src_dims,
                                    true,
                                    enc_dims,
                                    frame_idx,
                                    rtp_pkts_sent,
                                    "ok",
                                );
                            }
                        }
                    }
                }
            }
            Err(err) => {
                let msg = format!("H.264 encode error: {err}");
                last_diag_err = msg.clone();
                if !reported_encode_err {
                    let _ = ui_tx.send(UiEvent::HostWarning(msg));
                    reported_encode_err = true;
                    write_host_video_diag(
                        last_src_dims,
                        true,
                        enc_dims,
                        frame_idx,
                        rtp_pkts_sent,
                        &last_diag_err,
                    );
                }
                encoder = None;
            }
        }

        let elapsed = frame_start.elapsed();
        if elapsed < target_interval {
            std::thread::sleep(target_interval - elapsed);
        }
    }
    crate::diag_log::log_line(
        "HOST",
        &format!("video_loop_exit frames={frame_idx} rtp_sent={rtp_pkts_sent}"),
    );
}

#[derive(Debug, PartialEq, Eq)]
enum ClientPeerReadyAction {
    CreateNew,
    IgnoreDuplicateSamePeer,
    ResetStaleAndRecreate,
    IgnoreAlreadyAuthenticated,
}

fn plan_client_peer_ready(
    has_pc: bool,
    current_pc_peer_id: Option<&str>,
    incoming_peer_id: &str,
    authenticated: bool,
) -> ClientPeerReadyAction {
    if authenticated {
        return ClientPeerReadyAction::IgnoreAlreadyAuthenticated;
    }
    if !has_pc {
        return ClientPeerReadyAction::CreateNew;
    }
    if current_pc_peer_id == Some(incoming_peer_id) {
        ClientPeerReadyAction::IgnoreDuplicateSamePeer
    } else {
        ClientPeerReadyAction::ResetStaleAndRecreate
    }
}

pub fn start_client_session(
    cfg: SessionConfig,
    target_device_id: String,
    password: String,
    initial_preset: StreamResolutionPreset,
    initial_muted: bool,
    latest_frame: SharedLatestFrame,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
    egui_ctx: eframe::egui::Context,
) -> Result<PeerSessionHandle, String> {
    let (sig, mut sig_rx) = NostrSignalingClient::start(
        SignalingRole::Client,
        &target_device_id,
        cfg.relays.clone(),
    )?;

    let rt = crate::platform::tokio_handle()
        .ok_or_else(|| "Tokio runtime unavailable".to_string())?;
    let handle = PeerSessionHandle::new(
        rt.clone(),
        sig.clone(),
        ui_tx.clone(),
        SignalingRole::Client,
        initial_muted,
    );
    crate::diag_log::init_session("CLIENT");

    let h = handle.clone();
    rt.spawn(async move {
        let remote_peer_id = h.remote_peer_id.clone();
        let pc_peer_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let client_authenticated = Arc::new(AtomicBool::new(false));
        let pending_ice: Arc<Mutex<Vec<RTCIceCandidateInit>>> = Arc::new(Mutex::new(Vec::new()));
        let active_transfers: Arc<Mutex<HashMap<String, FileReassembler>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let rx_frames_counter = Arc::new(AtomicU32::new(0));
        let rx_bytes_counter = Arc::new(AtomicU64::new(0));
        let ice_buf = Arc::new(Mutex::new(IceCandidateBuffer::default()));
        let ice_counters: Arc<Mutex<Arc<IceCandidateCounters>>> =
            Arc::new(Mutex::new(Arc::new(IceCandidateCounters::default())));

        // Live stats ticker (FPS + bitrate)
        {
            let h_st = h.clone();
            let ui_st = ui_tx.clone();
            let ctx_st = egui_ctx.clone();
            let f_cnt = rx_frames_counter.clone();
            let b_cnt = rx_bytes_counter.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    if h_st.closed.load(Ordering::SeqCst) {
                        break;
                    }
                    let fps = f_cnt.swap(0, Ordering::Relaxed);
                    let bytes = b_cnt.swap(0, Ordering::Relaxed);
                    let bitrate_kbps = ((bytes * 8) / 1000) as u32;
                    let _ = ui_st.send(UiEvent::ClientStats(SessionStats {
                        fps,
                        rtt_ms: 0,
                        bitrate_kbps,
                    }));
                    ctx_st.request_repaint();
                }
            });
        }

        while let Some(ev) = sig_rx.recv().await {
            if h.closed.load(Ordering::SeqCst) {
                break;
            }
            match ev {
                SignalingEvent::RelayStatus { .. } => {}
                SignalingEvent::PeerReady { peer_session_id } => {
                    let has_pc = h.pc.lock().await.is_some();
                    let cur_pid = pc_peer_id.lock().await.clone();
                    let is_authed = client_authenticated.load(Ordering::SeqCst);
                    match plan_client_peer_ready(
                        has_pc,
                        cur_pid.as_deref(),
                        &peer_session_id,
                        is_authed,
                    ) {
                        ClientPeerReadyAction::IgnoreAlreadyAuthenticated => {
                            continue;
                        }
                        ClientPeerReadyAction::IgnoreDuplicateSamePeer => {
                            crate::diag_log::log_line("CLIENT", "peer_ready_dup_ignored");
                            continue;
                        }
                        ClientPeerReadyAction::ResetStaleAndRecreate => {
                            crate::diag_log::log_line(
                                "CLIENT",
                                "resetting stale unauthenticated PeerConnection for new peer",
                            );
                            if let Some(old_pc) = h.pc.lock().await.take() {
                                let _ = old_pc.close().await;
                            }
                            if let Some(old_dc) = h.control_dc.lock().await.take() {
                                let _ = old_dc.close().await;
                            }
                            if let Some(old_fdc) = h.file_dc.lock().await.take() {
                                let _ = old_fdc.close().await;
                            }
                            pending_ice.lock().await.clear();
                            ice_buf.lock().await.reset();
                            *pc_peer_id.lock().await = None;
                        }
                        ClientPeerReadyAction::CreateNew => {}
                    }

                    crate::diag_log::log_line("CLIENT", "peer_ready");
                    *remote_peer_id.lock().await = Some(peer_session_id.clone());
                    *pc_peer_id.lock().await = Some(peer_session_id.clone());
                    ice_buf.lock().await.reset();
                    let _ = ui_tx.send(UiEvent::ClientState(tr(&cfg.lang, "statePeerFound")));
                    egui_ctx.request_repaint();

                    let Ok(pc) = setup_client_pc(
                        &h,
                        &cfg,
                        &sig,
                        &remote_peer_id,
                        &ice_buf,
                        &ice_counters,
                        &client_authenticated,
                        &password,
                        initial_preset,
                        &latest_frame,
                        &active_transfers,
                        &rx_frames_counter,
                        &rx_bytes_counter,
                        &ui_tx,
                        &egui_ctx,
                    )
                    .await
                    else {
                        crate::diag_log::log_line("CLIENT", "setup_client_pc_err");
                        h.close(Some("Failed to initialize WebRTC".to_string()));
                        break;
                    };

                    match pc.create_offer(None).await {
                        Ok(offer) => match gather_and_get_local_sdp(&pc, offer).await {
                            Ok(sdp) => {
                                crate::diag_log::log_line(
                                    "CLIENT",
                                    &format!("offer_tx {}", crate::diag_log::summarize_sdp(&sdp)),
                                );
                                sig.send_encrypted(
                                    &peer_session_id,
                                    &SignalingPayload::Offer { sdp },
                                )
                                .await;
                                let buffered = ice_buf.lock().await.mark_sent_and_drain();
                                for cand_payload in buffered {
                                    sig.send_encrypted(&peer_session_id, &cand_payload).await;
                                }
                            }
                            Err(e) => {
                                crate::diag_log::log_line("CLIENT", &format!("offer_gather_err={e}"));
                                h.close(Some(e));
                                break;
                            }
                        },
                        Err(e) => {
                            crate::diag_log::log_line("CLIENT", &format!("create_offer_err={e}"));
                            h.close(Some(format!("create_offer failed: {e}")));
                            break;
                        }
                    }
                }
                SignalingEvent::Payload {
                    peer_session_id,
                    payload,
                } => {
                    let expected_peer = remote_peer_id.lock().await.clone();
                    if expected_peer.as_deref() != Some(peer_session_id.as_str()) {
                        continue;
                    }
                    let Some(pc) = h.pc.lock().await.clone() else {
                        continue;
                    };
                    match payload {
                        SignalingPayload::Answer { sdp } => {
                            crate::diag_log::log_line(
                                "CLIENT",
                                &format!("answer_rx {}", crate::diag_log::summarize_sdp(&sdp)),
                            );
                            if let Ok(desc) = RTCSessionDescription::answer(sdp) {
                                if let Err(e) = pc.set_remote_description(desc).await {
                                    crate::diag_log::log_line(
                                        "CLIENT",
                                        &format!("answer_set_remote_err={e}"),
                                    );
                                    h.close(Some(format!("SDP answer error: {e}")));
                                    break;
                                }
                                let queued: Vec<_> = pending_ice.lock().await.drain(..).collect();
                                for c in queued {
                                    if !c.candidate.trim().is_empty() {
                                        let _ = pc.add_ice_candidate(c).await;
                                    }
                                }
                            }
                        }
                        SignalingPayload::Ice {
                            candidate,
                            sdp_mid,
                            sdp_mline_index,
                        } => {
                            if candidate.trim().is_empty() {
                                continue;
                            }
                            ice_counters.lock().await.record_rx(&candidate);
                            let cand = RTCIceCandidateInit {
                                candidate,
                                sdp_mid,
                                sdp_mline_index,
                                username_fragment: None,
                            };
                            if pc.remote_description().await.is_some() {
                                let _ = pc.add_ice_candidate(cand).await;
                            } else {
                                pending_ice.lock().await.push(cand);
                            }
                        }
                        SignalingPayload::Bye { reason } => {
                            h.close(reason);
                            break;
                        }
                        SignalingPayload::Offer { .. } => {}
                    }
                }
            }
        }
    });

    Ok(handle)
}

#[allow(clippy::too_many_arguments)]
async fn setup_client_pc(
    h: &PeerSessionHandle,
    cfg: &SessionConfig,
    sig: &NostrSignalingClient,
    remote_peer_id: &Arc<Mutex<Option<String>>>,
    ice_buf: &Arc<Mutex<IceCandidateBuffer>>,
    ice_counters: &Arc<Mutex<Arc<IceCandidateCounters>>>,
    client_authenticated: &Arc<AtomicBool>,
    password: &str,
    initial_preset: StreamResolutionPreset,
    latest_frame: &SharedLatestFrame,
    active_transfers: &Arc<Mutex<HashMap<String, FileReassembler>>>,
    rx_frames_counter: &Arc<AtomicU32>,
    rx_bytes_counter: &Arc<AtomicU64>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
    egui_ctx: &eframe::egui::Context,
) -> Result<Arc<RTCPeerConnection>, String> {
    if let Some(pc) = h.pc.lock().await.clone() {
        return Ok(pc);
    }
    let api = build_webrtc_api()?;
    let (rtc_cfg, turn_srvs, turn_urls, custom_turn) = resolve_rtc_config(&cfg.turn_config).await;
    crate::diag_log::log_line(
        "CLIENT",
        &format!(
            "ice_cfg stun_urls={} turn_servers={} turn_urls={} custom_turn={}",
            DEFAULT_STUN_SERVERS.len(),
            turn_srvs,
            turn_urls,
            custom_turn
        ),
    );
    let pc = Arc::new(
        api.new_peer_connection(rtc_cfg)
            .await
            .map_err(|e| format!("client new_peer_connection failed: {e}"))?,
    );
    *h.pc.lock().await = Some(pc.clone());

    let pc_counters = Arc::new(IceCandidateCounters::default());
    *ice_counters.lock().await = pc_counters.clone();
    attach_ice_diagnostics("CLIENT", &pc, pc_counters.clone());

    let _ = pc
        .add_transceiver_from_kind(
            RTPCodecType::Video,
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Recvonly,
                send_encodings: vec![],
            }),
        )
        .await;
    let _ = pc
        .add_transceiver_from_kind(
            RTPCodecType::Audio,
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Recvonly,
                send_encodings: vec![],
            }),
        )
        .await;

    let sig_ice = sig.clone();
    let peer_ice = remote_peer_id.clone();
    let ice_buf_c = ice_buf.clone();
    let ice_cnt_tx = pc_counters.clone();
    pc.on_ice_candidate(Box::new(move |cand| {
        let sig_c = sig_ice.clone();
        let peer_c = peer_ice.clone();
        let buf_c = ice_buf_c.clone();
        let cnt_c = ice_cnt_tx.clone();
        Box::pin(async move {
            if let Some(c) = cand {
                if let Ok(init) = c.to_json() {
                    if init.candidate.trim().is_empty() {
                        return;
                    }
                    cnt_c.record_tx(&init.candidate);
                    let payload = SignalingPayload::Ice {
                        candidate: init.candidate,
                        sdp_mid: init.sdp_mid,
                        sdp_mline_index: init.sdp_mline_index,
                    };
                    if let Some(ready_payload) = buf_c.lock().await.push_or_ready(payload) {
                        if let Some(pid) = peer_c.lock().await.clone() {
                            sig_c.send_encrypted(&pid, &ready_payload).await;
                        }
                    }
                }
            }
        })
    }));

    let h_st = h.clone();
    let pc_st = Arc::downgrade(&pc);
    let lang_st = cfg.lang.clone();
    let ui_st = ui_tx.clone();
    let ctx_st = egui_ctx.clone();
    let cnt_st = pc_counters.clone();
    pc.on_peer_connection_state_change(Box::new(move |st| {
        let h_c = h_st.clone();
        let pc_w = pc_st.clone();
        let lang_c = lang_st.clone();
        let ui_c = ui_st.clone();
        let ctx_c = ctx_st.clone();
        let cnt_c = cnt_st.clone();
        Box::pin(async move {
            crate::diag_log::log_line("CLIENT", &format!("pc_state={st:?}"));
            match st {
                RTCPeerConnectionState::Connected => {
                    if let Some(pc_ref) = pc_w.upgrade() {
                        let is_cur = h_c
                            .pc
                            .lock()
                            .await
                            .as_ref()
                            .is_some_and(|cur| Arc::ptr_eq(cur, &pc_ref));
                        if !is_cur {
                            return;
                        }
                    }
                    crate::diag_log::log_line("CLIENT", &cnt_c.summary());
                    let _ = ui_c.send(UiEvent::ClientState(tr(&lang_c, "stateConnected")));
                    ctx_c.request_repaint();
                }
                RTCPeerConnectionState::Failed => {
                    if let Some(pc_ref) = pc_w.upgrade() {
                        let is_cur = h_c
                            .pc
                            .lock()
                            .await
                            .as_ref()
                            .is_some_and(|cur| Arc::ptr_eq(cur, &pc_ref));
                        if !is_cur {
                            return;
                        }
                    }
                    crate::diag_log::log_line("CLIENT", &cnt_c.summary());
                    h_c.close(Some(tr(&lang_c, "stateConnectionLost")));
                    ctx_c.request_repaint();
                }
                RTCPeerConnectionState::Disconnected => {
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(8)).await;
                        if h_c.closed.load(Ordering::SeqCst) {
                            return;
                        }
                        if let Some(pc_ref) = pc_w.upgrade() {
                            let is_cur = h_c
                                .pc
                                .lock()
                                .await
                                .as_ref()
                                .is_some_and(|cur| Arc::ptr_eq(cur, &pc_ref));
                            if !is_cur {
                                return;
                            }
                            let cur = pc_ref.connection_state();
                            if cur == RTCPeerConnectionState::Disconnected
                                || cur == RTCPeerConnectionState::Failed
                            {
                                h_c.close(Some(tr(&lang_c, "stateConnectionLost")));
                                ctx_c.request_repaint();
                            }
                        }
                    });
                }
                _ => {}
            }
        })
    }));

    // Handle incoming H.264 video & Opus audio RTP tracks
    let lf_track = latest_frame.clone();
    let f_cnt_track = rx_frames_counter.clone();
    let b_cnt_track = rx_bytes_counter.clone();
    let ctx_track = egui_ctx.clone();
    let pc_pli = Arc::downgrade(&pc);
    let closed_track = h.closed.clone();
    let muted_track = h.muted_audio.clone();
    pc.on_track(Box::new(move |track, _receiver, _transceiver| {
        let lf = lf_track.clone();
        let f_cnt = f_cnt_track.clone();
        let b_cnt = b_cnt_track.clone();
        let ctx = ctx_track.clone();
        let pc_w = pc_pli.clone();
        let closed_c = closed_track.clone();
        let muted_c = muted_track.clone();
        tokio::spawn(async move {
            let codec_params = track.codec();
            crate::diag_log::log_line(
                "CLIENT",
                &format!(
                    "on_track kind={:?} codec={} pt={} ssrc={} id={}",
                    track.kind(),
                    codec_params.capability.mime_type,
                    track.payload_type(),
                    track.ssrc(),
                    track.id()
                ),
            );
            if track.kind() == RTPCodecType::Audio {
                let (opus_tx, opus_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(8);
                spawn_client_audio_player(opus_rx, muted_c);
                let mut first_audio = false;
                while !closed_c.load(Ordering::SeqCst) {
                    match track.read_rtp().await {
                        Ok((rtp_pkt, _)) => {
                            if !rtp_pkt.payload.is_empty() {
                                if !first_audio {
                                    first_audio = true;
                                    crate::diag_log::log_line(
                                        "CLIENT",
                                        &format!("audio_rx_first len={}", rtp_pkt.payload.len()),
                                    );
                                }
                                b_cnt.fetch_add(rtp_pkt.payload.len() as u64, Ordering::Relaxed);
                                let _ = opus_tx.try_send(rtp_pkt.payload.to_vec());
                            }
                        }
                        Err(e) => {
                            crate::diag_log::log_line("CLIENT", &format!("audio_read_rtp_err={e}"));
                            break;
                        }
                    }
                }
                return;
            }
            if track.kind() != RTPCodecType::Video {
                return;
            }
            let ssrc = track.ssrc();

            // Request initial IDR + announce high receiver bandwidth headroom (16 Mbps REMB)
            let pc_w2 = pc_w.clone();
            let closed_pli = closed_c.clone();
            tokio::spawn(async move {
                for delay_ms in [50u64, 250, 700] {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    if closed_pli.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Some(pc_ref) = pc_w2.upgrade() {
                        let _ = pc_ref
                            .write_rtcp(&[
                                Box::new(PictureLossIndication {
                                    sender_ssrc: 0,
                                    media_ssrc: ssrc,
                                }),
                                Box::new(ReceiverEstimatedMaximumBitrate {
                                    sender_ssrc: 0,
                                    bitrate: 16_000_000.0,
                                    ssrcs: vec![ssrc],
                                }),
                            ])
                            .await;
                    }
                }
                while !closed_pli.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    if closed_pli.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Some(pc_ref) = pc_w2.upgrade() {
                        let _ = pc_ref
                            .write_rtcp(&[Box::new(ReceiverEstimatedMaximumBitrate {
                                sender_ssrc: 0,
                                bitrate: 16_000_000.0,
                                ssrcs: vec![ssrc],
                            })])
                            .await;
                    } else {
                        break;
                    }
                }
            });

            // Dedicated OS thread for zero-backlog H.264 decoding with batch catch-up & recycled buffers
            let (au_tx, mut au_rx) = tokio::sync::mpsc::channel::<(Vec<u8>, i64)>(12);
            let decoder_need_kf = Arc::new(AtomicBool::new(false));
            let lf_dec = lf.clone();
            let f_cnt_dec = f_cnt.clone();
            let ctx_dec = ctx.clone();
            let kf_dec = decoder_need_kf.clone();
            std::thread::spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    let mut decoder = match H264Decoder::new() {
                        Ok(d) => {
                            crate::diag_log::log_line("CLIENT", "decoder_init_ok");
                            d
                        }
                        Err(e) => {
                            crate::diag_log::log_line("CLIENT", &format!("decoder_init_err={e}"));
                            return;
                        }
                    };
                    let mut dec_ok_count = 0u64;
                    let mut dec_err_count = 0u64;
                    let mut dec_none_count = 0u64;
                    let mut batch: Vec<(Vec<u8>, i64)> = Vec::with_capacity(12);
                    while let Some(first) = au_rx.blocking_recv() {
                        batch.clear();
                        batch.push(first);
                        while batch.len() < 12 {
                            match au_rx.try_recv() {
                                Ok(item) => batch.push(item),
                                Err(_) => break,
                            }
                        }
                        let last_idx = batch.len() - 1;
                        let mut recycle_buf =
                            lf_dec.lock().ok().and_then(|mut g| g.recycle.take());
                        for (idx, (annex_b, ts_100ns)) in batch.drain(..).enumerate() {
                            let is_last = idx == last_idx;
                            match decoder.decode_annex_b_into(
                                &annex_b,
                                ts_100ns,
                                is_last,
                                &mut recycle_buf,
                            ) {
                                Ok(Some(frame)) => {
                                    dec_ok_count += 1;
                                    if dec_ok_count <= 5 {
                                        crate::diag_log::log_line(
                                            "CLIENT",
                                            &format!(
                                                "decode_ok #{dec_ok_count} {}x{}",
                                                frame.width, frame.height
                                            ),
                                        );
                                    }
                                    if let Ok(mut guard) = lf_dec.lock() {
                                        if let Some(prev) = guard.latest.replace(frame) {
                                            guard.recycle = Some(prev.rgba);
                                        }
                                    }
                                    f_cnt_dec.fetch_add(1, Ordering::Relaxed);
                                    ctx_dec.request_repaint();
                                }
                                Ok(None) => {
                                    if is_last {
                                        dec_none_count += 1;
                                        if dec_none_count <= 10 {
                                            crate::diag_log::log_line(
                                                "CLIENT",
                                                &format!(
                                                    "decode_none_on_last {}",
                                                    crate::diag_log::summarize_h264_nals(&annex_b)
                                                ),
                                            );
                                        }
                                    } else {
                                        f_cnt_dec.fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                                Err(e) => {
                                    dec_err_count += 1;
                                    if dec_err_count <= 10 || dec_err_count % 20 == 0 {
                                        crate::diag_log::log_line(
                                            "CLIENT",
                                            &format!(
                                                "decode_err #{dec_err_count}={e} {}",
                                                crate::diag_log::summarize_h264_nals(&annex_b)
                                            ),
                                        );
                                    }
                                    decoder.flush();
                                    kf_dec.store(true, Ordering::SeqCst);
                                    break;
                                }
                            }
                        }
                        if let Some(unused) = recycle_buf {
                            if let Ok(mut guard) = lf_dec.lock() {
                                if guard.recycle.is_none() {
                                    guard.recycle = Some(unused);
                                }
                            }
                        }
                    }
                }));
            });

            let mut reassembler = H264RtpReassembler::new();
            let mut reorder_tick = tokio::time::interval(Duration::from_millis(5));
            let start = Instant::now();
            let mut last_pli_sent = Instant::now() - Duration::from_secs(5);
            let mut rtp_rx_pkts = 0u64;
            let mut rtp_rx_bytes = 0u64;
            let mut aus_emitted = 0u64;
            let mut plis_sent = 0u64;
            let mut au_full_drops = 0u64;
            let mut last_stats_log = Instant::now();

            while !closed_c.load(Ordering::SeqCst) {
                let out = tokio::select! {
                    rtp_res = track.read_rtp() => {
                        match rtp_res {
                            Ok((rtp_pkt, _)) => {
                                rtp_rx_pkts += 1;
                                rtp_rx_bytes += rtp_pkt.payload.len() as u64;
                                if rtp_rx_pkts <= 5 {
                                    let nal_hdr = rtp_pkt.payload.first().copied().unwrap_or(0);
                                    crate::diag_log::log_line(
                                        "CLIENT",
                                        &format!(
                                            "rtp_rx #{rtp_rx_pkts} seq={} ts={} m={} len={} nal=0x{nal_hdr:02x}",
                                            rtp_pkt.header.sequence_number,
                                            rtp_pkt.header.timestamp,
                                            rtp_pkt.header.marker,
                                            rtp_pkt.payload.len()
                                        ),
                                    );
                                }
                                b_cnt.fetch_add(rtp_pkt.payload.len() as u64, Ordering::Relaxed);
                                reassembler.push_packet(
                                    RtpVideoPacket {
                                        seq: rtp_pkt.header.sequence_number,
                                        timestamp: rtp_pkt.header.timestamp,
                                        marker: rtp_pkt.header.marker,
                                        payload: rtp_pkt.payload,
                                    },
                                    Instant::now(),
                                )
                            }
                            Err(e) => {
                                crate::diag_log::log_line("CLIENT", &format!("video_read_rtp_err={e}"));
                                break;
                            }
                        }
                    }
                    _ = reorder_tick.tick() => {
                        reassembler.poll_timeouts(Instant::now())
                    }
                };

                let mut need_pli = out.request_pli;
                if decoder_need_kf.swap(false, Ordering::SeqCst) {
                    reassembler.mark_decoder_error();
                    need_pli = true;
                }

                for frame_data in out.frames {
                    aus_emitted += 1;
                    let ts_100ns = (start.elapsed().as_nanos() / 100) as i64;
                    if au_tx.try_send((frame_data, ts_100ns)).is_err() {
                        au_full_drops += 1;
                        if au_full_drops <= 5 || au_full_drops % 20 == 0 {
                            crate::diag_log::log_line(
                                "CLIENT",
                                &format!("au_queue_full count={au_full_drops}"),
                            );
                        }
                        // Never skip individual P-frames mid-GOP: gate until clean IDR keyframe
                        reassembler.mark_decoder_error();
                        need_pli = true;
                        break;
                    }
                }

                let should_send_pli = (need_pli
                    && last_pli_sent.elapsed() >= Duration::from_millis(150))
                    || (reassembler.is_awaiting_keyframe()
                        && last_pli_sent.elapsed() >= Duration::from_millis(450));
                if should_send_pli {
                    last_pli_sent = Instant::now();
                    plis_sent += 1;
                    if let Some(pc_ref) = pc_w.upgrade() {
                        let _ = pc_ref
                            .write_rtcp(&[Box::new(PictureLossIndication {
                                sender_ssrc: 0,
                                media_ssrc: ssrc,
                            })])
                            .await;
                    }
                }

                if last_stats_log.elapsed() >= Duration::from_secs(5) {
                    last_stats_log = Instant::now();
                    crate::diag_log::log_line(
                        "CLIENT",
                        &format!(
                            "video_rx_stats pkts={rtp_rx_pkts} bytes={rtp_rx_bytes} aus={aus_emitted} awaiting_kf={} plis={plis_sent}",
                            reassembler.is_awaiting_keyframe()
                        ),
                    );
                }
            }
            crate::diag_log::log_line(
                "CLIENT",
                &format!(
                    "video_track_exit pkts={rtp_rx_pkts} bytes={rtp_rx_bytes} aus={aus_emitted} plis={plis_sent}"
                ),
            );
        });
        Box::pin(async {})
    }));

    let dc_init = Some(RTCDataChannelInit {
        ordered: Some(true),
        ..Default::default()
    });
    let ctrl_dc = pc
        .create_data_channel("control", dc_init.clone())
        .await
        .map_err(|e| format!("create control dc failed: {e}"))?;
    let file_dc = pc
        .create_data_channel("file", dc_init)
        .await
        .map_err(|e| format!("create file dc failed: {e}"))?;

    *h.control_dc.lock().await = Some(ctrl_dc.clone());
    *h.file_dc.lock().await = Some(file_dc.clone());

    // Send auth_hello (and retry briefly until AuthChallenge arrives) when control DC opens
    let got_auth_challenge = Arc::new(AtomicBool::new(false));
    {
        let h_open = h.clone();
        let cfg_open = cfg.clone();
        let got_chal_open = got_auth_challenge.clone();
        let auth_mode = if password.trim().is_empty() {
            "prompt".to_string()
        } else {
            "password".to_string()
        };
        ctrl_dc.on_open(Box::new(move || {
            let h_c = h_open.clone();
            let cfg_c = cfg_open.clone();
            let got_chal = got_chal_open.clone();
            let mode_c = auth_mode.clone();
            Box::pin(async move {
                crate::diag_log::log_line("CLIENT", "control_dc_open");
                h_c.dc_open_notify.notify_waiters();
                let hello = ControlPacket::AuthHello {
                    device_id: cfg_c.my_device_id.clone(),
                    device_name: cfg_c.my_device_name.clone(),
                    pub_key_spki_b64: cfg_c.identity.pub_key_spki_b64.clone(),
                    auth_mode: mode_c,
                };
                h_c.send_control(hello.clone());
                tokio::spawn(async move {
                    for _ in 0..8 {
                        tokio::time::sleep(Duration::from_millis(1000)).await;
                        if got_chal.load(Ordering::SeqCst) || h_c.closed.load(Ordering::SeqCst) {
                            break;
                        }
                        h_c.send_control(hello.clone());
                    }
                });
            })
        }));
    }

    // Handle incoming client control packets
    {
        let h_msg = h.clone();
        let pc_msg = pc.clone();
        let cfg_msg = cfg.clone();
        let pass_msg = password.to_string();
        let at_msg = active_transfers.clone();
        let ui_msg = ui_tx.clone();
        let ctx_msg = egui_ctx.clone();
        let got_chal_msg = got_auth_challenge.clone();
        let authed_msg = client_authenticated.clone();
        ctrl_dc.on_message(Box::new(move |msg: DataChannelMessage| {
            let h_c = h_msg.clone();
            let pc_c = pc_msg.clone();
            let cfg_c = cfg_msg.clone();
            let pass_c = pass_msg.clone();
            let at_c = at_msg.clone();
            let ui_c = ui_msg.clone();
            let ctx_c = ctx_msg.clone();
            let got_chal = got_chal_msg.clone();
            let authed_c = authed_msg.clone();
            Box::pin(async move {
                if !msg.is_string {
                    return;
                }
                let Ok(txt) = std::str::from_utf8(&msg.data) else {
                    return;
                };
                let Ok(pkt) = serde_json::from_str::<ControlPacket>(txt) else {
                    return;
                };
                match pkt {
                    ControlPacket::AuthChallenge {
                        nonce_b64,
                        salt_b64,
                        iterations,
                        ..
                    } => {
                        got_chal.store(true, Ordering::SeqCst);
                        let Ok(nonce_bytes) = b64_decode(&nonce_b64) else {
                            return;
                        };
                        let Ok(sig_b64) =
                            sign_with_identity(&cfg_c.identity.priv_key_pkcs8_b64, &nonce_bytes)
                        else {
                            return;
                        };
                        let hmac_b64 = if !pass_c.is_empty() {
                            if let (Some(salt_s), Some(iters)) = (salt_b64, iterations) {
                                if let Ok(salt) = b64_decode(&salt_s) {
                                    let pass_owned = pass_c.clone();
                                    let nonce_owned = nonce_bytes.clone();
                                    tokio::task::spawn_blocking(move || {
                                        let verifier =
                                            derive_password_verifier(&pass_owned, &salt, iters);
                                        compute_challenge_hmac(&verifier, &nonce_owned).ok()
                                    })
                                    .await
                                    .ok()
                                    .flatten()
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        h_c.send_control(ControlPacket::AuthResponse {
                            hmac_b64,
                            signature_b64: sig_b64,
                        });
                    }
                    ControlPacket::AuthResult {
                        ok,
                        reason,
                        screens,
                        platform,
                        device_name,
                    } => {
                        crate::diag_log::log_line(
                            "CLIENT",
                            &format!(
                                "auth_result ok={ok} platform={platform:?} screens={}",
                                screens.as_ref().map(|s| s.len()).unwrap_or(0)
                            ),
                        );
                        if ok {
                            authed_c.store(true, Ordering::SeqCst);
                            if initial_preset != StreamResolutionPreset::Auto {
                                h_c.send_stream_config(initial_preset, 60);
                            }
                            let _ = ui_c.send(UiEvent::ClientAuthenticated {
                                platform,
                                device_name,
                                screens: screens.unwrap_or_default(),
                            });
                            ctx_c.request_repaint();
                            if let Some(sig) = h_c.signaling.lock().await.take() {
                                sig.close().await;
                            }
                        } else {
                            let msg = reason.unwrap_or_else(|| "Access denied".to_string());
                            let _ = ui_c.send(UiEvent::ClientAuthFailed(msg.clone()));
                            ctx_c.request_repaint();
                            h_c.close(Some(msg));
                        }
                    }
                    ControlPacket::RenegotiateOffer { sdp } => {
                        crate::diag_log::log_line(
                            "CLIENT",
                            &format!("reneg_offer_rx {}", crate::diag_log::summarize_sdp(&sdp)),
                        );
                        match RTCSessionDescription::offer(sdp) {
                            Ok(desc) => {
                                if let Err(e) = pc_c.set_remote_description(desc).await {
                                    crate::diag_log::log_line(
                                        "CLIENT",
                                        &format!("reneg_set_remote_err={e}"),
                                    );
                                    let _ = ui_c.send(UiEvent::ClientState(format!(
                                        "Renegotiate remote error: {e}"
                                    )));
                                    return;
                                }
                                match pc_c.create_answer(None).await {
                                    Ok(ans) => {
                                        let ans_sdp = ans.sdp.clone();
                                        if let Err(e) = pc_c.set_local_description(ans).await {
                                            crate::diag_log::log_line(
                                                "CLIENT",
                                                &format!("reneg_set_local_err={e}"),
                                            );
                                            let _ = ui_c.send(UiEvent::ClientState(format!(
                                                "Renegotiate local error: {e}"
                                            )));
                                            return;
                                        }
                                        crate::diag_log::log_line(
                                            "CLIENT",
                                            &format!(
                                                "reneg_answer_tx {}",
                                                crate::diag_log::summarize_sdp(&ans_sdp)
                                            ),
                                        );
                                        h_c.send_control(ControlPacket::RenegotiateAnswer {
                                            sdp: ans_sdp,
                                        });
                                    }
                                    Err(e) => {
                                        crate::diag_log::log_line(
                                            "CLIENT",
                                            &format!("reneg_create_answer_err={e}"),
                                        );
                                        let _ = ui_c.send(UiEvent::ClientState(format!(
                                            "Renegotiate answer error: {e}"
                                        )));
                                    }
                                }
                            }
                            Err(e) => {
                                crate::diag_log::log_line(
                                    "CLIENT",
                                    &format!("reneg_offer_parse_err={e}"),
                                );
                                let _ = ui_c.send(UiEvent::ClientState(format!(
                                    "Renegotiate offer parse error: {e}"
                                )));
                            }
                        }
                    }
                    ControlPacket::ClipboardSync { text } => {
                        write_clipboard_text(&text);
                        let _ = ui_c.send(UiEvent::ClipboardReceived(text));
                        ctx_c.request_repaint();
                    }
                    ControlPacket::FileOffer {
                        transfer_id,
                        name,
                        size,
                        sha256,
                    } => {
                        at_c.lock().await.insert(
                            transfer_id.clone(),
                            FileReassembler::new(transfer_id.clone(), name, size, sha256),
                        );
                        h_c.send_control(ControlPacket::FileAccept {
                            transfer_id,
                            accepted: true,
                            reason: None,
                        });
                    }
                    ControlPacket::FileAccept {
                        transfer_id,
                        accepted,
                        ..
                    } => {
                        if accepted {
                            pump_outgoing_file(h_c.clone(), transfer_id, ctx_c.clone());
                        } else {
                            h_c.outgoing_files.lock().await.remove(&transfer_id);
                        }
                    }
                    ControlPacket::SessionBye { reason } => {
                        h_c.close(reason);
                    }
                    _ => {}
                }
            })
        }));
    }

    attach_file_dc_receiver(
        &file_dc,
        active_transfers.clone(),
        ui_tx.clone(),
        egui_ctx.clone(),
    );

    Ok(pc)
}

fn attach_file_dc_receiver(
    dc: &Arc<RTCDataChannel>,
    active_transfers: Arc<Mutex<HashMap<String, FileReassembler>>>,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
    egui_ctx: eframe::egui::Context,
) {
    dc.on_message(Box::new(move |msg: DataChannelMessage| {
        let at = active_transfers.clone();
        let ui = ui_tx.clone();
        let ctx = egui_ctx.clone();
        Box::pin(async move {
            if msg.is_string {
                return;
            }
            let Ok((hdr, payload)) = decode_file_frame(&msg.data) else {
                return;
            };
            let tid = hdr.transfer_id.clone();
            let mut map = at.lock().await;
            let Some(reasm) = map.get_mut(&tid) else {
                return;
            };
            let name = reasm.file_name.clone();
            let Ok((done, progress)) = reasm.add_frame(&hdr, payload) else {
                return;
            };
            let _ = ui.send(UiEvent::FileProgress {
                name: name.clone(),
                sending: false,
                progress,
                saved_path: None,
            });
            ctx.request_repaint();
            if done {
                if let Some(finished) = map.remove(&tid) {
                    if let Ok(full_bytes) = finished.finalize() {
                        if let Ok(saved_path) = save_received_file(&name, &full_bytes) {
                            let _ = ui.send(UiEvent::FileProgress {
                                name,
                                sending: false,
                                progress: 1.0,
                                saved_path: Some(saved_path),
                            });
                            ctx.request_repaint();
                        }
                    }
                }
            }
        })
    }));
}

fn pump_outgoing_file(
    h: PeerSessionHandle,
    transfer_id: String,
    egui_ctx: eframe::egui::Context,
) {
    tokio::spawn(async move {
        let Some((name, bytes)) = h.outgoing_files.lock().await.remove(&transfer_id) else {
            return;
        };
        let Some(dc) = h.file_dc.lock().await.clone() else {
            return;
        };
        let Ok(frames) = chunk_bytes_for_transfer(&transfer_id, &bytes, default_chunk_size())
        else {
            return;
        };
        for (frame, offset, total) in frames {
            if h.closed.load(Ordering::SeqCst) {
                break;
            }
            while dc.buffered_amount().await > 1024 * 1024 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            if dc.send(&Bytes::from(frame)).await.is_err() {
                break;
            }
            let progress = if total > 0 {
                (offset as f32 / total as f32).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let _ = h.ui_tx.send(UiEvent::FileProgress {
                name: name.clone(),
                sending: true,
                progress,
                saved_path: None,
            });
            egui_ctx.request_repaint();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{create_password_record, generate_identity_keypair};
    use crate::protocol::DEFAULT_RELAYS;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn end_to_end_webrtc_p2p_auth_and_renegotiation() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();

        let host_id = format!("{}", 100_000_000 + (rand::random::<u32>() % 899_999_999));
        let client_id = format!("{}", 100_000_000 + (rand::random::<u32>() % 899_999_999));
        let relays: Vec<String> = DEFAULT_RELAYS.iter().map(|s| (*s).to_string()).collect();

        let host_cfg = SessionConfig {
            my_device_id: host_id.clone(),
            my_device_name: "TestHost".to_string(),
            lang: "ru".to_string(),
            identity: generate_identity_keypair().unwrap(),
            relays: relays.clone(),
            turn_config: None,
            password_record: Some(create_password_record("directdesk-test-pass")),
            trusted_pub_keys: HashSet::new(),
        };
        let client_cfg = SessionConfig {
            my_device_id: client_id,
            my_device_name: "TestClient".to_string(),
            lang: "ru".to_string(),
            identity: generate_identity_keypair().unwrap(),
            relays,
            turn_config: None,
            password_record: None,
            trusted_pub_keys: HashSet::new(),
        };

        let (host_tx, mut host_rx) = mpsc::unbounded_channel();
        let (client_tx, mut client_rx) = mpsc::unbounded_channel();
        let latest_frame: SharedLatestFrame = Arc::new(StdMutex::new(LatestFrameSlot::default()));
        let ctx = eframe::egui::Context::default();

        let has_interactive_display =
            ScreenCapturer::new(get_selected_monitor()).capture_bgra(16).is_ok();
        let host_h = start_host_session(host_cfg, host_tx, ctx.clone()).unwrap();
        let client_h = start_client_session(
            client_cfg,
            host_id,
            "directdesk-test-pass".to_string(),
            StreamResolutionPreset::P720,
            true,
            latest_frame.clone(),
            client_tx,
            ctx,
        )
        .unwrap();

        let mut host_authed = false;
        let mut client_authed = false;
        let mut error_note: Option<String> = None;

        let res = tokio::time::timeout(Duration::from_secs(30), async {
            while !(host_authed && client_authed) {
                tokio::select! {
                    Some(ev) = host_rx.recv() => {
                        match ev {
                            UiEvent::HostState(s) => {
                                eprintln!("[TEST HostState] {s}");
                                if s.contains("error") || s.contains("Error") {
                                    error_note = Some(format!("host error: {s}"));
                                    break;
                                }
                            }
                            UiEvent::HostAuthPrompt(p) => {
                                eprintln!("[TEST HostAuthPrompt] unexpected prompt from {}", p.device_name);
                            }
                            UiEvent::HostAuthenticated { peer_name } => {
                                eprintln!("[TEST HostAuthenticated] {peer_name}");
                                assert_eq!(peer_name, "TestClient");
                                host_authed = true;
                            }
                            UiEvent::HostClosed => {
                                eprintln!("[TEST HostClosed]");
                                error_note = Some("host closed unexpectedly".to_string());
                                break;
                            }
                            _ => {}
                        }
                    }
                    Some(ev) = client_rx.recv() => {
                        match ev {
                            UiEvent::ClientState(s) => {
                                eprintln!("[TEST ClientState] {s}");
                                if s.contains("error") || s.contains("Error") {
                                    error_note = Some(format!("client error: {s}"));
                                    break;
                                }
                            }
                            UiEvent::ClientAuthenticated { device_name, .. } => {
                                eprintln!("[TEST ClientAuthenticated] {device_name:?}");
                                assert_eq!(device_name.as_deref(), Some("TestHost"));
                                client_authed = true;
                            }
                            UiEvent::ClientAuthFailed(r) => {
                                eprintln!("[TEST ClientAuthFailed] {r}");
                                error_note = Some(format!("auth failed: {r}"));
                                break;
                            }
                            UiEvent::ClientClosed(r) => {
                                eprintln!("[TEST ClientClosed] {r:?}");
                                error_note = Some(format!("client closed unexpectedly: {r:?}"));
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
        })
        .await;

        assert!(error_note.is_none(), "{error_note:?}");
        assert!(res.is_ok(), "End-to-end WebRTC P2P + Auth timed out");
        assert!(host_authed && client_authed);

        // Allow media renegotiation & video/audio RTP track setup to complete without error
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut decoded_video_seen = false;
        while tokio::time::Instant::now() < deadline {
            while let Ok(ev) = client_rx.try_recv() {
                if let UiEvent::ClientState(s) = ev {
                    assert!(
                        !s.contains("error") && !s.contains("Error"),
                        "Client renegotiation failed: {s}"
                    );
                } else if let UiEvent::ClientClosed(r) = ev {
                    panic!("Client closed during media renegotiation: {r:?}");
                }
            }
            while let Ok(ev) = host_rx.try_recv() {
                if let UiEvent::HostState(s) = ev {
                    assert!(
                        !s.contains("error") && !s.contains("Error"),
                        "Host media renegotiation failed: {s}"
                    );
                } else if let UiEvent::HostClosed = ev {
                    panic!("Host closed during media renegotiation");
                }
            }
            if let Ok(slot) = latest_frame.lock() {
                if let Some(ref frame) = slot.latest {
                    if frame.width > 0 && frame.height > 0 && !frame.rgba.is_empty() {
                        decoded_video_seen = true;
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if has_interactive_display {
            assert!(
                decoded_video_seen,
                "Client must receive and decode at least one live H.264 video frame"
            );
        }

        host_h.close(Some("test done".to_string()));
        client_h.close(Some("test done".to_string()));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[test]
    fn test_h264_rtp_payloader_reassembler_decoder_landscape_and_portrait() {
        use crate::media_types::CapturedBgra;

        let mut packetizer = new_packetizer(
            1000,
            0,
            0,
            Box::new(H264Payloader::default()),
            Box::new(new_random_sequencer()),
            90_000,
        );
        let mut reassembler = H264RtpReassembler::new();
        let mut dec = H264Decoder::new().expect("create H264Decoder");
        let now = Instant::now();

        let make_gradient = |w: u32, h: u32, blue: u8| -> CapturedBgra {
            let mut data = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in 0..w {
                    let idx = ((y * w + x) * 4) as usize;
                    data[idx] = blue; // B
                    data[idx + 1] = ((x * 255) / w) as u8; // G
                    data[idx + 2] = ((y * 255) / h) as u8; // R
                    data[idx + 3] = 255;
                }
            }
            CapturedBgra {
                width: w,
                height: h,
                stride: (w * 4) as usize,
                data,
                is_duplicate: false,
            }
        };

        let mut feed_and_decode = |annex_b: &[u8], ts_100ns: i64| -> Option<crate::media_types::DecodedRgbaFrame> {
            // Prepend AUD (type 9) + SEI (type 6) to simulate Windows Media Foundation output
            let mut with_meta = Vec::with_capacity(annex_b.len() + 24);
            with_meta.extend_from_slice(&[0, 0, 0, 1, 0x09, 0x10]);
            with_meta.extend_from_slice(&[0, 0, 0, 1, 0x06, 0x05, 0x02, 0xAA, 0xBB, 0x80]);
            with_meta.extend_from_slice(annex_b);

            let pkts = packetizer
                .packetize(&Bytes::from(with_meta), 1500)
                .expect("RTP packetize H.264 AU");
            assert!(!pkts.is_empty());

            let mut decoded = None;
            for p in pkts {
                let out = reassembler.push_packet(
                    RtpVideoPacket {
                        seq: p.header.sequence_number,
                        timestamp: p.header.timestamp,
                        marker: p.header.marker,
                        payload: p.payload,
                    },
                    now,
                );
                for au in out.frames {
                    if let Some(frame) = dec.decode_annex_b(&au, ts_100ns).expect("decode AU") {
                        decoded = Some(frame);
                    }
                }
            }
            decoded
        };

        // 1. Landscape 1280x720
        let (lw, lh) = (1280u32, 720u32);
        let mut enc_l = H264Encoder::new(lw, lh, 60, 4_500_000).expect("landscape H264Encoder");
        let bgra_l = make_gradient(lw, lh, 220);
        let mut frame_l = None;
        for i in 0..4i64 {
            let bs = enc_l
                .encode_bgra(&bgra_l, i * 166_667, i == 0)
                .expect("encode landscape");
            if !bs.is_empty() {
                if let Some(f) = feed_and_decode(&bs, i * 166_667) {
                    frame_l = Some(f);
                    break;
                }
            }
        }
        let fl = frame_l.expect("must decode 1280x720 landscape frame over RTP pipeline");
        assert_eq!((fl.width, fl.height), (lw, lh));
        let center_l = (((lh / 2) * lw + (lw / 2)) * 4) as usize;
        assert!(fl.rgba[center_l + 2] > 150, "landscape blue channel preserved");

        // 2. Live monitor switch to portrait 720x1280 on the SAME RTP reassembler & decoder
        let (pw, ph) = (720u32, 1280u32);
        let mut enc_p = H264Encoder::new(pw, ph, 60, 4_500_000).expect("portrait H264Encoder");
        let bgra_p = make_gradient(pw, ph, 210);
        let mut frame_p = None;
        for i in 0..4i64 {
            let bs = enc_p
                .encode_bgra(&bgra_p, (i + 10) * 166_667, i == 0)
                .expect("encode portrait");
            if !bs.is_empty() {
                if let Some(f) = feed_and_decode(&bs, (i + 10) * 166_667) {
                    frame_p = Some(f);
                    break;
                }
            }
        }
        let fp = frame_p.expect("must decode 720x1280 portrait frame over RTP pipeline");
        assert_eq!((fp.width, fp.height), (pw, ph));
        let center_p = (((ph / 2) * pw + (pw / 2)) * 4) as usize;
        assert!(fp.rgba[center_p + 2] > 140, "portrait blue channel preserved");
    }

    #[tokio::test]
    async fn test_on_track_concurrent_audio_before_video_no_deadlock() {
        let api_h = build_webrtc_api().expect("host api");
        let api_c = build_webrtc_api().expect("client api");
        let pc_h = Arc::new(
            api_h
                .new_peer_connection(RTCConfiguration::default())
                .await
                .expect("host pc"),
        );
        let pc_c = Arc::new(
            api_c
                .new_peer_connection(RTCConfiguration::default())
                .await
                .expect("client pc"),
        );

        let video_track = Arc::new(TrackLocalStaticRTP::new(
            RTCRtpCodecCapability {
                mime_type: MIME_TYPE_H264.to_owned(),
                clock_rate: 90000,
                channels: 0,
                sdp_fmtp_line:
                    "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"
                        .to_owned(),
                rtcp_feedback: vec![],
            },
            "video".to_owned(),
            "DD_STREAM".to_owned(),
        ));
        let audio_track = Arc::new(TrackLocalStaticSample::new(
            RTCRtpCodecCapability {
                mime_type: MIME_TYPE_OPUS.to_owned(),
                clock_rate: 48000,
                channels: 2,
                sdp_fmtp_line: "minptime=10;useinbandfec=1".to_owned(),
                rtcp_feedback: vec![],
            },
            "audio".to_owned(),
            "DD_STREAM".to_owned(),
        ));

        let _ = pc_h
            .add_track(Arc::clone(&video_track) as Arc<dyn TrackLocal + Send + Sync>)
            .await
            .expect("add video");
        let _ = pc_h
            .add_track(Arc::clone(&audio_track) as Arc<dyn TrackLocal + Send + Sync>)
            .await
            .expect("add audio");

        let got_audio = Arc::new(AtomicBool::new(false));
        let got_video = Arc::new(AtomicBool::new(false));
        let got_audio_c = got_audio.clone();
        let got_video_c = got_video.clone();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_c = stop_flag.clone();

        // Mirror production setup_client_pc: spawn inside on_track and return immediately
        // so Audio arriving first never blocks Video on_track via webrtc-rs's handler mutex.
        pc_c.on_track(Box::new(move |track, _, _| {
            let ga = got_audio_c.clone();
            let gv = got_video_c.clone();
            let st = stop_c.clone();
            tokio::spawn(async move {
                while !st.load(Ordering::SeqCst) {
                    if track.read_rtp().await.is_err() {
                        break;
                    }
                    match track.kind() {
                        RTPCodecType::Audio => ga.store(true, Ordering::SeqCst),
                        RTPCodecType::Video => gv.store(true, Ordering::SeqCst),
                        _ => {}
                    }
                }
            });
            Box::pin(async {})
        }));

        let offer = pc_h.create_offer(None).await.expect("offer");
        let offer_sdp = gather_and_get_local_sdp(&pc_h, offer)
            .await
            .expect("gather offer");
        pc_c.set_remote_description(RTCSessionDescription::offer(offer_sdp).unwrap())
            .await
            .expect("client set remote");
        let ans = pc_c.create_answer(None).await.expect("answer");
        let ans_sdp = gather_and_get_local_sdp(&pc_c, ans)
            .await
            .expect("gather answer");
        pc_h.set_remote_description(RTCSessionDescription::answer(ans_sdp).unwrap())
            .await
            .expect("host set remote");

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if !video_track.all_binding_paused().await
                && pc_h.connection_state() == RTCPeerConnectionState::Connected
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        let mut pkt_idx = 0u16;
        let deadline_rx = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline_rx
            && !(got_audio.load(Ordering::SeqCst) && got_video.load(Ordering::SeqCst))
        {
            // Send Audio FIRST (reproducing Windows WASAPI loopback arriving before video)
            let _ = audio_track
                .write_sample(&webrtc::media::Sample {
                    data: Bytes::from_static(&[0xF8, 0xFF, 0xFE]),
                    duration: Duration::from_millis(20),
                    ..Default::default()
                })
                .await;
            let mut pkt = webrtc::rtp::packet::Packet::default();
            pkt.header.version = 2;
            pkt.header.marker = true;
            pkt.header.sequence_number = pkt_idx;
            pkt.header.timestamp = (pkt_idx as u32) * 3000;
            pkt.payload = Bytes::from_static(&[0x65, 0x88, 0x84]);
            pkt_idx = pkt_idx.wrapping_add(1);
            let _ = video_track.write_rtp(&pkt).await;
            tokio::time::sleep(Duration::from_millis(30)).await;
        }

        stop_flag.store(true, Ordering::SeqCst);
        let _ = pc_h.close().await;
        let _ = pc_c.close().await;

        assert!(got_audio.load(Ordering::SeqCst), "audio track must receive packets");
        assert!(
            got_video.load(Ordering::SeqCst),
            "video track must not be deadlocked by audio on_track"
        );
    }

    #[test]
    fn test_stale_unauthenticated_pc_reset_and_ice_buffering() {
        // Stale unauthenticated PC reset rules
        assert_eq!(
            should_reset_stale_host_pc(false, None, "peer-a", false),
            Ok(false)
        );
        assert_eq!(
            should_reset_stale_host_pc(true, Some("peer-a"), "peer-a", false),
            Ok(false)
        );
        assert_eq!(
            should_reset_stale_host_pc(true, Some("peer-a"), "peer-b", false),
            Ok(true)
        );
        assert!(should_reset_stale_host_pc(true, Some("peer-a"), "peer-b", true).is_err());

        // ICE candidate buffering before initial_sdp_sent
        let mut buf = IceCandidateBuffer::default();
        let cand1 = SignalingPayload::Ice {
            candidate: "candidate:1 1 udp 1 10.0.0.1 5000 typ host".to_string(),
            sdp_mid: Some("0".to_string()),
            sdp_mline_index: Some(0),
        };
        let cand2 = SignalingPayload::Ice {
            candidate: "candidate:2 1 udp 1 10.0.0.2 5001 typ host".to_string(),
            sdp_mid: Some("0".to_string()),
            sdp_mline_index: Some(0),
        };
        assert!(buf.push_or_ready(cand1).is_none());
        assert!(buf.push_or_ready(cand2).is_none());

        let flushed = buf.mark_sent_and_drain();
        assert_eq!(flushed.len(), 2);

        let cand3 = SignalingPayload::Ice {
            candidate: "candidate:3 1 udp 1 10.0.0.3 5002 typ host".to_string(),
            sdp_mid: Some("0".to_string()),
            sdp_mline_index: Some(0),
        };
        assert!(buf.push_or_ready(cand3).is_some());

        buf.reset();
        let cand4 = SignalingPayload::Ice {
            candidate: "candidate:4 1 udp 1 10.0.0.4 5003 typ host".to_string(),
            sdp_mid: None,
            sdp_mline_index: None,
        };
        assert!(buf.push_or_ready(cand4).is_none());
        assert_eq!(buf.mark_sent_and_drain().len(), 1);
    }

    #[test]
    fn test_auth_hello_duplicate_idempotency() {
        let mut st = HostAuthState::default();
        let nonce1 = match st.evaluate_auth_hello(
            "111222333".to_string(),
            "Phone".to_string(),
            "PK_A".to_string(),
            "prompt".to_string(),
        ) {
            AuthHelloAction::NewChallenge { nonce_b64 } => nonce_b64,
            other => panic!("expected NewChallenge, got {other:?}"),
        };

        // Duplicate AuthHello from same pubkey before AuthResponse must reuse the exact same nonce
        assert_eq!(
            st.evaluate_auth_hello(
                "111222333".to_string(),
                "Phone".to_string(),
                "PK_A".to_string(),
                "prompt".to_string(),
            ),
            AuthHelloAction::ResendChallenge {
                nonce_b64: nonce1.clone()
            }
        );

        // Different pubkey before authentication issues a fresh challenge
        let nonce2 = match st.evaluate_auth_hello(
            "444555666".to_string(),
            "Laptop".to_string(),
            "PK_B".to_string(),
            "password".to_string(),
        ) {
            AuthHelloAction::NewChallenge { nonce_b64 } => nonce_b64,
            other => panic!("expected NewChallenge for PK_B, got {other:?}"),
        };
        assert_ne!(nonce1, nonce2);

        // Once prompt_open or authenticated, subsequent AuthHello packets are ignored
        st.prompt_open = true;
        assert_eq!(
            st.evaluate_auth_hello(
                "444555666".to_string(),
                "Laptop".to_string(),
                "PK_B".to_string(),
                "password".to_string(),
            ),
            AuthHelloAction::Ignore
        );
        st.prompt_open = false;
        st.authenticated = true;
        assert_eq!(
            st.evaluate_auth_hello(
                "444555666".to_string(),
                "Laptop".to_string(),
                "PK_B".to_string(),
                "password".to_string(),
            ),
            AuthHelloAction::Ignore
        );
    }

    #[test]
    fn test_is_fatal_capture_error_classifies_wayland_portal_errors_and_warmup() {
        assert!(!is_fatal_capture_error("Waiting for first Wayland PipeWire frame"));
        assert!(!is_fatal_capture_error("GDI BitBlt failed"));
        assert!(is_fatal_capture_error("screencast start resp: Request cancelled"));
        assert!(is_fatal_capture_error("create_session: Cancelled"));
        assert!(is_fatal_capture_error("No Linux display capture backend available"));
        assert!(is_fatal_capture_error("Wayland screen-share session closed"));
        assert!(is_fatal_capture_error("select_sources resp: Denied"));
        assert!(is_fatal_capture_error("open_pipe_wire_remote: permission denied"));
    }

    #[test]
    fn test_normalize_ice_url_and_parse_ice_servers_json() {
        assert_eq!(
            normalize_ice_url_for_rust("stun://stun.cloudflare.com:3478?transport=udp", false),
            Some("stun:stun.cloudflare.com:3478".to_string())
        );
        assert_eq!(
            normalize_ice_url_for_rust("turn://turn.cloudflare.com:3478?transport=udp", true),
            Some("turn:turn.cloudflare.com:3478?transport=udp".to_string())
        );
        assert_eq!(
            normalize_ice_url_for_rust("turn:turn.cloudflare.com:443?transport=udp", true),
            Some("turn:turn.cloudflare.com:443?transport=udp".to_string())
        );
        // webrtc-ice 0.11.0 only supports UDP turn:
        assert_eq!(
            normalize_ice_url_for_rust("turn:turn.cloudflare.com:80?transport=tcp", true),
            None
        );
        assert_eq!(
            normalize_ice_url_for_rust("turns:turn.cloudflare.com:443?transport=tcp", true),
            None
        );
        assert_eq!(
            normalize_ice_url_for_rust("turn:turn.cloudflare.com:3478", false),
            None
        );

        let arr_json = r#"{
            "iceServers": [
                {"urls": ["stun:stun.cloudflare.com:3478", "stun:stun.cloudflare.com:443"]},
                {
                    "urls": [
                        "turn:turn.cloudflare.com:3478?transport=udp",
                        "turn:turn.cloudflare.com:3478?transport=tcp",
                        "turn:turn.cloudflare.com:443?transport=udp",
                        "turns:turn.cloudflare.com:443?transport=tcp"
                    ],
                    "username": "u1",
                    "credential": "c1"
                }
            ]
        }"#;
        let parsed_arr = parse_ice_servers_json(arr_json);
        assert_eq!(parsed_arr.len(), 2);
        assert_eq!(
            parsed_arr[1].urls,
            vec![
                "turn:turn.cloudflare.com:3478?transport=udp",
                "turn:turn.cloudflare.com:443?transport=udp"
            ]
        );

        // Single-object shape returned by Cloudflare v1 endpoint
        let obj_json = r#"{
            "iceServers": {
                "urls": "turn:turn.cloudflare.com:3478",
                "username": "u2",
                "credential": "c2"
            }
        }"#;
        let parsed_obj = parse_ice_servers_json(obj_json);
        assert_eq!(parsed_obj.len(), 1);
        assert_eq!(parsed_obj[0].urls, vec!["turn:turn.cloudflare.com:3478"]);

        // Multi-URL custom TurnConfig overrides fallback cleanly
        let custom = Some(TurnConfig {
            urls: "turn://example.com:3478?transport=udp, turn:example.com:443?transport=udp".to_string(),
            username: "u".to_string(),
            credential: "p".to_string(),
        });
        let (cfg_custom, turn_srvs, turn_urls, has_custom) =
            build_rtc_config_with_servers(&custom, parsed_arr.clone());
        assert!(has_custom);
        assert_eq!(turn_srvs, 1);
        assert_eq!(turn_urls, 2);
        assert_eq!(cfg_custom.ice_servers.len(), 2);

        // No custom TURN -> uses fallback TURN server (skipping duplicate STUN-only entries)
        let (cfg_fb, fb_srvs, fb_urls, has_custom_fb) =
            build_rtc_config_with_servers(&None, parsed_arr);
        assert!(!has_custom_fb);
        assert_eq!(fb_srvs, 1);
        assert_eq!(fb_urls, 2);
        assert_eq!(cfg_fb.ice_servers.len(), 2);
    }

    #[test]
    fn test_plan_client_peer_ready_prevents_stale_pc_reuse() {
        assert_eq!(
            plan_client_peer_ready(false, None, "peer-1", false),
            ClientPeerReadyAction::CreateNew
        );
        assert_eq!(
            plan_client_peer_ready(true, Some("peer-1"), "peer-1", false),
            ClientPeerReadyAction::IgnoreDuplicateSamePeer
        );
        assert_eq!(
            plan_client_peer_ready(true, Some("peer-1"), "peer-2", false),
            ClientPeerReadyAction::ResetStaleAndRecreate
        );
        assert_eq!(
            plan_client_peer_ready(true, Some("peer-1"), "peer-2", true),
            ClientPeerReadyAction::IgnoreAlreadyAuthenticated
        );
    }

    #[tokio::test]
    #[ignore = "live network check against Cloudflare Realtime TURN"]
    async fn test_live_cloudflare_turn_relay_gathering() {
        let (rtc_cfg, turn_srvs, turn_urls, has_custom) = resolve_rtc_config(&None).await;
        assert!(!has_custom);
        assert!(turn_srvs >= 1, "expected >=1 Cloudflare TURN server");
        assert!(turn_urls >= 1, "expected >=1 UDP TURN URL");

        let api = build_webrtc_api().expect("build_webrtc_api");
        let pc = Arc::new(
            api.new_peer_connection(rtc_cfg)
                .await
                .expect("new_peer_connection with Cloudflare TURN"),
        );
        let _dc = pc.create_data_channel("control", None).await.expect("create dc");
        let offer = pc.create_offer(None).await.expect("create_offer");
        let sdp = gather_and_get_local_sdp(&pc, offer)
            .await
            .expect("gather_and_get_local_sdp");
        let summary = crate::diag_log::summarize_sdp(&sdp);
        println!("LIVE_GATHER_SUMMARY: {summary}");
        let _ = pc.close().await;
        assert!(
            summary.contains("relay=1") || summary.contains("relay=2") || !summary.contains("relay=0"),
            "expected >=1 relay candidate gathered via webrtc-0.11.0, got: {summary}"
        );
    }
}
