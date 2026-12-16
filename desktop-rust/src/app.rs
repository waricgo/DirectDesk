use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, ColorImage, FontData, FontDefinitions, FontFamily, Frame, Key,
    PointerButton, Pos2, Rect, RichText, Rounding, ScrollArea, Sense, Stroke, TextureHandle,
    TextureOptions, Vec2, ViewportCommand,
};
use tokio::sync::mpsc;

use crate::config::{load_or_init_config, save_config, AppConfig, SavedContact, TurnConfig};
use crate::crypto::{
    compute_key_fingerprint, create_password_record, format_device_id, is_valid_device_id,
    normalize_device_id, now_ms,
};
use crate::i18n::{resolve_language, supported_languages, tr, tr_vars};
use crate::icon::paint_brand_badge;
use crate::platform::{
    check_permissions, compute_span_bounds, current_platform, enumerate_monitors,
    read_clipboard_text, request_input_permission, request_screen_permission,
    spawn_emergency_hotkey_listener, write_clipboard_text,
};
use crate::protocol::{
    AndroidNavAction, ControlPacket, PlatformKind, ScreenInfo, StreamResolutionPreset, TouchPoint,
    DEFAULT_RELAYS,
};
use crate::updater::{
    check_for_updates, download_and_install_update, UpdateCandidate, APP_VERSION,
};
use crate::viewport::{
    clamp_f32, compute_edge_pan_velocity, compute_proportional_scroll, compute_segment_scroll_left,
    compute_viewport_geometry, detect_ultrawide_segments, SmartFollowStyle, ViewportMode,
    DEFAULT_EDGE_DEADZONE, MAX_ZOOM, MIN_ZOOM,
};
use crate::webrtc_session::{
    start_client_session, start_host_session, AuthDecision, IncomingAuthPrompt, LatestFrameSlot,
    PeerSessionHandle, SessionConfig, SessionStats, SharedLatestFrame, UiEvent,
};

const BG_DARK: Color32 = Color32::from_rgb(11, 16, 27);
const SURFACE: Color32 = Color32::from_rgb(19, 27, 46);
const SURFACE_2: Color32 = Color32::from_rgb(27, 38, 64);
const BORDER: Color32 = Color32::from_rgb(42, 57, 92);
const ACCENT: Color32 = Color32::from_rgb(59, 130, 246);
const GREEN: Color32 = Color32::from_rgb(16, 185, 129);
const RED: Color32 = Color32::from_rgb(239, 68, 68);
const AMBER: Color32 = Color32::from_rgb(245, 158, 11);
const TEXT_MAIN: Color32 = Color32::from_rgb(241, 245, 249);
const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184);

struct ViewerSessionInfo {
    platform: PlatformKind,
    device_name: String,
    screens: Vec<ScreenInfo>,
    selected_screen_idx: usize,
}

pub struct DirectDeskApp {
    rt: tokio::runtime::Handle,
    config: AppConfig,
    lang: String,
    fingerprint: String,

    // Async UI event channel
    ui_tx: mpsc::UnboundedSender<UiEvent>,
    ui_rx: mpsc::UnboundedReceiver<UiEvent>,

    // Host state
    host_handle: Option<PeerSessionHandle>,
    host_status: String,
    host_connected_peer: Option<String>,
    host_restart_at: Option<Instant>,
    auth_prompt: Option<IncomingAuthPrompt>,
    emergency_stop_flag: Arc<AtomicBool>,

    // Client / Viewer state
    target_code: String,
    target_password: String,
    contact_label: String,
    client_handle: Option<PeerSessionHandle>,
    client_state: Option<String>,
    viewer_info: Option<ViewerSessionInfo>,
    stats: SessionStats,
    latest_frame: SharedLatestFrame,
    video_tex: Option<TextureHandle>,
    video_dims: (u32, u32),
    touch_start: Option<(Pos2, f64, f64, Instant)>,
    remote_mouse_down: bool,
    android_text: String,
    muted_audio: bool,

    // Viewport state
    zoom_override: Option<f32>,
    last_viewport_zoom: f32,
    hand_mode: bool,
    scroll_offset: Vec2,
    pending_segment: Option<usize>,
    last_frame_time: Instant,
    is_fullscreen: bool,
    display_count: usize,
    is_spanned: bool,
    saved_window_rect: Option<(Pos2, Vec2)>,
    last_monitor_check: Instant,
    last_perm_check: Instant,
    cached_perms: (bool, bool),

    // Notifications & file transfer
    file_status: Option<(String, Instant)>,
    toast: Option<(String, Instant)>,
    file_dialog_open: Arc<AtomicBool>,

    // Settings / Password / Update modals
    show_settings: bool,
    new_password: String,
    turn_url: String,
    turn_user: String,
    turn_pass: String,
    relays_text: String,
    update_url: String,
    available_update: Option<UpdateCandidate>,
    update_progress: Arc<StdMutex<Option<u8>>>,
    update_error: Arc<StdMutex<Option<String>>>,
    pending_update_rx: Option<std::sync::mpsc::Receiver<Result<UpdateCandidate, String>>>,
    update_check_manual: bool,
}

impl DirectDeskApp {
    pub fn new(cc: &eframe::CreationContext<'_>, rt: tokio::runtime::Handle) -> Self {
        install_system_fonts(&cc.egui_ctx);
        apply_directdesk_theme(&cc.egui_ctx);

        let config = load_or_init_config();
        let lang = resolve_language(config.language.as_deref());
        let fingerprint = config
            .identity
            .as_ref()
            .map(|id| compute_key_fingerprint(&id.pub_key_spki_b64))
            .unwrap_or_else(|| "--------".to_string());

        let (ui_tx, ui_rx) = mpsc::unbounded_channel();
        let emergency_stop_flag = Arc::new(AtomicBool::new(false));
        spawn_emergency_hotkey_listener(emergency_stop_flag.clone());

        let turn_url = config
            .turn_config
            .as_ref()
            .map(|t| t.urls.clone())
            .unwrap_or_default();
        let turn_user = config
            .turn_config
            .as_ref()
            .map(|t| t.username.clone())
            .unwrap_or_default();
        let turn_pass = config
            .turn_config
            .as_ref()
            .map(|t| t.credential.clone())
            .unwrap_or_default();
        let relays_text = if config.relays.is_empty() {
            DEFAULT_RELAYS.join("\n")
        } else {
            config.relays.join("\n")
        };
        let update_url = config.update_url.clone().unwrap_or_default();

        let mut app = Self {
            rt,
            config,
            lang,
            fingerprint,
            ui_tx,
            ui_rx,
            host_handle: None,
            host_status: String::new(),
            host_connected_peer: None,
            host_restart_at: None,
            auth_prompt: None,
            emergency_stop_flag,
            target_code: String::new(),
            target_password: String::new(),
            contact_label: String::new(),
            client_handle: None,
            client_state: None,
            viewer_info: None,
            stats: SessionStats::default(),
            latest_frame: Arc::new(StdMutex::new(LatestFrameSlot::default())),
            video_tex: None,
            video_dims: (0, 0),
            touch_start: None,
            remote_mouse_down: false,
            android_text: String::new(),
            muted_audio: false,
            zoom_override: None,
            last_viewport_zoom: 1.0,
            hand_mode: false,
            scroll_offset: Vec2::ZERO,
            pending_segment: None,
            last_frame_time: Instant::now(),
            is_fullscreen: false,
            display_count: enumerate_monitors().len(),
            is_spanned: false,
            saved_window_rect: None,
            last_monitor_check: Instant::now(),
            last_perm_check: Instant::now(),
            cached_perms: check_permissions(),
            file_status: None,
            toast: None,
            file_dialog_open: Arc::new(AtomicBool::new(false)),
            show_settings: false,
            new_password: String::new(),
            turn_url,
            turn_user,
            turn_pass,
            relays_text,
            update_url,
            available_update: None,
            update_progress: Arc::new(StdMutex::new(None)),
            update_error: Arc::new(StdMutex::new(None)),
            pending_update_rx: None,
            update_check_manual: false,
        };

        app.start_host_listener(&cc.egui_ctx);
        app.trigger_update_check(false);
        app
    }

    fn t(&self, key: &str) -> String {
        tr(&self.lang, key)
    }

    fn tv(&self, key: &str, vars: &[(&str, String)]) -> String {
        tr_vars(&self.lang, key, vars)
    }

    fn show_toast(&mut self, msg: String) {
        self.toast = Some((msg, Instant::now() + Duration::from_secs(4)));
    }

    fn reset_settings_draft(&mut self) {
        self.turn_url = self
            .config
            .turn_config
            .as_ref()
            .map(|t| t.urls.clone())
            .unwrap_or_default();
        self.turn_user = self
            .config
            .turn_config
            .as_ref()
            .map(|t| t.username.clone())
            .unwrap_or_default();
        self.turn_pass = self
            .config
            .turn_config
            .as_ref()
            .map(|t| t.credential.clone())
            .unwrap_or_default();
        self.relays_text = if self.config.relays.is_empty() {
            DEFAULT_RELAYS.join("\n")
        } else {
            self.config.relays.join("\n")
        };
        self.update_url = self.config.update_url.clone().unwrap_or_default();
    }

    fn build_session_config(&self) -> Option<SessionConfig> {
        let identity = self.config.identity.clone()?;
        let trusted_pub_keys: HashSet<String> = self
            .config
            .trusted_peers
            .iter()
            .map(|p| p.pub_key_spki_b64.clone())
            .collect();
        let relays = if self.config.relays.is_empty() {
            DEFAULT_RELAYS.iter().map(|s| (*s).to_string()).collect()
        } else {
            self.config.relays.clone()
        };
        Some(SessionConfig {
            my_device_id: self.config.device_id.clone(),
            my_device_name: self.config.device_name.clone(),
            lang: self.lang.clone(),
            identity,
            relays,
            turn_config: self.config.turn_config.clone(),
            password_record: self.config.password_record.clone(),
            trusted_pub_keys,
        })
    }

    fn start_host_listener(&mut self, ctx: &egui::Context) {
        if let Some(old) = self.host_handle.take() {
            old.close(None);
        }
        let Some(scfg) = self.build_session_config() else {
            return;
        };
        let _guard = self.rt.enter();
        match start_host_session(scfg, self.ui_tx.clone(), ctx.clone()) {
            Ok(h) => {
                self.host_handle = Some(h);
            }
            Err(e) => {
                self.host_status = format!("Error: {e}");
            }
        }
    }

    fn start_client_connect(&mut self, ctx: &egui::Context, override_code: Option<String>) {
        let raw = override_code.unwrap_or_else(|| self.target_code.clone());
        let code = normalize_device_id(&raw);
        if !is_valid_device_id(&code) {
            self.show_toast(self.t("toastInvalidCode"));
            return;
        }
        if code == self.config.device_id {
            self.show_toast(self.t("toastSelfConnect"));
            return;
        }
        let Some(scfg) = self.build_session_config() else {
            return;
        };
        if let Some(old) = self.client_handle.take() {
            old.close(None);
        }
        if let Ok(mut g) = self.latest_frame.lock() {
            g.latest = None;
        }
        self.video_tex = None;
        self.video_dims = (0, 0);
        self.viewer_info = None;
        self.touch_start = None;
        self.remote_mouse_down = false;
        self.stats = SessionStats::default();
        self.zoom_override = None;
        self.last_viewport_zoom = 1.0;
        self.pending_segment = None;
        self.scroll_offset = Vec2::ZERO;
        self.client_state = Some(self.t("stateSearching"));
        self.target_code = format_device_id(&code);

        let _guard = self.rt.enter();
        match start_client_session(
            scfg,
            code,
            self.target_password.clone(),
            self.config.stream_preset,
            self.muted_audio,
            self.latest_frame.clone(),
            self.ui_tx.clone(),
            ctx.clone(),
        ) {
            Ok(h) => {
                self.client_handle = Some(h);
            }
            Err(e) => {
                self.client_state = None;
                self.show_toast(format!("Connect error: {e}"));
            }
        }
    }

