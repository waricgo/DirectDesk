use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::sync::{mpsc, oneshot, Mutex};
use uuid::Uuid;
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_H264, MIME_TYPE_OPUS};
use webrtc::api::APIBuilder;
use webrtc::data_channel::data_channel_init::RTCDataChannelInit;
use webrtc::data_channel::data_channel_message::DataChannelMessage;
use webrtc::data_channel::RTCDataChannel;
use webrtc::ice_transport::ice_candidate::RTCIceCandidateInit;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::registry::Registry;
use webrtc::media::Sample;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use webrtc::rtp::codecs::h264::H264Packet;
use webrtc::rtp::packetizer::Depacketizer;
use webrtc::rtp_transceiver::rtp_codec::{
    RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType,
};
use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection;
use webrtc::rtp_transceiver::RTCRtpTransceiverInit;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;
use webrtc::track::track_local::TrackLocal;

use crate::capture::{bgra_to_nv12_scaled, compute_encode_dimensions, ScreenCapturer};
use crate::codec_mf::{DecodedRgbaFrame, MfH264Decoder, MfH264Encoder};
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
use crate::input_win32::{
    enumerate_monitors, get_selected_monitor, inject_key_event, inject_mouse_button,
    inject_mouse_move, inject_mouse_wheel, inject_text, set_control_authorized,
    set_selected_display_id, write_clipboard_text,
};
use crate::nostr::{NostrSignalingClient, SignalingEvent, SignalingRole};
use crate::protocol::{
    ControlPacket, PlatformKind, ScreenInfo, SignalingPayload, StreamResolutionPreset,
    DEFAULT_STUN_SERVERS,
};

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
    pub identity: StoredIdentity,
    pub relays: Vec<String>,
    pub turn_config: Option<TurnConfig>,
    pub password_record: Option<PasswordRecord>,
    pub trusted_pub_keys: HashSet<String>,
}

pub type SharedLatestFrame = Arc<StdMutex<Option<DecodedRgbaFrame>>>;

