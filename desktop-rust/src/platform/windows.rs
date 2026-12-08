#![cfg(target_os = "windows")]

use crate::protocol::PlatformKind;

pub use crate::audio_win32::{run_host_audio_loop, spawn_client_audio_player};
pub use crate::capture::ScreenCapturer;
pub use crate::codec_mf::{MfH264Decoder as H264Decoder, MfH264Encoder as H264Encoder};
pub use crate::input_win32::{
    compute_span_bounds, enumerate_monitors, get_selected_monitor, inject_mouse_button,
    inject_mouse_move, inject_mouse_wheel, inject_text, read_clipboard_text,
    set_control_authorized, set_selected_display_id, spawn_emergency_hotkey_listener,
    write_clipboard_text,
};

pub fn current_platform() -> PlatformKind {
    PlatformKind::Windows
}

pub fn default_device_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows-PC".to_string())
}

pub fn init_platform() {
    crate::input_win32::init_dpi_awareness();
}

pub fn inject_key_event(
    code: &str,
    key: &str,
    down: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    meta: bool,
) {
    crate::input_win32::inject_key_event(code, key, down, ctrl, alt, shift, meta);
}

#[allow(dead_code)]
pub fn check_permissions() -> (bool, bool) {
    (true, true)
}

#[allow(dead_code)]
pub fn request_screen_permission() {}

#[allow(dead_code)]
pub fn request_input_permission() {}

#[allow(dead_code)]
pub fn on_host_session_ended() {
    set_selected_display_id(None);
}

pub fn take_last_capture_error() -> Option<String> {
    None
}