    fn trigger_update_check(&mut self, manual: bool) {
        self.update_check_manual = manual;
        if manual {
            self.show_toast(self.t("updateChecking"));
        }
        let custom = self.update_url.trim().to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        self.pending_update_rx = Some(rx);
        std::thread::spawn(move || {
            if !manual {
                std::thread::sleep(Duration::from_secs(2));
            }
            let res = check_for_updates(if custom.is_empty() { None } else { Some(&custom) });
            let _ = tx.send(res);
        });
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| {
            i.modifiers.ctrl && i.modifiers.alt && i.modifiers.shift && i.key_pressed(Key::Escape)
        }) {
            self.emergency_stop_flag.store(true, Ordering::SeqCst);
        }
        if self.emergency_stop_flag.swap(false, Ordering::SeqCst) {
            if let Some(h) = self.host_handle.take() {
                h.close(Some("Ctrl+Alt+Shift+Esc".to_string()));
            }
            self.host_connected_peer = None;
            self.show_toast(self.t("toastEmergencyStop"));
            self.host_restart_at = Some(Instant::now() + Duration::from_millis(800));
        }

        if let Some(at) = self.host_restart_at {
            if Instant::now() >= at {
                self.host_restart_at = None;
                self.start_host_listener(ctx);
            }
        }

        if self.last_monitor_check.elapsed() > Duration::from_secs(3) {
            self.last_monitor_check = Instant::now();
            self.display_count = enumerate_monitors().len();
            if self.display_count < 2 {
                self.is_spanned = false;
            }
        }
        if self.last_perm_check.elapsed() > Duration::from_secs(2) {
            self.last_perm_check = Instant::now();
            self.cached_perms = check_permissions();
        }

        if let Some((_, exp)) = &self.toast {
            if Instant::now() >= *exp {
                self.toast = None;
            }
        }
        if let Some((_, exp)) = &self.file_status {
            if Instant::now() >= *exp {
                self.file_status = None;
            }
        }

        if let Some(rx) = self.pending_update_rx.take() {
            match rx.try_recv() {
                Ok(res) => match res {
                    Ok(cand) => {
                        if cand.available {
                            self.show_settings = false;
                            self.available_update = Some(cand);
                        } else if self.update_check_manual && !cand.silent_error {
                            self.show_toast(self.tv(
                                "updateUpToDate",
                                &[("version", cand.current_version)],
                            ));
                        }
                    }
                    Err(e) => {
                        if self.update_check_manual {
                            self.show_toast(self.tv("updateError", &[("err", e)]));
                        }
                    }
                },
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.pending_update_rx = Some(rx);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }
        }

        let err_opt = self.update_error.lock().ok().and_then(|mut g| g.take());
        if let Some(err) = err_opt {
            if let Ok(mut p) = self.update_progress.lock() {
                *p = None;
            }
            self.show_toast(self.tv("updateError", &[("err", err)]));
        }

        while let Ok(ev) = self.ui_rx.try_recv() {
            match ev {
                UiEvent::HostState(s) => self.host_status = s,
                UiEvent::HostWarning(msg) => self.show_toast(msg),
                UiEvent::HostAuthPrompt(p) => self.auth_prompt = Some(p),
                UiEvent::HostTrustPeerAdded(peer) => {
                    self.config
                        .trusted_peers
                        .retain(|p| p.pub_key_spki_b64 != peer.pub_key_spki_b64);
                    self.config.trusted_peers.push(peer);
                    let _ = save_config(&self.config);
                }
                UiEvent::HostAuthenticated { peer_name } => {
                    self.host_connected_peer = Some(peer_name);
                }
                UiEvent::HostClosed => {
                    self.host_connected_peer = None;
                    self.auth_prompt = None;
                    self.host_restart_at = Some(Instant::now() + Duration::from_millis(800));
                }
                UiEvent::ClientState(s) => {
                    self.client_state = Some(s);
                }
                UiEvent::ClientAuthenticated {
                    platform,
                    device_name,
                    screens,
                } => {
                    let code = normalize_device_id(&self.target_code);
                    let label = if !self.contact_label.trim().is_empty() {
                        self.contact_label.trim().to_string()
                    } else if let Some(dn) = &device_name {
                        dn.clone()
                    } else {
                        format_device_id(&code)
                    };
                    let selected_screen_idx = screens
                        .iter()
                        .position(|s| s.is_primary)
                        .unwrap_or(0);
                    self.viewer_info = Some(ViewerSessionInfo {
                        platform,
                        device_name: label.clone(),
                        screens,
                        selected_screen_idx,
                    });
                    self.config.contacts.retain(|c| c.device_id != code);
                    self.config.contacts.insert(
                        0,
                        SavedContact {
                            device_id: code,
                            label,
                            platform: Some(platform),
                            last_seen_at: Some(now_ms()),
                        },
                    );
                    self.config.contacts.truncate(15);
                    let _ = save_config(&self.config);
                }
                UiEvent::ClientAuthFailed(reason) => {
                    self.show_toast(reason);
                    self.client_state = None;
                    self.viewer_info = None;
                    self.touch_start = None;
                    self.remote_mouse_down = false;
                }
                UiEvent::ClientStats(st) => {
                    self.stats = st;
                }
                UiEvent::ClientClosed(reason) => {
                    if self.is_fullscreen {
                        self.is_fullscreen = false;
                        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
                    }
                    if let Ok(mut g) = self.latest_frame.lock() {
                        g.latest = None;
                    }
                    self.viewer_info = None;
                    self.touch_start = None;
                    self.remote_mouse_down = false;
                    self.client_state = None;
                    self.client_handle = None;
                    self.video_tex = None;
                    self.video_dims = (0, 0);
                    self.zoom_override = None;
                    self.last_viewport_zoom = 1.0;
                    self.pending_segment = None;
                    self.scroll_offset = Vec2::ZERO;
                    self.hand_mode = false;
                    if let Some(r) = reason {
                        self.show_toast(r);
                    }
                }
                UiEvent::ClipboardReceived(_) => {
                    self.show_toast(self.t("toastClipboardSynced"));
                }
                UiEvent::FileProgress {
                    name,
                    sending,
                    progress,
                    saved_path,
                } => {
                    let msg = if let Some(path) = saved_path {
                        self.tv("fileSaved", &[("path", path)])
                    } else {
                        let pct = (progress * 100.0).round() as u32;
                        let dir = if sending {
                            self.t("fileSending")
                        } else {
                            self.t("fileReceiving")
                        };
                        format!("{dir} {name}: {pct}%")
                    };
                    self.file_status = Some((msg, Instant::now() + Duration::from_secs(5)));
                }
            }
        }