fn build_webrtc_api() -> Result<webrtc::api::API, String> {
    let mut m = MediaEngine::default();

    // Register H.264 profiles exclusively for video so Android/Windows always negotiate H.264
    let h264_profiles = [
        (102, "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"),
        (104, "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f"),
        (106, "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=4d001f"),
        (108, "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=64001f"),
        (110, "level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42e01f"),
    ];
    for (pt, fmtp) in h264_profiles {
        m.register_codec(
            RTCRtpCodecParameters {
                capability: RTCRtpCodecCapability {
                    mime_type: MIME_TYPE_H264.to_owned(),
                    clock_rate: 90000,
                    channels: 0,
                    sdp_fmtp_line: fmtp.to_owned(),
                    rtcp_feedback: vec![],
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

    let mut registry = Registry::new();
    registry = register_default_interceptors(registry, &mut m)
        .map_err(|e| format!("register interceptors failed: {e}"))?;

    Ok(APIBuilder::new()
        .with_media_engine(m)
        .with_interceptor_registry(registry)
        .build())
}

fn build_rtc_config(turn: &Option<TurnConfig>) -> RTCConfiguration {
    let mut ice_servers = vec![RTCIceServer {
        urls: DEFAULT_STUN_SERVERS.iter().map(|s| (*s).to_string()).collect(),
        ..Default::default()
    }];
    if let Some(t) = turn {
        let u = t.urls.trim();
        if !u.is_empty() {
            ice_servers.push(RTCIceServer {
                urls: vec![u.to_string()],
                username: t.username.trim().to_string(),
                credential: t.credential.trim().to_string(),
                ..Default::default()
            });
        }
    }
    RTCConfiguration {
        ice_servers,
        ..Default::default()
    }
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
    control_dc: Arc<Mutex<Option<Arc<RTCDataChannel>>>>,
    file_dc: Arc<Mutex<Option<Arc<RTCDataChannel>>>>,
    pc: Arc<Mutex<Option<Arc<RTCPeerConnection>>>>,
    signaling: Arc<Mutex<Option<NostrSignalingClient>>>,
    capture_ctrl: Arc<HostCaptureControl>,
    muted_audio: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    outgoing_files: Arc<Mutex<HashMap<String, (String, Vec<u8>)>>>,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
    role: SignalingRole,
}

impl PeerSessionHandle {
    pub fn send_control(&self, pkt: ControlPacket) {
        let dc_lock = self.control_dc.clone();
        tokio::spawn(async move {
            let dc = dc_lock.lock().await.clone();
            if let Some(dc) = dc {
                if let Ok(txt) = serde_json::to_string(&pkt) {
                    let _ = dc.send_text(txt).await;
                }
            }
        });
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
        tokio::spawn(async move {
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
        }
        let this = self.clone();
        tokio::spawn(async move {
            if let Some(dc) = this.control_dc.lock().await.take() {
                if let Ok(txt) = serde_json::to_string(&ControlPacket::SessionBye {
                    reason: reason.clone(),
                }) {
                    let _ = dc.send_text(txt).await;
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

    let handle = PeerSessionHandle {
        control_dc: Arc::new(Mutex::new(None)),
        file_dc: Arc::new(Mutex::new(None)),
        pc: Arc::new(Mutex::new(None)),
        signaling: Arc::new(Mutex::new(Some(sig.clone()))),
        capture_ctrl: Arc::new(HostCaptureControl::new()),
        muted_audio: Arc::new(AtomicBool::new(false)),
        closed: Arc::new(AtomicBool::new(false)),
        outgoing_files: Arc::new(Mutex::new(HashMap::new())),
        ui_tx: ui_tx.clone(),
        role: SignalingRole::Host,
    };

    let _ = ui_tx.send(UiEvent::HostState("Nostr P2P...".to_string()));
    egui_ctx.request_repaint();

    let h = handle.clone();
    tokio::spawn(async move {
        let rate_limiter = Arc::new(Mutex::new(AuthRateLimiter::new(5, 5 * 60 * 1000)));
        let host_state = Arc::new(Mutex::new(HostAuthState::default()));
        let active_transfers: Arc<Mutex<HashMap<String, FileReassembler>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let remote_peer_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let pending_ice: Arc<Mutex<Vec<RTCIceCandidateInit>>> = Arc::new(Mutex::new(Vec::new()));
        let trusted_set = Arc::new(Mutex::new(cfg.trusted_pub_keys.clone()));

        while let Some(ev) = sig_rx.recv().await {
            if h.closed.load(Ordering::SeqCst) {
                break;
            }
            match ev {
                SignalingEvent::RelayStatus { open, total } => {
                    if remote_peer_id.lock().await.is_none() {
                        let _ = ui_tx.send(UiEvent::HostState(format!(
                            "Ready (relays: {open}/{total})"
                        )));
                        egui_ctx.request_repaint();
                    }
                }
                SignalingEvent::PeerReady { peer_session_id } => {
                    *remote_peer_id.lock().await = Some(peer_session_id.clone());
                    let _ = ui_tx.send(UiEvent::HostState("Incoming P2P...".to_string()));
                    egui_ctx.request_repaint();
                    let _ = ensure_host_pc(
                        &h,
                        &cfg,
                        &sig,
                        &remote_peer_id,
                        &rate_limiter,
                        &host_state,
                        &trusted_set,
                        &active_transfers,
                        &ui_tx,
                        &egui_ctx,
                    )
                    .await;
                }
                SignalingEvent::Payload {
                    peer_session_id,
                    payload,
                } => {
                    *remote_peer_id.lock().await = Some(peer_session_id.clone());
                    let Ok(pc) = ensure_host_pc(
                        &h,
                        &cfg,
                        &sig,
                        &remote_peer_id,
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
                            if let Ok(desc) = RTCSessionDescription::offer(sdp) {
                                if pc.set_remote_description(desc).await.is_ok() {
                                    let queued: Vec<_> =
                                        pending_ice.lock().await.drain(..).collect();
                                    for c in queued {
                                        let _ = pc.add_ice_candidate(c).await;
                                    }
                                    if let Ok(ans) = pc.create_answer(None).await {
                                        let sdp_str = ans.sdp.clone();
                                        if pc.set_local_description(ans).await.is_ok() {
                                            sig.send_encrypted(
                                                &peer_session_id,
                                                &SignalingPayload::Answer { sdp: sdp_str },
                                            )
                                            .await;
                                        }
                                    }
                                }
                            }
                        }
                        SignalingPayload::Ice {
                            candidate,
                            sdp_mid,
                            sdp_mline_index,
                        } => {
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
                        SignalingPayload::Answer { .. } => {}
                    }
                }
            }
        }
    });

    Ok(handle)
}

#[derive(Default)]
struct HostAuthState {
    nonce_b64: Option<String>,
    peer_hello: Option<(String, String, String, String)>, // device_id, device_name, pub_key, auth_mode
    authenticated: bool,
    capture_started: bool,
}

#[allow(clippy::too_many_arguments)]
async fn ensure_host_pc(
    h: &PeerSessionHandle,
    cfg: &SessionConfig,
    sig: &NostrSignalingClient,
    remote_peer_id: &Arc<Mutex<Option<String>>>,
    rate_limiter: &Arc<Mutex<AuthRateLimiter>>,
    host_state: &Arc<Mutex<HostAuthState>>,
    trusted_set: &Arc<Mutex<HashSet<String>>>,
    active_transfers: &Arc<Mutex<HashMap<String, FileReassembler>>>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
    egui_ctx: &eframe::egui::Context,
) -> Result<Arc<RTCPeerConnection>, String> {
    if let Some(pc) = h.pc.lock().await.clone() {
        return Ok(pc);
    }
    let api = build_webrtc_api()?;
    let pc = Arc::new(
        api.new_peer_connection(build_rtc_config(&cfg.turn_config))
            .await
            .map_err(|e| format!("new_peer_connection failed: {e}"))?,
    );
    *h.pc.lock().await = Some(pc.clone());

    let sig_ice = sig.clone();
    let peer_ice = remote_peer_id.clone();
    pc.on_ice_candidate(Box::new(move |cand| {
        let sig_c = sig_ice.clone();
        let peer_c = peer_ice.clone();
        Box::pin(async move {
            if let Some(c) = cand {
                if let Ok(init) = c.to_json() {
                    if let Some(pid) = peer_c.lock().await.clone() {
                        sig_c
                            .send_encrypted(
                                &pid,
                                &SignalingPayload::Ice {
                                    candidate: init.candidate,
                                    sdp_mid: init.sdp_mid,
                                    sdp_mline_index: init.sdp_mline_index,
                                },
                            )
                            .await;
                    }
                }
            }
        })
    }));

    let h_state = h.clone();
    let sig_state = sig.clone();
    let ui_state = ui_tx.clone();
    let ctx_state = egui_ctx.clone();
    pc.on_peer_connection_state_change(Box::new(move |st| {
        let h_c = h_state.clone();
        let sig_c = sig_state.clone();
        let ui_c = ui_state.clone();
        let ctx_c = ctx_state.clone();
        Box::pin(async move {
            match st {
                RTCPeerConnectionState::Connected => {
                    let _ = ui_c.send(UiEvent::HostState("P2P Connected".to_string()));
                    ctx_c.request_repaint();
                    sig_c.close().await;
                }
                RTCPeerConnectionState::Failed | RTCPeerConnectionState::Disconnected => {
                    h_c.close(Some("Connection lost".to_string()));
                    ctx_c.request_repaint();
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
        Box::pin(async move {
            let label = dc.label().to_string();
            if label == "control" {
                *h_c.control_dc.lock().await = Some(dc.clone());
                dc.on_message(Box::new(move |msg: DataChannelMessage| {
                    let h_m = h_c.clone();
                    let cfg_m = cfg_c.clone();
                    let rl_m = rl_c.clone();
                    let hs_m = hs_c.clone();
                    let ts_m = ts_c.clone();
                    let at_m = at_c.clone();
                    let ui_m = ui_c.clone();
                    let ctx_m = ctx_c.clone();
                    let pc_m = pc_c.clone();
                    Box::pin(async move {
                        if msg.is_string {
                            if let Ok(txt) = std::str::from_utf8(&msg.data) {
                                if let Ok(pkt) = serde_json::from_str::<ControlPacket>(txt) {
                                    handle_host_control_packet(
                                        pkt, &h_m, &pc_m, &cfg_m, &rl_m, &hs_m, &ts_m, &at_m,
                                        &ui_m, &ctx_m,
                                    )
                                    .await;
                                }
                            }
                        }
                    })
                }));
            } else if label == "file" {
                *h_c.file_dc.lock().await = Some(dc.clone());
                attach_file_dc_receiver(&dc, at_c, ui_c, ctx_c);
            }
        })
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
                    platform: PlatformKind::Windows,
                    device_name: None,
                });
                return;
            }
            let nonce_b64 = b64_encode(&random_bytes(32));
            {
                let mut st = host_state.lock().await;
                st.nonce_b64 = Some(nonce_b64.clone());
                st.peer_hello = Some((device_id, device_name, pub_key_spki_b64, auth_mode));
            }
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
                    platform: PlatformKind::Windows,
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
                    platform: PlatformKind::Windows,
                    device_name: None,
                });
                return;
            } else {
                let fp = compute_key_fingerprint(&pub_key);
                let pairing = compute_pairing_code(&cfg.identity.pub_key_spki_b64, &pub_key);
                let (tx, rx) = oneshot::channel();
                let _ = ui_tx.send(UiEvent::HostAuthPrompt(IncomingAuthPrompt {
                    device_id: dev_id.clone(),
                    device_name: dev_name.clone(),
                    pub_key_spki_b64: pub_key.clone(),
                    fingerprint: fp.clone(),
                    pairing_code: pairing,
                    responder: Some(tx),
                }));
                egui_ctx.request_repaint();
                match rx.await.unwrap_or(AuthDecision::Deny) {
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
                    platform: PlatformKind::Windows,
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
                let _ = start_host_media_tracks_and_renegotiate(h, pc).await;
            }

            let screens: Vec<ScreenInfo> = enumerate_monitors()
                .iter()
                .map(|m| m.to_screen_info())
                .collect();
            h.send_control(ControlPacket::AuthResult {
                ok: true,
                reason: None,
                screens: Some(screens),
                platform: PlatformKind::Windows,
                device_name: Some(cfg.my_device_name.clone()),
            });
            let _ = ui_tx.send(UiEvent::HostAuthenticated {
                peer_name: dev_name,
            });
            egui_ctx.request_repaint();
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
                    meta,
                    ..
                } => {
                    inject_key_event(&code, &key, down, ctrl, alt, meta);
                }
                ControlPacket::TextInput { text } => {
                    inject_text(&text);
                }
                ControlPacket::SelectScreen { screen_id } => {
                    set_selected_display_id(Some(screen_id));
                    h.capture_ctrl.screen_changed.store(true, Ordering::SeqCst);
                    h.capture_ctrl.force_keyframe.store(true, Ordering::SeqCst);
                }
                ControlPacket::SetStreamConfig { preset, max_fps } => {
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
                    if let Ok(desc) = RTCSessionDescription::answer(sdp) {
                        let _ = pc.set_remote_description(desc).await;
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
) -> Result<(), String> {
    let track = Arc::new(TrackLocalStaticSample::new(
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
        while let Ok((pkts, _)) = rtp_sender.read(&mut buf).await {
            if ctrl_rtcp.stop.load(Ordering::SeqCst) {
                break;
            }
            for pkt in pkts {
                let s = format!("{pkt:?}");
                if s.contains("PictureLossIndication") || s.contains("FullIntraRequest") {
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
    h.send_control(ControlPacket::RenegotiateOffer { sdp });

    // Dedicated OS thread for DXGI/GDI capture + Media Foundation H.264 low-latency encoding
    let ctrl = h.capture_ctrl.clone();
    let rt_handle = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        run_host_capture_encode_loop(ctrl, track, rt_handle);
    });

    // Dedicated OS thread for WASAPI loopback capture + 48 kHz stereo Opus encoding
    let stop_audio = h.closed.clone();
    let rt_audio = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        crate::audio_win32::run_host_audio_loop(stop_audio, audio_track, rt_audio);
    });

    Ok(())
}

fn run_host_capture_encode_loop(
    ctrl: Arc<HostCaptureControl>,
    track: Arc<TrackLocalStaticSample>,
    rt: tokio::runtime::Handle,
) {
    let mut capturer = ScreenCapturer::new(get_selected_monitor());
    let mut encoder: Option<MfH264Encoder> = None;
    let mut active_preset = ctrl.preset();
    let mut active_fps = ctrl.max_fps.load(Ordering::SeqCst).clamp(15, 60);
    let mut nv12_buf = Vec::new();
    let start_instant = Instant::now();
    let mut frame_idx = 0u64;

    while !ctrl.stop.load(Ordering::SeqCst) {
        let frame_start = Instant::now();

        if ctrl.screen_changed.swap(false, Ordering::SeqCst) {
            capturer.switch_monitor(get_selected_monitor());
            encoder = None;
        }

        let desired_preset = ctrl.preset();
        let desired_fps = ctrl.max_fps.load(Ordering::SeqCst).clamp(15, 60);
        if desired_preset != active_preset || desired_fps != active_fps {
            active_preset = desired_preset;
            active_fps = desired_fps;
            encoder = None;
        }

        let target_interval = Duration::from_micros(1_000_000 / (active_fps as u64).max(1));
        let Ok(bgra) = capturer.capture_bgra(16) else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };

        // Ensure encoder matches current capture aspect & preset (with automatic fallback cap)
        if encoder.is_none() {
            let bitrate = active_preset.target_bitrate_bps();
            let (ew, eh) = compute_encode_dimensions(
                bgra.width,
                bgra.height,
                active_preset.max_height(),
                3840,
                2160,
            );
            let created = MfH264Encoder::new(ew, eh, active_fps, bitrate).or_else(|_| {
                let (fw, fh) = compute_encode_dimensions(
                    bgra.width,
                    bgra.height,
                    active_preset.max_height(),
                    1920,
                    1080,
                );
                MfH264Encoder::new(fw, fh, active_fps, bitrate.min(10_000_000))
            });
            match created {
                Ok(enc) => {
                    encoder = Some(enc);
                    ctrl.force_keyframe.store(true, Ordering::SeqCst);
                }
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
            }
        }

        let Some(enc) = encoder.as_mut() else {
            continue;
        };
        bgra_to_nv12_scaled(
            &bgra.data,
            bgra.stride,
            bgra.width,
            bgra.height,
            &mut nv12_buf,
            enc.width,
            enc.height,
        );

        let ts_100ns = (start_instant.elapsed().as_nanos() / 100) as i64;
        let force_kf = ctrl.force_keyframe.swap(false, Ordering::SeqCst) || frame_idx % (active_fps as u64 * 2) == 0;
        frame_idx += 1;

        if let Ok(annex_b) = enc.encode_nv12(&nv12_buf, ts_100ns, force_kf) {
            if !annex_b.is_empty() {
                let sample = Sample {
                    data: Bytes::from(annex_b),
                    duration: target_interval,
                    ..Default::default()
                };
                let _ = rt.block_on(track.write_sample(&sample));
            }
        }

        let elapsed = frame_start.elapsed();
        if elapsed < target_interval {
            std::thread::sleep(target_interval - elapsed);
        }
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

    let handle = PeerSessionHandle {
        control_dc: Arc::new(Mutex::new(None)),
        file_dc: Arc::new(Mutex::new(None)),
        pc: Arc::new(Mutex::new(None)),
        signaling: Arc::new(Mutex::new(Some(sig.clone()))),
        capture_ctrl: Arc::new(HostCaptureControl::new()),
        muted_audio: Arc::new(AtomicBool::new(initial_muted)),
        closed: Arc::new(AtomicBool::new(false)),
        outgoing_files: Arc::new(Mutex::new(HashMap::new())),
        ui_tx: ui_tx.clone(),
        role: SignalingRole::Client,
    };

    let h = handle.clone();
    tokio::spawn(async move {
        let remote_peer_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let pending_ice: Arc<Mutex<Vec<RTCIceCandidateInit>>> = Arc::new(Mutex::new(Vec::new()));
        let active_transfers: Arc<Mutex<HashMap<String, FileReassembler>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let rx_frames_counter = Arc::new(AtomicU32::new(0));
        let rx_bytes_counter = Arc::new(AtomicU64::new(0));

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
                    *remote_peer_id.lock().await = Some(peer_session_id.clone());
                    let _ = ui_tx.send(UiEvent::ClientState(
                        "Peer found, establishing WebRTC P2P...".to_string(),
                    ));
                    egui_ctx.request_repaint();

                    let Ok(pc) = setup_client_pc(
                        &h,
                        &cfg,
                        &sig,
                        &remote_peer_id,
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
                        h.close(Some("Failed to initialize WebRTC".to_string()));
                        break;
                    };

                    if let Ok(offer) = pc.create_offer(None).await {
                        let sdp = offer.sdp.clone();
                        if pc.set_local_description(offer).await.is_ok() {
                            sig.send_encrypted(&peer_session_id, &SignalingPayload::Offer { sdp })
                                .await;
                        }
                    }
                }
                SignalingEvent::Payload { payload, .. } => {
                    let Some(pc) = h.pc.lock().await.clone() else {
                        continue;
                    };
                    match payload {
                        SignalingPayload::Answer { sdp } => {
                            if let Ok(desc) = RTCSessionDescription::answer(sdp) {
                                if pc.set_remote_description(desc).await.is_ok() {
                                    let queued: Vec<_> =
                                        pending_ice.lock().await.drain(..).collect();
                                    for c in queued {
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
    let pc = Arc::new(
        api.new_peer_connection(build_rtc_config(&cfg.turn_config))
            .await
            .map_err(|e| format!("client new_peer_connection failed: {e}"))?,
    );
    *h.pc.lock().await = Some(pc.clone());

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
    pc.on_ice_candidate(Box::new(move |cand| {
        let sig_c = sig_ice.clone();
        let peer_c = peer_ice.clone();
        Box::pin(async move {
            if let Some(c) = cand {
                if let Ok(init) = c.to_json() {
                    if let Some(pid) = peer_c.lock().await.clone() {
                        sig_c
                            .send_encrypted(
                                &pid,
                                &SignalingPayload::Ice {
                                    candidate: init.candidate,
                                    sdp_mid: init.sdp_mid,
                                    sdp_mline_index: init.sdp_mline_index,
                                },
                            )
                            .await;
                    }
                }
            }
        })
    }));

    let h_st = h.clone();
    let sig_st = sig.clone();
    let ui_st = ui_tx.clone();
    let ctx_st = egui_ctx.clone();
    pc.on_peer_connection_state_change(Box::new(move |st| {
        let h_c = h_st.clone();
        let sig_c = sig_st.clone();
        let ui_c = ui_st.clone();
        let ctx_c = ctx_st.clone();
        Box::pin(async move {
            match st {
                RTCPeerConnectionState::Connected => {
                    let _ = ui_c.send(UiEvent::ClientState("P2P Connected".to_string()));
                    ctx_c.request_repaint();
                    sig_c.close().await;
                }
                RTCPeerConnectionState::Failed | RTCPeerConnectionState::Disconnected => {
                    h_c.close(Some("Connection lost".to_string()));
                    ctx_c.request_repaint();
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
        Box::pin(async move {
            if track.kind() == RTPCodecType::Audio {
                let (opus_tx, opus_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(8);
                crate::audio_win32::spawn_client_audio_player(opus_rx, muted_c);
                while !closed_c.load(Ordering::SeqCst) {
                    match track.read_rtp().await {
                        Ok((rtp_pkt, _)) => {
                            if !rtp_pkt.payload.is_empty() {
                                b_cnt.fetch_add(rtp_pkt.payload.len() as u64, Ordering::Relaxed);
                                let _ = opus_tx.try_send(rtp_pkt.payload.to_vec());
                            }
                        }
                        Err(_) => break,
                    }
                }
                return;
            }
            if track.kind() != RTPCodecType::Video {
                return;
            }
            let ssrc = track.ssrc();

            // Request keyframe immediately + periodic PLI while waiting for first frame
            let pc_w2 = pc_w.clone();
            let closed_pli = closed_c.clone();
            tokio::spawn(async move {
                for delay_ms in [150u64, 600, 1500, 3000] {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    if closed_pli.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Some(pc_ref) = pc_w2.upgrade() {
                        let _ = pc_ref
                            .write_rtcp(&[Box::new(PictureLossIndication {
                                sender_ssrc: 0,
                                media_ssrc: ssrc,
                            })])
                            .await;
                    }
                }
            });

            // Dedicated OS thread for Media Foundation H.264 decoding
            let (au_tx, mut au_rx) = tokio::sync::mpsc::channel::<(Vec<u8>, i64)>(4);
            let lf_dec = lf.clone();
            let f_cnt_dec = f_cnt.clone();
            let ctx_dec = ctx.clone();
            std::thread::spawn(move || {
                let Ok(mut decoder) = MfH264Decoder::new() else {
                    return;
                };
                while let Some((annex_b, ts_100ns)) = au_rx.blocking_recv() {
                    match decoder.decode_annex_b(&annex_b, ts_100ns) {
                        Ok(Some(frame)) => {
                            if let Ok(mut guard) = lf_dec.lock() {
                                *guard = Some(frame);
                            }
                            f_cnt_dec.fetch_add(1, Ordering::Relaxed);
                            ctx_dec.request_repaint();
                        }
                        Ok(None) => {}
                        Err(_) => {
                            decoder.flush();
                        }
                    }
                }
            });

            let mut depkt = H264Packet::default();
            let mut au_buf: Vec<u8> = Vec::with_capacity(64 * 1024);
            let mut cur_ts: Option<u32> = None;
            let start = Instant::now();

            while !closed_c.load(Ordering::SeqCst) {
                match track.read_rtp().await {
                    Ok((rtp_pkt, _)) => {
                        b_cnt.fetch_add(rtp_pkt.payload.len() as u64, Ordering::Relaxed);
                        let pkt_ts = rtp_pkt.header.timestamp;
                        if let Some(prev_ts) = cur_ts {
                            if prev_ts != pkt_ts && !au_buf.is_empty() {
                                let ts_100ns = (start.elapsed().as_nanos() / 100) as i64;
                                let frame_data = std::mem::take(&mut au_buf);
                                let _ = au_tx.try_send((frame_data, ts_100ns));
                            }
                        }
                        cur_ts = Some(pkt_ts);

                        if let Ok(nal_bytes) = depkt.depacketize(&rtp_pkt.payload) {
                            if !nal_bytes.is_empty() {
                                au_buf.extend_from_slice(&nal_bytes);
                            }
                        }

                        if rtp_pkt.header.marker && !au_buf.is_empty() {
                            let ts_100ns = (start.elapsed().as_nanos() / 100) as i64;
                            let frame_data = std::mem::take(&mut au_buf);
                            let _ = au_tx.try_send((frame_data, ts_100ns));
                        }
                    }
                    Err(_) => break,
                }
            }
        })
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

    // Send auth_hello when control DataChannel opens
    {
        let h_open = h.clone();
        let cfg_open = cfg.clone();
        let auth_mode = if password.trim().is_empty() {
            "prompt".to_string()
        } else {
            "password".to_string()
        };
        ctrl_dc.on_open(Box::new(move || {
            let h_c = h_open.clone();
            let cfg_c = cfg_open.clone();
            let mode_c = auth_mode.clone();
            Box::pin(async move {
                h_c.send_control(ControlPacket::AuthHello {
                    device_id: cfg_c.my_device_id.clone(),
                    device_name: cfg_c.my_device_name.clone(),
                    pub_key_spki_b64: cfg_c.identity.pub_key_spki_b64.clone(),
                    auth_mode: mode_c,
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
        ctrl_dc.on_message(Box::new(move |msg: DataChannelMessage| {
            let h_c = h_msg.clone();
            let pc_c = pc_msg.clone();
            let cfg_c = cfg_msg.clone();
            let pass_c = pass_msg.clone();
            let at_c = at_msg.clone();
            let ui_c = ui_msg.clone();
            let ctx_c = ctx_msg.clone();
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
                                b64_decode(&salt_s).ok().and_then(|salt| {
                                    let verifier = derive_password_verifier(&pass_c, &salt, iters);
                                    compute_challenge_hmac(&verifier, &nonce_bytes).ok()
                                })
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
                        if ok {
                            if initial_preset != StreamResolutionPreset::Auto {
                                h_c.send_stream_config(initial_preset, 60);
                            }
                            let _ = ui_c.send(UiEvent::ClientAuthenticated {
                                platform,
                                device_name,
                                screens: screens.unwrap_or_default(),
                            });
                            ctx_c.request_repaint();
                        } else {
                            let msg = reason.unwrap_or_else(|| "Access denied".to_string());
                            let _ = ui_c.send(UiEvent::ClientAuthFailed(msg.clone()));
                            ctx_c.request_repaint();
                            h_c.close(Some(msg));
                        }
                    }
                    ControlPacket::RenegotiateOffer { sdp } => {
                        if let Ok(desc) = RTCSessionDescription::offer(sdp) {
                            if pc_c.set_remote_description(desc).await.is_ok() {
                                if let Ok(ans) = pc_c.create_answer(None).await {
                                    let ans_sdp = ans.sdp.clone();
                                    if pc_c.set_local_description(ans).await.is_ok() {
                                        h_c.send_control(ControlPacket::RenegotiateAnswer {
                                            sdp: ans_sdp,
                                        });
                                    }
                                }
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