        // Upload newest decoded RGBA frame to GPU texture (single-slot, zero lag, recycled buffer)
        if self.viewer_info.is_some() {
            let next_frame = self
                .latest_frame
                .lock()
                .ok()
                .and_then(|mut g| g.latest.take());
            if let Some(frame) = next_frame {
                self.video_dims = (frame.width, frame.height);
                // All pixels have alpha = 255, so premultiplied upload skips per-pixel alpha math
                let img = ColorImage::from_rgba_premultiplied(
                    [frame.width as usize, frame.height as usize],
                    &frame.rgba,
                );
                if let Some(tex) = &mut self.video_tex {
                    tex.set(img, TextureOptions::LINEAR);
                } else {
                    self.video_tex =
                        Some(ctx.load_texture("remote_screen", img, TextureOptions::LINEAR));
                }
                if let Ok(mut g) = self.latest_frame.lock() {
                    if g.recycle.is_none() {
                        g.recycle = Some(frame.rgba);
                    }
                }
            }
        }
    }

    fn toggle_span_monitors(&mut self, ctx: &egui::Context) {
        if self.display_count < 2 {
            self.is_spanned = false;
            return;
        }
        if !self.is_spanned {
            if self.is_fullscreen {
                self.is_fullscreen = false;
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
            }
            let rect = ctx.input(|i| i.viewport().outer_rect);
            if let Some(r) = rect {
                self.saved_window_rect = Some((r.min, r.size()));
            }
            if let Some((x, y, w, h)) = compute_span_bounds() {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(x as f32, y as f32)));
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(w as f32, h as f32)));
                self.is_spanned = true;
            }
        } else {
            if let Some((pos, size)) = self.saved_window_rect {
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos));
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
            }
            self.is_spanned = false;
        }
    }

    fn render_viewer(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let dt_sec = (now - self.last_frame_time).as_secs_f32().clamp(0.001, 0.05);
        self.last_frame_time = now;

        let remote_platform = self.viewer_info.as_ref().map(|v| v.platform);
        let is_android = remote_platform.map(|p| p.is_android()).unwrap_or(false);
        let show_cmd_swap = remote_platform
            .map(|rp| !rp.is_android() && (current_platform().is_macos() != rp.is_macos()))
            .unwrap_or(false);
        let swap_cmd_ctrl = show_cmd_swap && self.config.swap_cmd_ctrl.unwrap_or(true);
        let segment_count = detect_ultrawide_segments(self.video_dims.0, self.video_dims.1);

        // Top toolbar
        egui::TopBottomPanel::top("viewer_toolbar")
            .frame(
                Frame::none()
                    .fill(SURFACE)
                    .inner_margin(egui::Margin::symmetric(12.0, 8.0))
                    .stroke(Stroke::new(1.0_f32, BORDER)),
            )
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);

                    pill_badge(ui, &self.t("pillEncrypted"), GREEN);

                    let peer_title = self
                        .viewer_info
                        .as_ref()
                        .map(|v| v.device_name.clone())
                        .unwrap_or_else(|| format_device_id(&self.target_code));
                    ui.label(RichText::new(peer_title).strong().color(TEXT_MAIN));

                    if self.viewer_info.is_some() {
                        let res_txt = if self.video_dims.0 > 0 {
                            format!("{}x{} • ", self.video_dims.0, self.video_dims.1)
                        } else {
                            String::new()
                        };
                        ui.label(
                            RichText::new(format!(
                                "{}{} FPS • {} kbps",
                                res_txt, self.stats.fps, self.stats.bitrate_kbps
                            ))
                            .color(TEXT_MUTED)
                            .size(12.0),
                        );
                    }

                    if let Some((fs_msg, _)) = &self.file_status {
                        pill_badge(ui, fs_msg, AMBER);
                    }

                    ui.separator();

                    // Remote screen selector
                    if let Some(vinfo) = &mut self.viewer_info {
                        if vinfo.screens.len() > 1 {
                            let sel_name = vinfo
                                .screens
                                .get(vinfo.selected_screen_idx)
                                .map(|s| s.name.clone())
                                .unwrap_or_default();
                            let mut changed_id: Option<String> = None;
                            egui::ComboBox::from_id_salt("remote_screen_sel")
                                .selected_text(sel_name)
                                .show_ui(ui, |ui| {
                                    for (idx, s) in vinfo.screens.iter().enumerate() {
                                        if ui
                                            .selectable_value(
                                                &mut vinfo.selected_screen_idx,
                                                idx,
                                                &s.name,
                                            )
                                            .clicked()
                                        {
                                            changed_id = Some(s.id.clone());
                                        }
                                    }
                                });
                            if let Some(sid) = changed_id {
                                if let Some(h) = &self.client_handle {
                                    h.send_control(ControlPacket::SelectScreen { screen_id: sid });
                                }
                            }
                        }
                    }

                    if self.viewer_info.is_some() {
                        // Stream resolution preset selector (live)
                        let prev_preset = self.config.stream_preset;
                        egui::ComboBox::from_id_salt("live_preset")
                            .width(96.0)
                            .selected_text(preset_label(&self.lang, self.config.stream_preset))
                            .show_ui(ui, |ui| {
                                for p in StreamResolutionPreset::ALL {
                                    ui.selectable_value(
                                        &mut self.config.stream_preset,
                                        p,
                                        preset_label(&self.lang, p),
                                    );
                                }
                            });
                        if self.config.stream_preset != prev_preset {
                            let _ = save_config(&self.config);
                            if let Some(h) = &self.client_handle {
                                h.send_stream_config(self.config.stream_preset, 60);
                            }
                        }

                        // Viewport Mode buttons: Fit | Fit Height | 1:1 | Smart
                        for (mode, key) in [
                            (ViewportMode::Fit, "viewFit"),
                            (ViewportMode::FitHeight, "viewFitHeight"),
                            (ViewportMode::Actual, "viewActual"),
                            (ViewportMode::Smart, "viewSmart"),
                        ] {
                            let active = self.config.viewport_mode == mode;
                            if styled_small_button(ui, &self.t(key), active, false).clicked() {
                                self.config.viewport_mode = mode;
                                self.zoom_override = match mode {
                                    ViewportMode::Actual => Some(1.0),
                                    _ => None,
                                };
                                if mode == ViewportMode::Fit {
                                    self.hand_mode = false;
                                }
                                let _ = save_config(&self.config);
                            }
                        }

                        // Smart style toggle when Smart mode active
                        if self.config.viewport_mode == ViewportMode::Smart {
                            let prev_style = self.config.smart_style;
                            let lbl_edge = self.t("smartEdgePan");
                            let lbl_prop = self.t("smartProportional");
                            egui::ComboBox::from_id_salt("smart_style_sel")
                                .width(120.0)
                                .selected_text(match self.config.smart_style {
                                    SmartFollowStyle::EdgePan => lbl_edge.as_str(),
                                    SmartFollowStyle::Proportional => lbl_prop.as_str(),
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.config.smart_style,
                                        SmartFollowStyle::EdgePan,
                                        &lbl_edge,
                                    );
                                    ui.selectable_value(
                                        &mut self.config.smart_style,
                                        SmartFollowStyle::Proportional,
                                        &lbl_prop,
                                    );
                                });
                            if self.config.smart_style != prev_style {
                                let _ = save_config(&self.config);
                            }
                        }

                        // Zoom - % +
                        let cur_zoom = self.zoom_override.unwrap_or(self.last_viewport_zoom);
                        if styled_small_button(ui, " - ", false, false).clicked() {
                            self.adjust_zoom(-0.15, cur_zoom);
                        }
                        ui.label(
                            RichText::new(format!("{}%", (cur_zoom * 100.0).round() as i32))
                                .color(TEXT_MUTED)
                                .size(12.0),
                        );
                        if styled_small_button(ui, " + ", false, false).clicked() {
                            self.adjust_zoom(0.15, cur_zoom);
                        }

                        // Hand-Pan button
                        let pan_resp = styled_small_button(
                            ui,
                            &format!("✋ {}", self.t("btnHandPan")),
                            self.hand_mode,
                            false,
                        )
                        .on_hover_text(self.t("handPanHint"));
                        if pan_resp.clicked() {
                            self.hand_mode = !self.hand_mode;
                        }

                        // Surround segment quick jumps (1/3, 2/3, 3/3)
                        if segment_count >= 2 {
                            for idx in 0..segment_count {
                                let title = self.tv(
                                    "surroundSegmentTitle",
                                    &[
                                        ("index", (idx + 1).to_string()),
                                        ("total", segment_count.to_string()),
                                    ],
                                );
                                if styled_small_button(
                                    ui,
                                    &format!("{}/{}", idx + 1, segment_count),
                                    false,
                                    false,
                                )
                                .on_hover_text(title)
                                .clicked()
                                {
                                    if self.config.viewport_mode == ViewportMode::Fit {
                                        self.config.viewport_mode = ViewportMode::FitHeight;
                                        self.zoom_override = None;
                                    }
                                    self.pending_segment = Some(idx);
                                }
                            }
                        }

                        // Span N monitors button
                        if self.display_count > 1 {
                            let label = if self.is_spanned {
                                self.t("btnUnspanMonitors")
                            } else {
                                self.tv(
                                    "btnSpanMonitors",
                                    &[("count", self.display_count.to_string())],
                                )
                            };
                            if styled_small_button(ui, &label, self.is_spanned, false).clicked() {
                                self.toggle_span_monitors(ctx);
                            }
                        }
                    }

                    let sound_lbl = if self.muted_audio {
                        format!("🔇 {}", self.t("btnSoundOff"))
                    } else {
                        format!("🔊 {}", self.t("btnSoundOn"))
                    };
                    if styled_small_button(ui, &sound_lbl, !self.muted_audio, false).clicked() {
                        self.muted_audio = !self.muted_audio;
                        if let Some(h) = &self.client_handle {
                            h.set_muted(self.muted_audio);
                        }
                    }

                    if show_cmd_swap
                        && styled_small_button(ui, &self.t("btnSwapCmdCtrl"), swap_cmd_ctrl, false)
                            .clicked()
                    {
                        self.config.swap_cmd_ctrl = Some(!swap_cmd_ctrl);
                        let _ = save_config(&self.config);
                    }

                    if styled_small_button(ui, &self.t("btnSendClipboard"), false, false).clicked()
                    {
                        if let Some(txt) = read_clipboard_text() {
                            if !txt.is_empty() {
                                if let Some(h) = &self.client_handle {
                                    h.send_control(ControlPacket::ClipboardSync { text: txt });
                                    self.show_toast(self.t("toastClipboardSent"));
                                }
                            }
                        }
                    }

                    if styled_small_button(ui, &self.t("btnSendFile"), false, false).clicked() {
                        if let Some(h) = self.client_handle.clone() {
                            if self
                                .file_dialog_open
                                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                                .is_ok()
                            {
                                let open_flag = self.file_dialog_open.clone();
                                std::thread::spawn(move || {
                                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                                        move || {
                                            if let Some(path) = rfd::FileDialog::new().pick_file() {
                                                if let Ok(bytes) = std::fs::read(&path) {
                                                    let name = path
                                                        .file_name()
                                                        .and_then(|s| s.to_str())
                                                        .unwrap_or("file.bin")
                                                        .to_string();
                                                    h.send_file(name, bytes);
                                                }
                                            }
                                        },
                                    ));
                                    open_flag.store(false, Ordering::SeqCst);
                                });
                            }
                        }
                    }

                    if styled_small_button(ui, &self.t("btnFullscreen"), self.is_fullscreen, false)
                        .clicked()
                    {
                        self.is_fullscreen = !self.is_fullscreen;
                        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.is_fullscreen));
                    }

                    if styled_small_button(ui, &self.t("btnDisconnect"), false, true).clicked() {
                        if self.is_fullscreen {
                            self.is_fullscreen = false;
                            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
                        }
                        if let Some(h) = self.client_handle.take() {
                            h.close(Some(self.t("btnDisconnect")));
                        }
                        if let Ok(mut g) = self.latest_frame.lock() {
                            g.latest = None;
                        }
                        self.video_tex = None;
                        self.video_dims = (0, 0);
                        self.zoom_override = None;
                        self.last_viewport_zoom = 1.0;
                        self.pending_segment = None;
                        self.scroll_offset = Vec2::ZERO;
                        self.hand_mode = false;
                        self.viewer_info = None;
                        self.touch_start = None;
                        self.remote_mouse_down = false;
                        self.client_state = None;
                    }
                });
            });

        // Android TV bottom navigation bar
        if is_android {
            egui::TopBottomPanel::bottom("android_bar")
                .frame(
                    Frame::none()
                        .fill(SURFACE)
                        .inner_margin(egui::Margin::symmetric(12.0, 8.0))
                        .stroke(Stroke::new(1.0_f32, BORDER)),
                )
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let nav_buttons = [
                            (self.t("navBack"), AndroidNavAction::Back, false),
                            (self.t("navHome"), AndroidNavAction::Home, false),
                            (self.t("navRecents"), AndroidNavAction::Recents, false),
                            (self.t("navNotifications"), AndroidNavAction::Notifications, false),
                            ("←".to_string(), AndroidNavAction::DpadLeft, false),
                            ("↑".to_string(), AndroidNavAction::DpadUp, false),
                            ("OK".to_string(), AndroidNavAction::DpadCenter, true),
                            ("↓".to_string(), AndroidNavAction::DpadDown, false),
                            ("→".to_string(), AndroidNavAction::DpadRight, false),
                        ];
                        for (lbl, act, prim) in nav_buttons {
                            if styled_small_button(ui, &lbl, prim, false).clicked() {
                                if let Some(h) = &self.client_handle {
                                    h.send_control(ControlPacket::AndroidNav { action: act });
                                }
                            }
                        }
                        if styled_small_button(ui, "⌫", false, false).clicked() {
                            if let Some(h) = &self.client_handle {
                                h.send_control(ControlPacket::KeyEvent {
                                    code: "Backspace".to_string(),
                                    key: String::new(),
                                    down: true,
                                    ctrl: false,
                                    alt: false,
                                    shift: false,
                                    meta: false,
                                });
                            }
                        }
                        for (lbl, act) in [
                            ("Vol-", AndroidNavAction::VolDown),
                            ("Vol+", AndroidNavAction::VolUp),
                        ] {
                            if styled_small_button(ui, lbl, false, false).clicked() {
                                if let Some(h) = &self.client_handle {
                                    h.send_control(ControlPacket::AndroidNav { action: act });
                                }
                            }
                        }
                        ui.separator();
                        let android_hint = self.t("androidTextPlaceholder");
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.android_text)
                                .desired_width(200.0)
                                .hint_text(android_hint),
                        );
                        let enter =
                            resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        if (enter
                            || styled_small_button(ui, &self.t("btnSend"), true, false).clicked())
                            && !self.android_text.is_empty()
                        {
                            let txt = std::mem::take(&mut self.android_text);
                            if let Some(h) = &self.client_handle {
                                h.send_control(ControlPacket::TextInput { text: txt });
                            }
                        }
                    });
                });
        }

        // Main remote video canvas with scrollbars, drag-pan & Smart Screen
        egui::CentralPanel::default()
            .frame(Frame::none().fill(Color32::from_rgb(5, 8, 17)))
            .show(ctx, |ui| {
                let stage_rect = ui.available_rect_before_wrap();
                let stage_w = stage_rect.width().max(1.0);
                let stage_h = stage_rect.height().max(1.0);

                if self.viewer_info.is_none() || self.video_tex.is_none() {
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            let status = self
                                .client_state
                                .clone()
                                .unwrap_or_else(|| self.t("stateSearching"));
                            ui.heading(RichText::new(status).color(TEXT_MAIN));
                            ui.add_space(6.0);
                            ui.label(RichText::new(self.t("connectingSubtext")).color(TEXT_MUTED));
                            ui.add_space(12.0);
                            ui.horizontal_wrapped(|ui| {
                                if styled_small_button(ui, &self.t("btnCopyLog"), false, false)
                                    .clicked()
                                {
                                    let log = crate::diag_log::read_recent_log(32 * 1024);
                                    write_clipboard_text(&log);
                                    self.show_toast(self.t("toastLogCopied"));
                                }
                                if styled_small_button(
                                    ui,
                                    &self.t("btnOpenLogFolder"),
                                    false,
                                    false,
                                )
                                .clicked()
                                {
                                    crate::diag_log::open_log_folder();
                                }
                            });
                        });
                    });
                    return;
                }

                let geom = compute_viewport_geometry(
                    self.config.viewport_mode,
                    self.video_dims.0,
                    self.video_dims.1,
                    stage_w,
                    stage_h,
                    self.zoom_override,
                );
                self.last_viewport_zoom = geom.zoom;

                // Apply deferred Surround segment jump
                if let Some(seg_idx) = self.pending_segment.take() {
                    if segment_count >= 2 && geom.scrollable {
                        self.scroll_offset.x = compute_segment_scroll_left(
                            seg_idx,
                            segment_count,
                            geom.width,
                            stage_w,
                        );
                    }
                }

                // Smart Screen (Edge-Pan / Proportional) scroll update
                let pointer_pos = ui.input(|i| i.pointer.hover_pos());
                let space_held = ui.input(|i| i.key_down(Key::Space));
                let middle_down = ui.input(|i| i.pointer.button_down(PointerButton::Middle));
                let left_down = ui.input(|i| i.pointer.button_down(PointerButton::Primary));
                let is_dragging_pan = geom.scrollable
                    && (middle_down || ((self.hand_mode || space_held) && left_down));

                if self.config.viewport_mode == ViewportMode::Smart
                    && geom.scrollable
                    && !is_dragging_pan
                {
                    if let Some(pos) = pointer_pos {
                        if stage_rect.contains(pos) {
                            let rx = clamp_f32((pos.x - stage_rect.left()) / stage_w, 0.0, 1.0);
                            let ry = clamp_f32((pos.y - stage_rect.top()) / stage_h, 0.0, 1.0);
                            match self.config.smart_style {
                                SmartFollowStyle::EdgePan => {
                                    let vx = compute_edge_pan_velocity(rx, DEFAULT_EDGE_DEADZONE);
                                    let vy = compute_edge_pan_velocity(ry, DEFAULT_EDGE_DEADZONE);
                                    let speed = 1450.0;
                                    if vx != 0.0 || vy != 0.0 {
                                        self.scroll_offset.x = clamp_f32(
                                            self.scroll_offset.x + vx * speed * dt_sec,
                                            0.0,
                                            geom.max_scroll_x,
                                        );
                                        self.scroll_offset.y = clamp_f32(
                                            self.scroll_offset.y + vy * speed * dt_sec,
                                            0.0,
                                            geom.max_scroll_y,
                                        );
                                        ctx.request_repaint();
                                    }
                                }
                                SmartFollowStyle::Proportional => {
                                    let tx =
                                        compute_proportional_scroll(rx, geom.max_scroll_x, 0.05);
                                    let ty =
                                        compute_proportional_scroll(ry, geom.max_scroll_y, 0.05);
                                    let alpha = (dt_sec * 12.0).min(1.0);
                                    self.scroll_offset.x += (tx - self.scroll_offset.x) * alpha;
                                    self.scroll_offset.y += (ty - self.scroll_offset.y) * alpha;
                                    if (tx - self.scroll_offset.x).abs() > 0.5
                                        || (ty - self.scroll_offset.y).abs() > 0.5
                                    {
                                        ctx.request_repaint();
                                    }
                                }
                            }
                        }
                    }
                }

                // Clamp scroll offset to valid bounds
                self.scroll_offset.x = clamp_f32(self.scroll_offset.x, 0.0, geom.max_scroll_x);
                self.scroll_offset.y = clamp_f32(self.scroll_offset.y, 0.0, geom.max_scroll_y);

                let tex_id = self.video_tex.as_ref().unwrap().id();
                let mut scroll_area = ScrollArea::both()
                    .drag_to_scroll(false)
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(if self.config.viewport_mode == ViewportMode::Fit {
                        egui::scroll_area::ScrollBarVisibility::AlwaysHidden
                    } else {
                        egui::scroll_area::ScrollBarVisibility::AlwaysVisible
                    })
                    .scroll_offset(self.scroll_offset);
                if self.config.viewport_mode == ViewportMode::Fit {
                    scroll_area = scroll_area.enable_scrolling(false);
                }

                let mut captured_img_rect: Option<Rect> = None;
                let mut img_hovered = false;
                let mut img_drag_delta = Vec2::ZERO;

                let out = scroll_area.show(ui, |ui| {
                    let content_w = geom.width.max(stage_w);
                    let content_h = geom.height.max(stage_h);
                    let (outer_rect, _) =
                        ui.allocate_exact_size(Vec2::new(content_w, content_h), Sense::hover());

                    // Center image when smaller than stage
                    let off_x = ((content_w - geom.width) * 0.5).max(0.0);
                    let off_y = ((content_h - geom.height) * 0.5).max(0.0);
                    let img_rect = Rect::from_min_size(
                        outer_rect.min + Vec2::new(off_x, off_y),
                        Vec2::new(geom.width, geom.height),
                    );
                    captured_img_rect = Some(img_rect);

                    let resp = ui.allocate_rect(img_rect, Sense::click_and_drag());
                    img_hovered = resp.hovered();
                    img_drag_delta = resp.drag_delta();

                    ui.painter().image(
                        tex_id,
                        img_rect,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );

                    if geom.scrollable && (self.hand_mode || space_held) {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    } else if img_hovered {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
                    }
                });

                self.scroll_offset = out.state.offset;

                // Drag-pan canvas via Hand tool / Middle mouse / Space+Drag
                if is_dragging_pan && img_drag_delta != Vec2::ZERO {
                    self.scroll_offset.x = clamp_f32(
                        self.scroll_offset.x - img_drag_delta.x,
                        0.0,
                        geom.max_scroll_x,
                    );
                    self.scroll_offset.y = clamp_f32(
                        self.scroll_offset.y - img_drag_delta.y,
                        0.0,
                        geom.max_scroll_y,
                    );
                    return;
                }

                // Forward pointer & keyboard input when viewer is active
                if let (Some(img_rect), Some(h)) = (captured_img_rect, self.client_handle.clone()) {
                    let norm_of = |p: Pos2| -> (f64, f64) {
                        let x = ((p.x - img_rect.left()) / img_rect.width().max(1.0))
                            .clamp(0.0, 1.0) as f64;
                        let y = ((p.y - img_rect.top()) / img_rect.height().max(1.0))
                            .clamp(0.0, 1.0) as f64;
                        (x, y)
                    };

                    let events = ui.input(|i| i.events.clone());
                    let mods = ui.input(|i| i.modifiers);

                    if !self.hand_mode
                        && (img_hovered
                            || self.touch_start.is_some()
                            || (!is_android && self.remote_mouse_down))
                    {
                        for ev in &events {
                            match ev {
                                egui::Event::PointerMoved(p) => {
                                    if !img_hovered {
                                        continue;
                                    }
                                    if !is_android {
                                        let (x_norm, y_norm) = norm_of(*p);
                                        h.send_control(ControlPacket::MouseMove {
                                            x_norm,
                                            y_norm,
                                            screen_id: None,
                                        });
                                    }
                                }
                                egui::Event::PointerButton {
                                    pos,
                                    button,
                                    pressed,
                                    ..
                                } => {
                                    let pos = *pos;
                                    let button = *button;
                                    let pressed = *pressed;
                                    if button == PointerButton::Middle && geom.scrollable {
                                        continue;
                                    }
                                    if space_held && button == PointerButton::Primary && geom.scrollable {
                                        continue;
                                    }
                                    let (x_norm, y_norm) = norm_of(pos);
                                    if is_android {
                                        if button != PointerButton::Primary {
                                            continue;
                                        }
                                        if pressed {
                                            if img_hovered && img_rect.contains(pos) {
                                                self.touch_start =
                                                    Some((pos, x_norm, y_norm, Instant::now()));
                                            }
                                        } else if let Some((start_pos, sx, sy, ts)) =
                                            self.touch_start.take()
                                        {
                                            let pkt = classify_android_gesture(
                                                start_pos,
                                                pos,
                                                sx,
                                                sy,
                                                x_norm,
                                                y_norm,
                                                ts.elapsed().as_millis() as u64,
                                            );
                                            h.send_control(pkt);
                                        }
                                    } else if (pressed && img_hovered && img_rect.contains(pos))
                                        || (!pressed && (img_hovered || self.remote_mouse_down))
                                    {
                                        if button == PointerButton::Primary {
                                            self.remote_mouse_down = pressed;
                                        }
                                        let btn_str = match button {
                                            PointerButton::Secondary => "right",
                                            PointerButton::Middle => "middle",
                                            _ => "left",
                                        };
                                        h.send_control(ControlPacket::MouseButton {
                                            button: btn_str.to_string(),
                                            down: pressed,
                                            x_norm,
                                            y_norm,
                                        });
                                    }
                                }
                                egui::Event::MouseWheel { delta, .. } => {
                                    if !img_hovered {
                                        continue;
                                    }
                                    if mods.ctrl {
                                        self.adjust_zoom(
                                            if delta.y > 0.0 { 0.15 } else { -0.15 },
                                            geom.zoom,
                                        );
                                    } else if is_android {
                                        let dy = if delta.y < 0.0 { -0.22 } else { 0.22 };
                                        h.send_control(ControlPacket::TouchGesture {
                                            action: "swipe".to_string(),
                                            points: vec![
                                                TouchPoint {
                                                    x_norm: 0.5,
                                                    y_norm: 0.5 - dy,
                                                },
                                                TouchPoint {
                                                    x_norm: 0.5,
                                                    y_norm: 0.5 + dy,
                                                },
                                            ],
                                            duration_ms: 220,
                                        });
                                    } else {
                                        h.send_control(ControlPacket::MouseWheel {
                                            delta_x: -delta.x as f64 * 4.0,
                                            delta_y: -delta.y as f64 * 4.0,
                                        });
                                    }
                                }
                                _ => {}
                            }
                        }
                    }

                    // Keyboard forwarding works even if the mouse moves off the video onto a margin/toolbar,
                    // as long as no local text box or modal dialog has focus.
                    if !ctx.wants_keyboard_input()
                        && !self.show_settings
                        && self.auth_prompt.is_none()
                        && self.available_update.is_none()
                    {
                        let is_linux_host = self
                            .viewer_info
                            .as_ref()
                            .map(|v| v.platform == PlatformKind::Linux)
                            .unwrap_or(false);
                        let (chord_ctrl, chord_meta) = if swap_cmd_ctrl {
                            (false, true)
                        } else {
                            (true, false)
                        };
                        let clip_presence = detect_clipboard_events(&events);

                        for ev in &events {
                            match ev {
                                egui::Event::Copy => {
                                    if !is_android {
                                        for down in [true, false] {
                                            h.send_control(ControlPacket::KeyEvent {
                                                code: "KeyC".to_string(),
                                                key: String::new(),
                                                down,
                                                ctrl: chord_ctrl,
                                                alt: false,
                                                shift: false,
                                                meta: chord_meta,
                                            });
                                        }
                                    }
                                }
                                egui::Event::Cut => {
                                    if !is_android {
                                        for down in [true, false] {
                                            h.send_control(ControlPacket::KeyEvent {
                                                code: "KeyX".to_string(),
                                                key: String::new(),
                                                down,
                                                ctrl: chord_ctrl,
                                                alt: false,
                                                shift: false,
                                                meta: chord_meta,
                                            });
                                        }
                                    }
                                }
                                egui::Event::Paste(text) => {
                                    if !is_android && !text.is_empty() {
                                        h.send_control(ControlPacket::ClipboardSync {
                                            text: text.clone(),
                                        });
                                        for down in [true, false] {
                                            h.send_control(ControlPacket::KeyEvent {
                                                code: "KeyV".to_string(),
                                                key: String::new(),
                                                down,
                                                ctrl: chord_ctrl,
                                                alt: false,
                                                shift: false,
                                                meta: chord_meta,
                                            });
                                        }
                                    } else if is_android && !text.is_empty() {
                                        h.send_control(ControlPacket::ClipboardSync {
                                            text: text.clone(),
                                        });
                                        h.send_control(ControlPacket::TextInput {
                                            text: text.clone(),
                                        });
                                    }
                                }
                                egui::Event::Text(txt) => {
                                    if !is_linux_host
                                        && !mods.ctrl
                                        && !mods.alt
                                        && !mods.mac_cmd
                                        && !txt.is_empty()
                                    {
                                        h.send_control(ControlPacket::TextInput {
                                            text: txt.clone(),
                                        });
                                    }
                                }
                                egui::Event::Key {
                                    key,
                                    physical_key,
                                    pressed,
                                    modifiers,
                                    ..
                                } => {
                                    let key = *key;
                                    let pressed = *pressed;
                                    let effective_key = physical_key.unwrap_or(key);
                                    if !is_android
                                        && should_skip_duplicate_clipboard_key(
                                            clip_presence,
                                            key,
                                            *physical_key,
                                            pressed,
                                            *modifiers,
                                        )
                                    {
                                        continue;
                                    }
                                    if is_android {
                                        if !pressed {
                                            continue;
                                        }
                                        if key == Key::Backspace {
                                            h.send_control(ControlPacket::KeyEvent {
                                                code: "Backspace".to_string(),
                                                key: String::new(),
                                                down: true,
                                                ctrl: modifiers.ctrl || modifiers.mac_cmd,
                                                alt: modifiers.alt,
                                                shift: modifiers.shift,
                                                meta: false,
                                            });
                                        } else if key == Key::Delete {
                                            h.send_control(ControlPacket::KeyEvent {
                                                code: "Delete".to_string(),
                                                key: String::new(),
                                                down: true,
                                                ctrl: modifiers.ctrl || modifiers.mac_cmd,
                                                alt: modifiers.alt,
                                                shift: modifiers.shift,
                                                meta: false,
                                            });
                                        } else if let Some(act) = egui_key_to_android_nav(key) {
                                            h.send_control(ControlPacket::AndroidNav {
                                                action: act,
                                            });
                                        }
                                    } else if is_linux_host {
                                        // Linux Wayland/X11 hosts use physical evdev scancodes via NotifyKeyboardKeycode / XTest,
                                        // which work reliably across all layouts and apps (unlike NotifyKeyboardKeysym).
                                        if let Some(code) = egui_key_to_dom_code(effective_key) {
                                            let (send_ctrl, send_meta) = if swap_cmd_ctrl {
                                                (modifiers.mac_cmd, modifiers.ctrl)
                                            } else {
                                                (modifiers.ctrl, modifiers.mac_cmd)
                                            };
                                            h.send_control(ControlPacket::KeyEvent {
                                                code: code.to_string(),
                                                key: String::new(),
                                                down: pressed,
                                                ctrl: send_ctrl,
                                                alt: modifiers.alt,
                                                shift: modifiers.shift,
                                                meta: send_meta,
                                            });
                                        }
                                    } else {
                                        let is_chord =
                                            modifiers.ctrl || modifiers.alt || modifiers.mac_cmd;
                                        let is_special = !is_printable_egui_key(key);
                                        if is_chord || is_special {
                                            let lookup_key =
                                                if is_chord { effective_key } else { key };
                                            if let Some(code) = egui_key_to_dom_code(lookup_key) {
                                                let (send_ctrl, send_meta) = if swap_cmd_ctrl {
                                                    (modifiers.mac_cmd, modifiers.ctrl)
                                                } else {
                                                    (modifiers.ctrl, modifiers.mac_cmd)
                                                };
                                                h.send_control(ControlPacket::KeyEvent {
                                                    code: code.to_string(),
                                                    key: String::new(),
                                                    down: pressed,
                                                    ctrl: send_ctrl,
                                                    alt: modifiers.alt,
                                                    shift: modifiers.shift,
                                                    meta: send_meta,
                                                });
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
            });
    }

    fn adjust_zoom(&mut self, delta: f32, current_zoom: f32) {
        let next = clamp_f32(((current_zoom + delta) * 100.0).round() / 100.0, MIN_ZOOM, MAX_ZOOM);
        if self.config.viewport_mode == ViewportMode::Fit {
            self.config.viewport_mode = ViewportMode::Actual;
        }
        self.zoom_override = Some(next);
    }

    fn render_dashboard(&mut self, ctx: &egui::Context) {
        // Top header bar
        egui::TopBottomPanel::top("topbar")
            .frame(
                Frame::none()
                    .fill(SURFACE)
                    .inner_margin(egui::Margin::symmetric(18.0, 10.0))
                    .stroke(Stroke::new(1.0_f32, BORDER)),
            )
            .show(ctx, |ui| {
                let compact_topbar = ui.available_width() < 740.0;
                let render_right_controls = |app: &mut DirectDeskApp, ui: &mut egui::Ui| {
                    if styled_small_button(ui, &app.t("btnNetworkSettings"), false, false)
                        .clicked()
                    {
                        app.reset_settings_draft();
                        app.show_settings = true;
                    }

                    // 20-language dropdown
                    let current_native = supported_languages()
                        .iter()
                        .find(|l| l.code == app.lang)
                        .map(|l| l.native_name.as_str())
                        .unwrap_or("Русский");
                    let prev_lang = app.lang.clone();
                    egui::ComboBox::from_id_salt("lang_picker")
                        .selected_text(format!("🌐 {current_native}"))
                        .show_ui(ui, |ui| {
                            for l in supported_languages() {
                                ui.selectable_value(
                                    &mut app.lang,
                                    l.code.clone(),
                                    &l.native_name,
                                );
                            }
                        });
                    if app.lang != prev_lang {
                        app.config.language = Some(app.lang.clone());
                        let _ = save_config(&app.config);
                    }
                };

                if compact_topbar {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                        paint_brand_badge(ui, 30.0);
                        ui.label(
                            RichText::new("DirectDesk P2P")
                                .size(18.0)
                                .strong()
                                .color(TEXT_MAIN),
                        );
                        pill_badge(ui, &self.t("badgeServerless"), GREEN);
                        pill_badge(ui, &format!("v{APP_VERSION} • Rust"), ACCENT);
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                        render_right_controls(self, ui);
                    });
                } else {
                    ui.horizontal(|ui| {
                        paint_brand_badge(ui, 30.0);
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("DirectDesk P2P")
                                .size(18.0)
                                .strong()
                                .color(TEXT_MAIN),
                        );
                        pill_badge(ui, &self.t("badgeServerless"), GREEN);
                        pill_badge(ui, &format!("v{APP_VERSION} • Rust"), ACCENT);

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            render_right_controls(self, ui);
                        });
                    });
                }
            });

        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(BG_DARK)
                    .inner_margin(egui::Margin::same(20.0)),
            )
            .show(ctx, |ui| {
                // Active host session banner
                if let Some(peer) = self.host_connected_peer.clone() {
                    Frame::none()
                        .fill(Color32::from_rgba_unmultiplied(16, 185, 129, 32))
                        .stroke(Stroke::new(
                            1.0_f32,
                            Color32::from_rgba_unmultiplied(16, 185, 129, 140),
                        ))
                        .rounding(Rounding::same(12.0))
                        .inner_margin(egui::Margin::symmetric(16.0, 10.0))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(10.0, 6.0);
                                ui.label(
                                    RichText::new(self.tv("hostActiveSession", &[("peer", peer)]))
                                        .strong()
                                        .color(TEXT_MAIN),
                                );
                                ui.label(
                                    RichText::new(self.t("emergencyStopHint"))
                                        .color(TEXT_MUTED)
                                        .size(12.0),
                                );
                                if styled_small_button(
                                    ui,
                                    &self.t("btnEndSession"),
                                    false,
                                    true,
                                )
                                .clicked()
                                {
                                    if let Some(h) = self.host_handle.take() {
                                        h.close(Some(self.t("btnEndSession")));
                                    }
                                }
                            });
                        });
                    ui.add_space(14.0);
                }

                ScrollArea::vertical().drag_to_scroll(false).show(ui, |ui| {
                    if ui.available_width() < 840.0 {
                        self.render_host_card(ui, ctx);
                        ui.add_space(14.0);
                        self.render_connect_card(ui, ctx);
                    } else {
                        ui.columns(2, |cols| {
                            self.render_host_card(&mut cols[0], ctx);
                            self.render_connect_card(&mut cols[1], ctx);
                        });
                    }
                });
            });
    }

    fn render_host_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        card_frame().show(ui, |ui| {
            let dev_title = match current_platform() {
                PlatformKind::Macos => self.t("thisDeviceMac"),
                PlatformKind::Linux => self.t("thisDeviceLinux"),
                _ => self.t("thisDeviceWindows"),
            };
            let st = if self.host_status.is_empty() {
                self.t("stateInit")
            } else {
                self.host_status.clone()
            };
            let title_w = ui.fonts(|f| {
                f.layout_no_wrap(dev_title.clone(), egui::FontId::proportional(16.0), TEXT_MAIN)
                    .size()
                    .x
            });
            let badge_w = ui.fonts(|f| {
                f.layout_no_wrap(st.clone(), egui::FontId::proportional(11.5), TEXT_MUTED)
                    .size()
                    .x
            }) + 20.0;
            if title_w + badge_w + 16.0 <= ui.available_width() {
                ui.horizontal(|ui| {
                    ui.heading(
                        RichText::new(dev_title)
                            .size(16.0)
                            .color(TEXT_MAIN),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        pill_badge(ui, &st, TEXT_MUTED);
                    });
                });
            } else {
                ui.heading(
                    RichText::new(dev_title)
                        .size(16.0)
                        .color(TEXT_MAIN),
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    pill_badge(ui, &st, TEXT_MUTED);
                });
            }
            ui.add_space(8.0);

            // macOS TCC Permissions status card when missing
            if current_platform().is_macos() && (!self.cached_perms.0 || !self.cached_perms.1) {
                list_item_frame().show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
                        ui.label(
                            RichText::new(self.t("permScreenLabel"))
                                .color(TEXT_MAIN)
                                .size(12.0),
                        );
                        pill_badge(
                            ui,
                            &self.t(if self.cached_perms.0 {
                                "permGranted"
                            } else {
                                "permMissing"
                            }),
                            if self.cached_perms.0 { GREEN } else { AMBER },
                        );
                        if !self.cached_perms.0
                            && styled_small_button(ui, &self.t("btnGrantAccess"), true, false)
                                .clicked()
                        {
                            request_screen_permission();
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
                        ui.label(
                            RichText::new(self.t("permInputLabel"))
                                .color(TEXT_MAIN)
                                .size(12.0),
                        );
                        pill_badge(
                            ui,
                            &self.t(if self.cached_perms.1 {
                                "permGranted"
                            } else {
                                "permMissing"
                            }),
                            if self.cached_perms.1 { GREEN } else { AMBER },
                        );
                        if !self.cached_perms.1
                            && styled_small_button(ui, &self.t("btnGrantAccess"), true, false)
                                .clicked()
                        {
                            request_input_permission();
                        }
                    });
                });
                ui.add_space(8.0);
            }

            // 9-digit device code box
            Frame::none()
                .fill(BG_DARK)
                .stroke(Stroke::new(1.0_f32, BORDER))
                .rounding(Rounding::same(12.0))
                .inner_margin(egui::Margin::same(14.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if styled_button(ui, &self.t("btnCopy"), false).clicked() {
                                write_clipboard_text(&self.config.device_id);
                                self.show_toast(self.t("toastCodeCopied"));
                            }
                            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(self.t("yourCodeHint"))
                                            .color(TEXT_MUTED)
                                            .size(12.0),
                                    )
                                    .wrap(),
                                );
                                ui.label(
                                    RichText::new(format_device_id(&self.config.device_id))
                                        .size(32.0)
                                        .strong()
                                        .color(Color32::from_rgb(96, 165, 250)),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(self.tv(
                                            "keyFingerprint",
                                            &[("fp", self.fingerprint.clone())],
                                        ))
                                        .color(TEXT_MUTED)
                                        .size(12.0),
                                    )
                                    .wrap(),
                                );
                            });
                        });
                    });
                });

            ui.add_space(10.0);

            // Permanent password section
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                ui.label(
                    RichText::new(self.t("permanentPasswordLabel"))
                        .color(TEXT_MUTED)
                        .size(12.0),
                );
                let pwd_state = if self.config.password_record.is_some() {
                    self.t("passwordSet")
                } else {
                    self.t("passwordNotSet")
                };
                ui.label(RichText::new(pwd_state).strong().color(TEXT_MAIN).size(12.0));
            });
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if styled_button(ui, &self.t("btnSave"), false).clicked() {
                        let trimmed = self.new_password.trim().to_string();
                        if trimmed.is_empty() {
                            self.config.password_record = None;
                            let _ = save_config(&self.config);
                            self.show_toast(self.t("toastPasswordDisabled"));
                        } else {
                            self.config.password_record = Some(create_password_record(&trimmed));
                            let _ = save_config(&self.config);
                            self.new_password.clear();
                            self.show_toast(self.t("toastPasswordSaved"));
                        }
                        self.start_host_listener(ctx);
                    }
                    let pwd_hint = self.t("passwordPlaceholder");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_password)
                            .password(true)
                            .desired_width(f32::INFINITY)
                            .hint_text(pwd_hint),
                    );
                });
            });

            ui.add_space(10.0);

            // Trusted devices list
            ui.label(
                RichText::new(self.tv(
                    "trustedDevicesCount",
                    &[("count", self.config.trusted_peers.len().to_string())],
                ))
                .color(TEXT_MUTED)
                .size(12.0),
            );
            let mut remove_pub: Option<String> = None;
            for peer in &self.config.trusted_peers {
                list_item_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if styled_small_button(ui, &self.t("btnDelete"), false, true).clicked()
                            {
                                remove_pub = Some(peer.pub_key_spki_b64.clone());
                            }
                            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!(
                                            "{} ({})",
                                            peer.device_name,
                                            format_device_id(&peer.device_id)
                                        ))
                                        .strong()
                                        .color(TEXT_MAIN),
                                    )
                                    .truncate(),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(self.tv(
                                            "keyLabel",
                                            &[("fp", peer.fingerprint.clone())],
                                        ))
                                        .color(TEXT_MUTED)
                                        .size(11.0),
                                    )
                                    .truncate(),
                                );
                            });
                        });
                    });
                });
            }
            if let Some(pk) = remove_pub {
                self.config
                    .trusted_peers
                    .retain(|p| p.pub_key_spki_b64 != pk);
                let _ = save_config(&self.config);
                self.start_host_listener(ctx);
            }
        });
    }

    fn render_connect_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        card_frame().show(ui, |ui| {
            ui.heading(
                RichText::new(self.t("connectTitle"))
                    .size(16.0)
                    .color(TEXT_MAIN),
            );
            ui.add_space(6.0);

            let code_hint = self.t("codeInputPlaceholder");
            ui.add(
                egui::TextEdit::singleline(&mut self.target_code)
                    .desired_width(f32::INFINITY)
                    .font(egui::FontId::proportional(22.0))
                    .horizontal_align(egui::Align::Center)
                    .hint_text(code_hint),
            );
            ui.add_space(6.0);

            let tp_hint = self.t("targetPasswordPlaceholder");
            let cl_hint = self.t("contactLabelPlaceholder");
            ui.columns(2, |c| {
                c[0].add(
                    egui::TextEdit::singleline(&mut self.target_password)
                        .password(true)
                        .desired_width(f32::INFINITY)
                        .hint_text(tp_hint),
                );
                c[1].add(
                    egui::TextEdit::singleline(&mut self.contact_label)
                        .desired_width(f32::INFINITY)
                        .hint_text(cl_hint),
                );
            });
            ui.add_space(6.0);

            // Pre-connect resolution preset
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
                ui.label(
                    RichText::new(format!("{}:", self.t("resLabel"))).color(TEXT_MUTED),
                );
                let prev = self.config.stream_preset;
                egui::ComboBox::from_id_salt("preconnect_preset")
                    .width(150.0)
                    .selected_text(preset_label(&self.lang, self.config.stream_preset))
                    .show_ui(ui, |ui| {
                        for p in StreamResolutionPreset::ALL {
                            ui.selectable_value(
                                &mut self.config.stream_preset,
                                p,
                                preset_label(&self.lang, p),
                            );
                        }
                    });
                if self.config.stream_preset != prev {
                    let _ = save_config(&self.config);
                }
            });
            ui.add_space(8.0);

            let connect_btn = ui.add_sized(
                [ui.available_width(), 38.0],
                egui::Button::new(
                    RichText::new(self.t("btnConnectP2P"))
                        .strong()
                        .size(14.0)
                        .color(Color32::WHITE),
                )
                .fill(ACCENT)
                .rounding(Rounding::same(10.0)),
            );
            if connect_btn.clicked() {
                self.start_client_connect(ctx, None);
            }

            ui.add_space(12.0);
            ui.label(
                RichText::new(self.t("recentDevices"))
                    .color(TEXT_MUTED)
                    .size(12.0),
            );
            if self.config.contacts.is_empty() {
                ui.label(
                    RichText::new(self.t("recentEmpty"))
                        .color(TEXT_MUTED)
                        .size(12.0),
                );
            }
            let mut quick_connect: Option<(String, String)> = None;
            let mut remove_contact_id: Option<String> = None;
            for c in &self.config.contacts {
                list_item_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if styled_small_button(ui, "✕", false, true)
                                .on_hover_text(self.t("btnDelete"))
                                .clicked()
                            {
                                remove_contact_id = Some(c.device_id.clone());
                            }
                            if styled_small_button(ui, &self.t("btnEnter"), true, false).clicked()
                            {
                                quick_connect = Some((c.device_id.clone(), c.label.clone()));
                            }
                            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                                let p_lbl = c.platform.map(|p| p.label()).unwrap_or("p2p");
                                let badge_w = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        p_lbl.to_string(),
                                        egui::FontId::proportional(11.5),
                                        TEXT_MUTED,
                                    )
                                    .size()
                                    .x
                                }) + 20.0
                                    + ui.spacing().item_spacing.x;
                                ui.horizontal(|ui| {
                                    let max_label_w = (ui.available_width() - badge_w).max(24.0);
                                    ui.scope(|ui| {
                                        ui.set_max_width(max_label_w);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&c.label)
                                                    .strong()
                                                    .color(TEXT_MAIN),
                                            )
                                            .truncate(),
                                        );
                                    });
                                    pill_badge(ui, p_lbl, TEXT_MUTED);
                                });
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format_device_id(&c.device_id))
                                            .color(TEXT_MUTED)
                                            .size(12.0),
                                    )
                                    .truncate(),
                                );
                            });
                        });
                    });
                });
            }
            if let Some(id) = remove_contact_id {
                self.config.contacts.retain(|c| c.device_id != id);
                let _ = save_config(&self.config);
            }
            if let Some((cid, lbl)) = quick_connect {
                self.contact_label = lbl;
                self.start_client_connect(ctx, Some(cid));
            }
        });
    }

    fn render_modals(&mut self, ctx: &egui::Context) {
        // Incoming Auth Prompt Modal
        if self.auth_prompt.is_some() {
            let mut chosen: Option<AuthDecision> = None;
            let max_w = (ctx.screen_rect().width() - 32.0).max(300.0);
            egui::Window::new(self.t("incomingTitle"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .default_width(440.0)
                .max_width(max_w)
                .frame(modal_frame())
                .show(ctx, |ui| {
                    if let Some(p) = &self.auth_prompt {
                        ui.add(
                            egui::Label::new(
                                RichText::new(self.tv(
                                    "incomingBody",
                                    &[
                                        ("name", p.device_name.clone()),
                                        ("id", format_device_id(&p.device_id)),
                                    ],
                                ))
                                .color(TEXT_MAIN),
                            )
                            .wrap(),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "{}: {}",
                                self.t("securityCodeLabel"),
                                p.pairing_code
                            ))
                            .size(22.0)
                            .strong()
                            .color(GREEN),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(self.tv("keyLabel", &[("fp", p.fingerprint.clone())]))
                                    .color(TEXT_MUTED)
                                    .size(12.0),
                            )
                            .wrap(),
                        );
                        ui.add_space(12.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                            if styled_button(ui, &self.t("btnAllowOnce"), true).clicked() {
                                chosen = Some(AuthDecision::Allow);
                            }
                            if styled_button(ui, &self.t("btnAllowTrust"), false).clicked() {
                                chosen = Some(AuthDecision::AllowTrust);
                            }
                            if styled_small_button(ui, &self.t("btnDeny"), false, true).clicked() {
                                chosen = Some(AuthDecision::Deny);
                            }
                        });
                    }
                });
            if let Some(dec) = chosen {
                if let Some(mut p) = self.auth_prompt.take() {
                    if let Some(tx) = p.responder.take() {
                        let _ = tx.send(dec);
                    }
                }
            }
        }

        // Network & TURN Settings Modal
        if self.show_settings {
            let mut open = true;
            let mut close_modal = false;
            let mut save_clicked = false;
            let mut check_update_clicked = false;
            let max_w = (ctx.screen_rect().width() - 32.0).max(320.0);
            let max_h = (ctx.screen_rect().height() - 90.0).max(260.0);
            egui::Window::new(self.t("networkModalTitle"))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .default_width(540.0)
                .max_width(max_w)
                .frame(modal_frame())
                .show(ctx, |ui| {
                    ScrollArea::vertical()
                        .drag_to_scroll(false)
                        .max_height(max_h)
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(self.t("relaysHint"))
                                    .color(TEXT_MUTED)
                                    .size(12.0),
                            );
                            ui.add(
                                egui::TextEdit::multiline(&mut self.relays_text)
                                    .desired_rows(4)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(self.t("turnHint"))
                                    .color(TEXT_MUTED)
                                    .size(12.0),
                            );
                            let turn_srv_lbl = self.t("lblTurnServer");
                            ui.label(
                                RichText::new(&turn_srv_lbl)
                                    .color(TEXT_MUTED)
                                    .size(11.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.turn_url)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("turn:host:3478"),
                            );
                            ui.add_space(4.0);
                            let turn_user_lbl = self.t("lblTurnUser");
                            let turn_pass_lbl = self.t("lblTurnPass");
                            ui.columns(2, |cols| {
                                cols[0].label(
                                    RichText::new(&turn_user_lbl)
                                        .color(TEXT_MUTED)
                                        .size(11.0),
                                );
                                cols[0].add(
                                    egui::TextEdit::singleline(&mut self.turn_user)
                                        .desired_width(f32::INFINITY)
                                        .hint_text(&turn_user_lbl),
                                );
                                cols[1].label(
                                    RichText::new(&turn_pass_lbl)
                                        .color(TEXT_MUTED)
                                        .size(11.0),
                                );
                                cols[1].add(
                                    egui::TextEdit::singleline(&mut self.turn_pass)
                                        .password(true)
                                        .desired_width(f32::INFINITY)
                                        .hint_text(&turn_pass_lbl),
                                );
                            });
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(self.t("updateManifestHint"))
                                    .color(TEXT_MUTED)
                                    .size(12.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.update_url)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("https://api.github.com/repos/.../releases"),
                            );
                            ui.add_space(10.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                                if styled_button(ui, &self.t("updateBtnCheck"), false).clicked() {
                                    check_update_clicked = true;
                                }
                                if styled_button(ui, &self.t("btnCopyLog"), false).clicked() {
                                    let log = crate::diag_log::read_recent_log(32 * 1024);
                                    write_clipboard_text(&log);
                                    self.show_toast(self.t("toastLogCopied"));
                                }
                                if styled_button(ui, &self.t("btnOpenLogFolder"), false).clicked()
                                {
                                    crate::diag_log::open_log_folder();
                                }
                            });
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if styled_button(ui, &self.t("btnSave"), true).clicked() {
                                            save_clicked = true;
                                        }
                                        if styled_button(ui, &self.t("btnCancel"), false).clicked()
                                        {
                                            close_modal = true;
                                        }
                                    },
                                );
                            });
                        });
                });

            if !open {
                close_modal = true;
            }
            if check_update_clicked {
                self.trigger_update_check(true);
            }
            if save_clicked {
                let relays: Vec<String> = self
                    .relays_text
                    .lines()
                    .map(str::trim)
                    .filter(|s| s.starts_with("wss://"))
                    .map(str::to_string)
                    .collect();
                self.config.relays = if relays.is_empty() {
                    DEFAULT_RELAYS.iter().map(|s| (*s).to_string()).collect()
                } else {
                    relays
                };
                self.config.turn_config = if self.turn_url.trim().is_empty() {
                    None
                } else {
                    Some(TurnConfig {
                        urls: self.turn_url.trim().to_string(),
                        username: self.turn_user.trim().to_string(),
                        credential: self.turn_pass.trim().to_string(),
                    })
                };
                self.config.update_url = if self.update_url.trim().is_empty() {
                    None
                } else {
                    Some(self.update_url.trim().to_string())
                };
                let _ = save_config(&self.config);
                self.reset_settings_draft();
                self.show_settings = false;
                self.show_toast(self.t("toastNetworkUpdated"));
                self.start_host_listener(ctx);
            } else if close_modal {
                self.reset_settings_draft();
                self.show_settings = false;
            }
        }

        // Auto-Update Available Modal
        if let Some(upd) = self.available_update.clone() {
            let progress = self.update_progress.lock().ok().and_then(|g| *g);
            let mut dismiss = false;
            let mut install = false;
            let max_w = (ctx.screen_rect().width() - 32.0).max(300.0);
            egui::Window::new(self.tv(
                "updateAvailableTitle",
                &[("version", upd.latest_version.clone())],
            ))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .default_width(420.0)
            .max_width(max_w)
            .frame(modal_frame())
            .show(ctx, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{} (v{} → v{})",
                            self.t("updateAvailableBody"),
                            upd.current_version,
                            upd.latest_version
                        ))
                        .color(TEXT_MAIN),
                    )
                    .wrap(),
                );
                if !upd.notes.is_empty() {
                    ui.add_space(6.0);
                    ScrollArea::vertical()
                        .drag_to_scroll(false)
                        .max_height(140.0)
                        .show(ui, |ui| {
                            ui.label(RichText::new(&upd.notes).color(TEXT_MUTED).size(12.0));
                        });
                }
                ui.add_space(10.0);
                if let Some(pct) = progress {
                    ui.add(
                        egui::ProgressBar::new(pct as f32 / 100.0)
                            .text(format!("{pct}%"))
                            .animate(true),
                    );
                } else {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                        if styled_button(ui, &self.t("updateBtnOk"), true).clicked() {
                            install = true;
                        }
                        if styled_button(ui, &self.t("updateBtnLater"), false).clicked() {
                            dismiss = true;
                        }
                    });
                }
            });
            if dismiss {
                self.available_update = None;
            }
            if install {
                if let Ok(mut p) = self.update_progress.lock() {
                    *p = Some(0);
                }
                let prog_arc = self.update_progress.clone();
                let err_arc = self.update_error.clone();
                let ctx_c = ctx.clone();
                std::thread::spawn(move || {
                    let res = download_and_install_update(&upd, |pct| {
                        if let Ok(mut p) = prog_arc.lock() {
                            *p = Some(pct);
                        }
                        ctx_c.request_repaint();
                    });
                    if let Err(e) = res {
                        if let Ok(mut eg) = err_arc.lock() {
                            *eg = Some(e);
                        }
                        ctx_c.request_repaint();
                    }
                });
            }
        }
    }

    fn render_toast_overlay(&self, ctx: &egui::Context) {
        let Some((msg, _)) = &self.toast else {
            return;
        };
        let is_android_viewer = self
            .viewer_info
            .as_ref()
            .map(|v| v.platform.is_android())
            .unwrap_or(false);
        let bottom_offset = if is_android_viewer { -76.0 } else { -24.0 };
        let max_w = (ctx.screen_rect().width() - 48.0).clamp(240.0, 560.0);
        egui::Area::new(egui::Id::new("toast_overlay"))
            .order(egui::Order::Foreground)
            .interactable(false)
            .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, bottom_offset))
            .show(ctx, |ui| {
                Frame::none()
                    .fill(Color32::from_rgba_unmultiplied(19, 27, 46, 244))
                    .stroke(Stroke::new(1.0_f32, AMBER))
                    .rounding(Rounding::same(16.0))
                    .inner_margin(egui::Margin::symmetric(16.0, 8.0))
                    .show(ui, |ui| {
                        ui.set_max_width(max_w);
                        ui.add(
                            egui::Label::new(
                                RichText::new(msg).color(AMBER).strong().size(13.0),
                            )
                            .wrap(),
                        );
                    });
            });
    }
}

impl eframe::App for DirectDeskApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let _rt_guard = self.rt.enter();
        self.drain_events(ctx);
        if self.viewer_info.is_some() || self.client_state.is_some() {
            self.render_viewer(ctx);
        } else {
            self.render_dashboard(ctx);
        }
        self.render_modals(ctx);
        self.render_toast_overlay(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _rt_guard = self.rt.enter();
        if let Some(h) = self.client_handle.take() {
            h.close(None);
        }
        if let Some(h) = self.host_handle.take() {
            h.close(None);
        }
    }
}

fn preset_label(lang: &str, p: StreamResolutionPreset) -> String {
    match p {
        StreamResolutionPreset::Auto => tr(lang, "resPresetAuto"),
        StreamResolutionPreset::P720 => "720p".to_string(),
        StreamResolutionPreset::P1080 => "1080p".to_string(),
        StreamResolutionPreset::P1440 => "1440p".to_string(),
        StreamResolutionPreset::Original => tr(lang, "resPresetOriginal"),
    }
}

fn card_frame() -> Frame {
    Frame::none()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .rounding(Rounding::same(14.0))
        .inner_margin(egui::Margin::same(18.0))
}

fn list_item_frame() -> Frame {
    Frame::none()
        .fill(BG_DARK)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .rounding(Rounding::same(10.0))
        .inner_margin(egui::Margin::symmetric(12.0, 8.0))
}

fn modal_frame() -> Frame {
    Frame::none()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .rounding(Rounding::same(14.0))
        .inner_margin(egui::Margin::same(18.0))
}

fn pill_badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    Frame::none()
        .fill(Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 30))
        .stroke(Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 110),
        ))
        .rounding(Rounding::same(999.0))
        .inner_margin(egui::Margin::symmetric(8.0, 2.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).color(color).size(11.5));
        });
}

fn styled_button(ui: &mut egui::Ui, text: &str, primary: bool) -> egui::Response {
    ui.add(
        egui::Button::new(
            RichText::new(text)
                .color(if primary { Color32::WHITE } else { TEXT_MAIN })
                .size(13.0),
        )
        .fill(if primary { ACCENT } else { SURFACE_2 })
        .stroke(Stroke::new(1.0_f32, if primary { ACCENT } else { BORDER }))
        .rounding(Rounding::same(9.0)),
    )
}

fn styled_small_button(
    ui: &mut egui::Ui,
    text: &str,
    active: bool,
    danger: bool,
) -> egui::Response {
    let fill = if danger {
        RED
    } else if active {
        ACCENT
    } else {
        SURFACE_2
    };
    let stroke_c = if danger {
        RED
    } else if active {
        ACCENT
    } else {
        BORDER
    };
    ui.add(
        egui::Button::new(
            RichText::new(text)
                .color(if active || danger {
                    Color32::WHITE
                } else {
                    TEXT_MAIN
                })
                .size(12.0),
        )
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, stroke_c))
        .rounding(Rounding::same(7.0)),
    )
}

fn apply_directdesk_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = BG_DARK;
    style.visuals.window_fill = SURFACE;
    style.visuals.extreme_bg_color = BG_DARK;
    style.visuals.widgets.noninteractive.bg_fill = SURFACE;
    style.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_MAIN);
    style.visuals.widgets.inactive.bg_fill = SURFACE_2;
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(37, 51, 85);
    style.visuals.widgets.active.bg_fill = ACCENT;
    style.visuals.selection.bg_fill = ACCENT;

    // Prominent, easy-to-grab scrollbars ("ползунки")
    style.spacing.scroll = egui::style::ScrollStyle {
        floating: false,
        bar_width: 13.0,
        handle_min_length: 36.0,
        bar_inner_margin: 3.0,
        bar_outer_margin: 2.0,
        floating_width: 12.0,
        floating_allocated_width: 13.0,
        foreground_color: true,
        dormant_background_opacity: 0.75,
        active_background_opacity: 0.95,
        interact_background_opacity: 1.0,
        dormant_handle_opacity: 0.85,
        active_handle_opacity: 1.0,
        interact_handle_opacity: 1.0,
    };
    ctx.set_style(style);
}

fn install_system_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut loaded_names = Vec::new();

    #[cfg(target_os = "windows")]
    let candidates: Vec<(&str, std::path::PathBuf)> = {
        let windir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
        let font_dir = std::path::Path::new(&windir).join("Fonts");
        vec![
            ("sys_segoe", font_dir.join("segoeui.ttf")),
            ("sys_arial", font_dir.join("arial.ttf")),
            ("sys_tahoma", font_dir.join("tahoma.ttf")),
            ("sys_sym", font_dir.join("seguisym.ttf")),
            ("sys_cjk", font_dir.join("msyh.ttc")),
            ("sys_simhei", font_dir.join("simhei.ttf")),
            ("sys_kr", font_dir.join("malgun.ttf")),
            ("sys_indic", font_dir.join("Nirmala.ttf")),
        ]
    };
    #[cfg(target_os = "macos")]
    let candidates: Vec<(&str, std::path::PathBuf)> = vec![
        ("sys_sf", std::path::PathBuf::from("/System/Library/Fonts/SFNS.ttf")),
        ("sys_helv", std::path::PathBuf::from("/System/Library/Fonts/Helvetica.ttc")),
        ("sys_uni", std::path::PathBuf::from("/System/Library/Fonts/Supplemental/Arial Unicode.ttf")),
        ("sys_cjk", std::path::PathBuf::from("/System/Library/Fonts/PingFang.ttc")),
        ("sys_kr", std::path::PathBuf::from("/System/Library/Fonts/AppleSDGothicNeo.ttc")),
    ];
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let candidates: Vec<(&str, std::path::PathBuf)> = vec![
        ("sys_noto", std::path::PathBuf::from("/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf")),
        ("sys_dejavu", std::path::PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")),
        ("sys_dejavu2", std::path::PathBuf::from("/usr/share/fonts/TTF/DejaVuSans.ttf")),
        ("sys_ubuntu", std::path::PathBuf::from("/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf")),
        ("sys_freesans", std::path::PathBuf::from("/usr/share/fonts/truetype/freefont/FreeSans.ttf")),
        ("sys_noto_dev", std::path::PathBuf::from("/usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf")),
        ("sys_lohit_dev", std::path::PathBuf::from("/usr/share/fonts/truetype/lohit-devanagari/Lohit-Devanagari.ttf")),
        ("sys_gargi", std::path::PathBuf::from("/usr/share/fonts/truetype/Gargi/Gargi.ttf")),
        ("sys_noto_arab", std::path::PathBuf::from("/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf")),
        ("sys_droid_cjk", std::path::PathBuf::from("/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf")),
        ("sys_noto_cjk", std::path::PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc")),
        ("sys_wqy_micro", std::path::PathBuf::from("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc")),
        ("sys_wqy_zen", std::path::PathBuf::from("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc")),
        ("sys_uming", std::path::PathBuf::from("/usr/share/fonts/truetype/arphic/uming.ttc")),
    ];

    for (name, p) in candidates {
        if let Ok(bytes) = std::fs::read(&p) {
            fonts
                .font_data
                .insert(name.to_string(), FontData::from_owned(bytes));
            loaded_names.push(name.to_string());
        }
    }
    if !loaded_names.is_empty() {
        let mono_fallbacks = loaded_names.clone();
        let prop = fonts.families.entry(FontFamily::Proportional).or_default();
        for (idx, name) in loaded_names.into_iter().enumerate() {
            prop.insert(idx, name);
        }
        let mono = fonts.families.entry(FontFamily::Monospace).or_default();
        mono.extend(mono_fallbacks);
    }
    ctx.set_fonts(fonts);
}

fn is_printable_egui_key(k: Key) -> bool {
    matches!(
        k,
        Key::A
            | Key::B
            | Key::C
            | Key::D
            | Key::E
            | Key::F
            | Key::G
            | Key::H
            | Key::I
            | Key::J
            | Key::K
            | Key::L
            | Key::M
            | Key::N
            | Key::O
            | Key::P
            | Key::Q
            | Key::R
            | Key::S
            | Key::T
            | Key::U
            | Key::V
            | Key::W
            | Key::X
            | Key::Y
            | Key::Z
            | Key::Num0
            | Key::Num1
            | Key::Num2
            | Key::Num3
            | Key::Num4
            | Key::Num5
            | Key::Num6
            | Key::Num7
            | Key::Num8
            | Key::Num9
            | Key::Space
            | Key::Comma
            | Key::Period
            | Key::Minus
            | Key::Equals
            | Key::Semicolon
            | Key::Slash
            | Key::Backslash
            | Key::OpenBracket
            | Key::CloseBracket
            | Key::Quote
            | Key::Backtick
    )
}

fn egui_key_to_android_nav(k: Key) -> Option<AndroidNavAction> {
    match k {
        Key::ArrowUp => Some(AndroidNavAction::DpadUp),
        Key::ArrowDown => Some(AndroidNavAction::DpadDown),
        Key::ArrowLeft => Some(AndroidNavAction::DpadLeft),
        Key::ArrowRight => Some(AndroidNavAction::DpadRight),
        Key::Enter => Some(AndroidNavAction::DpadCenter),
        Key::Escape => Some(AndroidNavAction::Back),
        Key::Home => Some(AndroidNavAction::Home),
        _ => None,
    }
}

fn egui_key_to_dom_code(k: Key) -> Option<&'static str> {
    Some(match k {
        Key::Backspace => "Backspace",
        Key::Tab => "Tab",
        Key::Enter => "Enter",
        Key::Escape => "Escape",
        Key::Space => "Space",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        Key::End => "End",
        Key::Home => "Home",
        Key::ArrowLeft => "ArrowLeft",
        Key::ArrowUp => "ArrowUp",
        Key::ArrowRight => "ArrowRight",
        Key::ArrowDown => "ArrowDown",
        Key::Insert => "Insert",
        Key::Delete => "Delete",
        Key::F1 => "F1",
        Key::F2 => "F2",
        Key::F3 => "F3",
        Key::F4 => "F4",
        Key::F5 => "F5",
        Key::F6 => "F6",
        Key::F7 => "F7",
        Key::F8 => "F8",
        Key::F9 => "F9",
        Key::F10 => "F10",
        Key::F11 => "F11",
        Key::F12 => "F12",
        Key::A => "KeyA",
        Key::B => "KeyB",
        Key::C => "KeyC",
        Key::D => "KeyD",
        Key::E => "KeyE",
        Key::F => "KeyF",
        Key::G => "KeyG",
        Key::H => "KeyH",
        Key::I => "KeyI",
        Key::J => "KeyJ",
        Key::K => "KeyK",
        Key::L => "KeyL",
        Key::M => "KeyM",
        Key::N => "KeyN",
        Key::O => "KeyO",
        Key::P => "KeyP",
        Key::Q => "KeyQ",
        Key::R => "KeyR",
        Key::S => "KeyS",
        Key::T => "KeyT",
        Key::U => "KeyU",
        Key::V => "KeyV",
        Key::W => "KeyW",
        Key::X => "KeyX",
        Key::Y => "KeyY",
        Key::Z => "KeyZ",
        Key::Num0 => "Digit0",
        Key::Num1 => "Digit1",
        Key::Num2 => "Digit2",
        Key::Num3 => "Digit3",
        Key::Num4 => "Digit4",
        Key::Num5 => "Digit5",
        Key::Num6 => "Digit6",
        Key::Num7 => "Digit7",
        Key::Num8 => "Digit8",
        Key::Num9 => "Digit9",
        Key::Semicolon => "Semicolon",
        Key::Equals => "Equal",
        Key::Comma => "Comma",
        Key::Minus => "Minus",
        Key::Period => "Period",
        Key::Slash => "Slash",
        Key::Backtick => "Backquote",
        Key::OpenBracket => "BracketLeft",
        Key::Backslash => "Backslash",
        Key::CloseBracket => "BracketRight",
        Key::Quote => "Quote",
        _ => return None,
    })
}

fn classify_android_gesture(
    start_pos: Pos2,
    end_pos: Pos2,
    sx: f64,
    sy: f64,
    ex: f64,
    ey: f64,
    elapsed_ms: u64,
) -> ControlPacket {
    let px_dist = (end_pos - start_pos).length();
    let norm_dist = ((ex - sx).powi(2) + (ey - sy).powi(2)).sqrt();
    if px_dist > 12.0 && norm_dist > 0.015 {
        ControlPacket::TouchGesture {
            action: "swipe".to_string(),
            points: vec![
                TouchPoint {
                    x_norm: sx,
                    y_norm: sy,
                },
                TouchPoint {
                    x_norm: ex,
                    y_norm: ey,
                },
            ],
            duration_ms: elapsed_ms.clamp(120, 600),
        }
    } else {
        let is_long = elapsed_ms > 550;
        ControlPacket::TouchGesture {
            action: if is_long { "long_press" } else { "tap" }.to_string(),
            points: vec![TouchPoint {
                x_norm: sx,
                y_norm: sy,
            }],
            duration_ms: if is_long { 650 } else { 85 },
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ClipboardShortcutPresence {
    has_copy: bool,
    has_cut: bool,
    has_paste: bool,
}

fn detect_clipboard_events(events: &[egui::Event]) -> ClipboardShortcutPresence {
    let mut out = ClipboardShortcutPresence::default();
    for ev in events {
        match ev {
            egui::Event::Copy => out.has_copy = true,
            egui::Event::Cut => out.has_cut = true,
            egui::Event::Paste(text) if !text.is_empty() => out.has_paste = true,
            _ => {}
        }
    }
    out
}

fn should_skip_duplicate_clipboard_key(
    presence: ClipboardShortcutPresence,
    key: Key,
    physical_key: Option<Key>,
    pressed: bool,
    modifiers: egui::Modifiers,
) -> bool {
    if !pressed || modifiers.alt || modifiers.shift || !(modifiers.ctrl || modifiers.mac_cmd) {
        return false;
    }
    let effective = physical_key.unwrap_or(key);
    let matches_key = |target: Key| key == target || effective == target;
    (presence.has_copy && matches_key(Key::C))
        || (presence.has_cut && matches_key(Key::X))
        || (presence.has_paste && matches_key(Key::V))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_tremor_classifies_as_tap() {
        let pkt = classify_android_gesture(
            Pos2::new(200.0, 400.0),
            Pos2::new(206.0, 403.0),
            0.5,
            0.5,
            0.52,
            0.505,
            45,
        );
        match pkt {
            ControlPacket::TouchGesture {
                action,
                points,
                duration_ms,
            } => {
                assert_eq!(action, "tap");
                assert_eq!(points.len(), 1);
                assert!((points[0].x_norm - 0.5).abs() < 1e-6);
                assert_eq!(duration_ms, 85);
            }
            other => panic!("unexpected packet: {other:?}"),
        }
    }

    #[test]
    fn hold_classifies_as_long_press() {
        let pkt = classify_android_gesture(
            Pos2::new(150.0, 300.0),
            Pos2::new(151.0, 301.0),
            0.4,
            0.6,
            0.402,
            0.601,
            700,
        );
        match pkt {
            ControlPacket::TouchGesture {
                action,
                points,
                duration_ms,
            } => {
                assert_eq!(action, "long_press");
                assert_eq!(points.len(), 1);
                assert_eq!(duration_ms, 650);
            }
            other => panic!("unexpected packet: {other:?}"),
        }
    }

    #[test]
    fn drag_into_black_margin_classifies_as_clamped_swipe() {
        let pkt = classify_android_gesture(
            Pos2::new(300.0, 400.0),
            Pos2::new(620.0, 400.0),
            0.5,
            0.5,
            1.0,
            0.5,
            90,
        );
        match pkt {
            ControlPacket::TouchGesture {
                action,
                points,
                duration_ms,
            } => {
                assert_eq!(action, "swipe");
                assert_eq!(points.len(), 2);
                assert!((points[0].x_norm - 0.5).abs() < 1e-6);
                assert!((points[1].x_norm - 1.0).abs() < 1e-6);
                assert_eq!(duration_ms, 120);
            }
            other => panic!("unexpected packet: {other:?}"),
        }
    }

    #[test]
    fn paste_deduplicates_same_frame_ctrl_v_key_event() {
        let events = vec![
            egui::Event::Paste("hello world".to_string()),
            egui::Event::Key {
                key: Key::V,
                physical_key: Some(Key::V),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            },
        ];
        let presence = detect_clipboard_events(&events);
        assert!(presence.has_paste);
        assert!(!presence.has_copy);
        assert!(!presence.has_cut);

        assert!(should_skip_duplicate_clipboard_key(
            presence,
            Key::V,
            Some(Key::V),
            true,
            egui::Modifiers::CTRL,
        ));
        assert!(!should_skip_duplicate_clipboard_key(
            presence,
            Key::V,
            Some(Key::V),
            false,
            egui::Modifiers::CTRL,
        ));
        assert!(!should_skip_duplicate_clipboard_key(
            presence,
            Key::V,
            Some(Key::V),
            true,
            egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
        ));
        assert!(!should_skip_duplicate_clipboard_key(
            presence,
            Key::A,
            Some(Key::A),
            true,
            egui::Modifiers::CTRL,
        ));
    }

    #[test]
    fn paste_deduplicates_non_latin_key_with_physical_v() {
        let events = vec![egui::Event::Paste("тест".to_string())];
        let presence = detect_clipboard_events(&events);
        assert!(should_skip_duplicate_clipboard_key(
            presence,
            Key::M,
            Some(Key::V),
            true,
            egui::Modifiers::CTRL,
        ));
    }

    #[test]
    fn empty_paste_does_not_suppress_ctrl_v() {
        let events = vec![egui::Event::Paste(String::new())];
        let presence = detect_clipboard_events(&events);
        assert!(!presence.has_paste);
        assert!(!should_skip_duplicate_clipboard_key(
            presence,
            Key::V,
            Some(Key::V),
            true,
            egui::Modifiers::CTRL,
        ));
    }

    #[test]
    fn copy_and_cut_deduplicate_same_frame_ctrl_and_cmd_keys() {
        let events = vec![egui::Event::Copy, egui::Event::Cut];
        let presence = detect_clipboard_events(&events);
        assert!(presence.has_copy);
        assert!(presence.has_cut);
        assert!(should_skip_duplicate_clipboard_key(
            presence,
            Key::C,
            Some(Key::C),
            true,
            egui::Modifiers::CTRL,
        ));
        assert!(should_skip_duplicate_clipboard_key(
            presence,
            Key::X,
            Some(Key::X),
            true,
            egui::Modifiers::MAC_CMD,
        ));
    }

    #[test]
    fn android_nav_maps_escape_to_back_and_excludes_backspace_and_delete() {
        assert_eq!(
            egui_key_to_android_nav(Key::Escape),
            Some(AndroidNavAction::Back)
        );
        assert_eq!(egui_key_to_android_nav(Key::Backspace), None);
        assert_eq!(egui_key_to_android_nav(Key::Delete), None);
    }
}
