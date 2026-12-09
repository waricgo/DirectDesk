#![cfg(target_os = "macos")]

use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use core_graphics::access::ScreenCaptureAccess;
use core_graphics::base::{kCGBitmapByteOrder32Little, kCGImageAlphaPremultipliedFirst};
use core_graphics::color_space::CGColorSpace;
use core_graphics::context::CGContext;
use core_graphics::display::{CGDisplay, CGPoint, CGRect, CGSize};
use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGKeyCode, CGMouseButton, KeyCode,
    ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

pub use crate::audio_cpal::{run_host_audio_loop, spawn_client_audio_player};
pub use crate::codec_openh264::{H264Decoder, H264Encoder};
use crate::media_types::{CapturedBgra, HostMouseArbitrator, MonitorDescriptor, MouseArbitration};
use crate::protocol::PlatformKind;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

static CONTROL_AUTHORIZED: AtomicBool = AtomicBool::new(false);
static SELECTED_DISPLAY_ID: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static PRESSED_BUTTONS_MASK: AtomicU8 = AtomicU8::new(0); // bit 0: left, bit 1: right, bit 2: middle
static MOUSE_ARBITRATOR: OnceLock<Mutex<HostMouseArbitrator>> = OnceLock::new();

fn mouse_arbitrator() -> &'static Mutex<HostMouseArbitrator> {
    MOUSE_ARBITRATOR.get_or_init(|| Mutex::new(HostMouseArbitrator::new()))
}

fn current_cursor_pos(src: &CGEventSource) -> Option<(i32, i32)> {
    let ev = CGEvent::new(src.clone()).ok()?;
    let pt = ev.location();
    Some((pt.x.round() as i32, pt.y.round() as i32))
}

const BTN_LEFT_MASK: u8 = 1;
const BTN_RIGHT_MASK: u8 = 2;
const BTN_MIDDLE_MASK: u8 = 4;

pub fn current_platform() -> PlatformKind {
    PlatformKind::Macos
}

pub fn default_device_name() -> String {
    if let Ok(out) = Command::new("scutil").args(["--get", "LocalHostName"]).output() {
        let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !name.is_empty() {
            return name;
        }
    }
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("USER").map(|u| format!("{u}-Mac")))
        .unwrap_or_else(|_| "Mac".to_string())
}

pub fn init_platform() {}

pub fn set_control_authorized(authorized: bool) {
    CONTROL_AUTHORIZED.store(authorized, Ordering::SeqCst);
    if !authorized {
        PRESSED_BUTTONS_MASK.store(0, Ordering::SeqCst);
        if let Ok(mut arb) = mouse_arbitrator().lock() {
            arb.reset();
        }
    }
}

pub fn is_control_authorized() -> bool {
    CONTROL_AUTHORIZED.load(Ordering::SeqCst)
}

pub fn set_selected_display_id(id: Option<String>) {
    let lock = SELECTED_DISPLAY_ID.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = lock.lock() {
        *g = id;
    }
}

pub fn get_selected_display_id() -> Option<String> {
    let lock = SELECTED_DISPLAY_ID.get_or_init(|| Mutex::new(None));
    lock.lock().ok().and_then(|g| g.clone())
}

pub fn check_permissions() -> (bool, bool) {
    let screen_ok = ScreenCaptureAccess::default().preflight();
    let input_ok = unsafe { AXIsProcessTrusted() };
    (screen_ok, input_ok)
}

pub fn request_screen_permission() {
    let _ = ScreenCaptureAccess::default().request();
    let _ = Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        .spawn();
}

pub fn request_input_permission() {
    let _ = Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        .spawn();
}

pub fn enumerate_monitors() -> Vec<MonitorDescriptor> {
    let mut list = Vec::new();
    if let Ok(ids) = CGDisplay::active_displays() {
        for (idx, id) in ids.into_iter().enumerate() {
            let disp = CGDisplay::new(id);
            let bounds = disp.bounds();
            let px_w = disp.pixels_wide() as i32;
            let px_h = disp.pixels_high() as i32;
            let disp_w = if px_w > 0 { px_w } else { bounds.size.width.max(1.0) as i32 };
            let disp_h = if px_h > 0 { px_h } else { bounds.size.height.max(1.0) as i32 };
            list.push(MonitorDescriptor {
                id: id.to_string(),
                name: format!("Display {} ({}x{})", idx + 1, disp_w, disp_h),
                x: bounds.origin.x.round() as i32,
                y: bounds.origin.y.round() as i32,
                width: disp_w,
                height: disp_h,
                work_x: bounds.origin.x.round() as i32,
                work_y: bounds.origin.y.round() as i32,
                work_w: bounds.size.width.max(1.0).round() as i32,
                work_h: bounds.size.height.max(1.0).round() as i32,
                is_primary: disp.is_main(),
            });
        }
    }
    if list.is_empty() {
        let disp = CGDisplay::main();
        let b = disp.bounds();
        let w = (disp.pixels_wide() as i32).max(b.size.width as i32).max(1280);
        let h = (disp.pixels_high() as i32).max(b.size.height as i32).max(720);
        list.push(MonitorDescriptor {
            id: disp.id.to_string(),
            name: format!("Display 1 ({w}x{h})"),
            x: 0,
            y: 0,
            width: w,
            height: h,
            work_x: 0,
            work_y: 0,
            work_w: b.size.width.max(1.0).round() as i32,
            work_h: b.size.height.max(1.0).round() as i32,
            is_primary: true,
        });
    }
    list
}

pub fn get_selected_monitor() -> MonitorDescriptor {
    let monitors = enumerate_monitors();
    if let Some(sel) = get_selected_display_id() {
        if let Some(m) = monitors.iter().find(|m| m.id == sel) {
            return m.clone();
        }
    }
    monitors
        .iter()
        .find(|m| m.is_primary)
        .cloned()
        .unwrap_or_else(|| monitors[0].clone())
}

pub fn compute_span_bounds() -> Option<(i32, i32, i32, i32)> {
    let displays = enumerate_monitors();
    if displays.len() < 2 {
        return None;
    }
    let min_x = displays.iter().map(|d| d.work_x).min()?;
    let max_x = displays.iter().map(|d| d.work_x + d.work_w).max()?;
    let overlap_top = displays.iter().map(|d| d.work_y).max()?;
    let overlap_bottom = displays.iter().map(|d| d.work_y + d.work_h).min()?;

    if overlap_bottom - overlap_top >= 480 {
        Some((min_x, overlap_top, max_x - min_x, overlap_bottom - overlap_top))
    } else {
        let min_y = displays.iter().map(|d| d.work_y).min()?;
        let max_y = displays.iter().map(|d| d.work_y + d.work_h).max()?;
        Some((min_x, min_y, max_x - min_x, max_y - min_y))
    }
}

pub struct ScreenCapturer {
    monitor: MonitorDescriptor,
    buf: Vec<u8>,
}

impl ScreenCapturer {
    pub fn new(monitor: MonitorDescriptor) -> Self {
        Self {
            monitor,
            buf: Vec::new(),
        }
    }

    pub fn switch_monitor(&mut self, monitor: MonitorDescriptor) {
        self.monitor = monitor;
    }

    pub fn capture_bgra(&mut self, _timeout_ms: u32) -> Result<CapturedBgra, String> {
        let disp_id: u32 = self
            .monitor
            .id
            .parse::<u32>()
            .unwrap_or_else(|_| CGDisplay::main().id);
        let disp = CGDisplay::new(disp_id);
        let Some(cg_img) = disp.image() else {
            return Err("CGDisplayCreateImage returned null (check Screen Recording permission)".to_string());
        };
        let w = cg_img.width();
        let h = cg_img.height();
        if w == 0 || h == 0 {
            return Err("Empty CGImage dimensions".to_string());
        }

        // Convert any CGImage pixel format (8-bit, 10-bit P3, 16-bit EDR) into top-down 32-bit BGRA
        Ok(cgimage_to_bgra(&cg_img, &mut self.buf))
    }
}

fn cgimage_to_bgra(cg_img: &core_graphics::image::CGImage, buf: &mut Vec<u8>) -> CapturedBgra {
    let w = cg_img.width().max(1);
    let h = cg_img.height().max(1);
    let stride = w * 4;
    let needed = stride * h;
    if buf.len() != needed {
        buf.resize(needed, 0);
    }

    let cs = CGColorSpace::create_device_rgb();
    let bitmap_info = kCGBitmapByteOrder32Little | kCGImageAlphaPremultipliedFirst;
    let ctx = CGContext::create_bitmap_context(
        Some(buf.as_mut_ptr() as *mut _),
        w,
        h,
        8,
        stride,
        &cs,
        bitmap_info,
    );
    let rect = CGRect::new(&CGPoint::new(0.0, 0.0), &CGSize::new(w as f64, h as f64));
    ctx.draw_image(rect, cg_img);

    CapturedBgra {
        width: w as u32,
        height: h as u32,
        stride,
        data: buf.clone(),
        is_duplicate: false,
    }
}

fn norm_to_logical_point(x_norm: f64, y_norm: f64) -> CGPoint {
    let mon = get_selected_monitor();
    let cx = x_norm.clamp(0.0, 1.0);
    let cy = y_norm.clamp(0.0, 1.0);
    let lx = mon.work_x as f64 + cx * (mon.work_w - 1).max(1) as f64;
    let ly = mon.work_y as f64 + cy * (mon.work_h - 1).max(1) as f64;
    CGPoint::new(lx, ly)
}

fn event_source() -> Option<CGEventSource> {
    CGEventSource::new(CGEventSourceStateID::HIDSystemState).ok()
}

pub fn inject_mouse_move(x_norm: f64, y_norm: f64) {
    if !is_control_authorized() {
        return;
    }
    let Some(src) = event_source() else {
        return;
    };
    let pt = norm_to_logical_point(x_norm, y_norm);
    let actual = current_cursor_pos(&src);
    let decision = mouse_arbitrator()
        .lock()
        .map(|mut arb| {
            arb.check_remote_event(
                actual,
                Some((pt.x.round() as i32, pt.y.round() as i32)),
                false,
            )
        })
        .unwrap_or(MouseArbitration::Allow);
    if decision != MouseArbitration::Allow {
        return;
    }
    let mask = PRESSED_BUTTONS_MASK.load(Ordering::Relaxed);
    let (ev_type, btn) = if (mask & BTN_LEFT_MASK) != 0 {
        (CGEventType::LeftMouseDragged, CGMouseButton::Left)
    } else if (mask & BTN_RIGHT_MASK) != 0 {
        (CGEventType::RightMouseDragged, CGMouseButton::Right)
    } else if (mask & BTN_MIDDLE_MASK) != 0 {
        (CGEventType::OtherMouseDragged, CGMouseButton::Center)
    } else {
        (CGEventType::MouseMoved, CGMouseButton::Left)
    };
    if let Ok(ev) = CGEvent::new_mouse_event(src, ev_type, pt, btn) {
        ev.post(CGEventTapLocation::HID);
    }
}

pub fn inject_mouse_button(button: &str, down: bool, x_norm: f64, y_norm: f64) {
    if !is_control_authorized() {
        return;
    }
    let Some(src) = event_source() else {
        return;
    };
    let pt = norm_to_logical_point(x_norm, y_norm);
    let actual = current_cursor_pos(&src);
    let decision = mouse_arbitrator()
        .lock()
        .map(|mut arb| {
            arb.check_remote_event(
                actual,
                Some((pt.x.round() as i32, pt.y.round() as i32)),
                !down,
            )
        })
        .unwrap_or(MouseArbitration::Allow);
    if decision == MouseArbitration::Yield {
        return;
    }
    let post_pt = if decision == MouseArbitration::AllowReleaseOnly {
        actual
            .map(|(x, y)| CGPoint::new(x as f64, y as f64))
            .unwrap_or(pt)
    } else {
        pt
    };
    let (ev_type, btn, mask_bit) = match (button, down) {
        ("right", true) => (CGEventType::RightMouseDown, CGMouseButton::Right, BTN_RIGHT_MASK),
        ("right", false) => (CGEventType::RightMouseUp, CGMouseButton::Right, BTN_RIGHT_MASK),
        ("middle", true) => (CGEventType::OtherMouseDown, CGMouseButton::Center, BTN_MIDDLE_MASK),
        ("middle", false) => (CGEventType::OtherMouseUp, CGMouseButton::Center, BTN_MIDDLE_MASK),
        (_, true) => (CGEventType::LeftMouseDown, CGMouseButton::Left, BTN_LEFT_MASK),
        (_, false) => (CGEventType::LeftMouseUp, CGMouseButton::Left, BTN_LEFT_MASK),
    };
    if down {
        PRESSED_BUTTONS_MASK.fetch_or(mask_bit, Ordering::Relaxed);
    } else {
        PRESSED_BUTTONS_MASK.fetch_and(!mask_bit, Ordering::Relaxed);
    }
    if let Ok(ev) = CGEvent::new_mouse_event(src, ev_type, post_pt, btn) {
        ev.post(CGEventTapLocation::HID);
    }
}

pub fn inject_mouse_wheel(delta_x: f64, delta_y: f64) {
    if !is_control_authorized() {
        return;
    }
    let Some(src) = event_source() else {
        return;
    };
    let actual = current_cursor_pos(&src);
    let decision = mouse_arbitrator()
        .lock()
        .map(|mut arb| arb.check_remote_event(actual, None, false))
        .unwrap_or(MouseArbitration::Allow);
    if decision != MouseArbitration::Allow {
        return;
    }
    let dy = (-delta_y).clamp(-120.0, 120.0).round() as i32;
    let dx = (-delta_x).clamp(-120.0, 120.0).round() as i32;
    if dy == 0 && dx == 0 {
        return;
    }
    if let Ok(ev) = CGEvent::new_scroll_event(src, ScrollEventUnit::PIXEL, 2, dy, dx, 0) {
        ev.post(CGEventTapLocation::HID);
    }
}

fn dom_code_to_mac_keycode(code: &str) -> Option<CGKeyCode> {
    Some(match code {
        "KeyA" => KeyCode::ANSI_A,
        "KeyB" => KeyCode::ANSI_B,
        "KeyC" => KeyCode::ANSI_C,
        "KeyD" => KeyCode::ANSI_D,
        "KeyE" => KeyCode::ANSI_E,
        "KeyF" => KeyCode::ANSI_F,
        "KeyG" => KeyCode::ANSI_G,
        "KeyH" => KeyCode::ANSI_H,
        "KeyI" => KeyCode::ANSI_I,
        "KeyJ" => KeyCode::ANSI_J,
        "KeyK" => KeyCode::ANSI_K,
        "KeyL" => KeyCode::ANSI_L,
        "KeyM" => KeyCode::ANSI_M,
        "KeyN" => KeyCode::ANSI_N,
        "KeyO" => KeyCode::ANSI_O,
        "KeyP" => KeyCode::ANSI_P,
        "KeyQ" => KeyCode::ANSI_Q,
        "KeyR" => KeyCode::ANSI_R,
        "KeyS" => KeyCode::ANSI_S,
        "KeyT" => KeyCode::ANSI_T,
        "KeyU" => KeyCode::ANSI_U,
        "KeyV" => KeyCode::ANSI_V,
        "KeyW" => KeyCode::ANSI_W,
        "KeyX" => KeyCode::ANSI_X,
        "KeyY" => KeyCode::ANSI_Y,
        "KeyZ" => KeyCode::ANSI_Z,
        "Digit0" => KeyCode::ANSI_0,
        "Digit1" => KeyCode::ANSI_1,
        "Digit2" => KeyCode::ANSI_2,
        "Digit3" => KeyCode::ANSI_3,
        "Digit4" => KeyCode::ANSI_4,
        "Digit5" => KeyCode::ANSI_5,
        "Digit6" => KeyCode::ANSI_6,
        "Digit7" => KeyCode::ANSI_7,
        "Digit8" => KeyCode::ANSI_8,
        "Digit9" => KeyCode::ANSI_9,
        "Minus" => KeyCode::ANSI_MINUS,
        "Equal" => KeyCode::ANSI_EQUAL,
        "BracketLeft" => KeyCode::ANSI_LEFT_BRACKET,
        "BracketRight" => KeyCode::ANSI_RIGHT_BRACKET,
        "Backslash" => KeyCode::ANSI_BACKSLASH,
        "Semicolon" => KeyCode::ANSI_SEMICOLON,
        "Quote" => KeyCode::ANSI_QUOTE,
        "Backquote" => KeyCode::ANSI_GRAVE,
        "Comma" => KeyCode::ANSI_COMMA,
        "Period" => KeyCode::ANSI_PERIOD,
        "Slash" => KeyCode::ANSI_SLASH,
        "Enter" => KeyCode::RETURN,
        "NumpadEnter" => KeyCode::ANSI_KEYPAD_ENTER,
        "Tab" => KeyCode::TAB,
        "Space" => KeyCode::SPACE,
        "Backspace" => KeyCode::DELETE,
        "Delete" => KeyCode::FORWARD_DELETE,
        "Escape" => KeyCode::ESCAPE,
        "Home" => KeyCode::HOME,
        "End" => KeyCode::END,
        "PageUp" => KeyCode::PAGE_UP,
        "PageDown" => KeyCode::PAGE_DOWN,
        "ArrowLeft" => KeyCode::LEFT_ARROW,
        "ArrowRight" => KeyCode::RIGHT_ARROW,
        "ArrowUp" => KeyCode::UP_ARROW,
        "ArrowDown" => KeyCode::DOWN_ARROW,
        "ShiftLeft" => KeyCode::SHIFT,
        "ShiftRight" => KeyCode::RIGHT_SHIFT,
        "ControlLeft" => KeyCode::CONTROL,
        "ControlRight" => KeyCode::RIGHT_CONTROL,
        "AltLeft" => KeyCode::OPTION,
        "AltRight" => KeyCode::RIGHT_OPTION,
        "MetaLeft" => KeyCode::COMMAND,
        "MetaRight" => KeyCode::RIGHT_COMMAND,
        "CapsLock" => KeyCode::CAPS_LOCK,
        "F1" => KeyCode::F1,
        "F2" => KeyCode::F2,
        "F3" => KeyCode::F3,
        "F4" => KeyCode::F4,
        "F5" => KeyCode::F5,
        "F6" => KeyCode::F6,
        "F7" => KeyCode::F7,
        "F8" => KeyCode::F8,
        "F9" => KeyCode::F9,
        "F10" => KeyCode::F10,
        "F11" => KeyCode::F11,
        "F12" => KeyCode::F12,
        _ => return None,
    })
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
    if !is_control_authorized() {
        return;
    }
    let has_shortcut_mod = ctrl || alt || meta;
    if !has_shortcut_mod && key.chars().count() == 1 {
        if down {
            inject_text(key);
        }
        return;
    }
    let Some(vk) = dom_code_to_mac_keycode(code) else {
        return;
    };
    let Some(src) = event_source() else {
        return;
    };
    let mut flags = CGEventFlags::CGEventFlagNull;
    if ctrl {
        flags |= CGEventFlags::CGEventFlagControl;
    }
    if alt {
        flags |= CGEventFlags::CGEventFlagAlternate;
    }
    if shift {
        flags |= CGEventFlags::CGEventFlagShift;
    }
    if meta {
        flags |= CGEventFlags::CGEventFlagCommand;
    }
    if let Ok(ev) = CGEvent::new_keyboard_event(src, vk, down) {
        ev.set_flags(flags);
        ev.post(CGEventTapLocation::HID);
    }
}

pub fn inject_text(text: &str) {
    if !is_control_authorized() || text.is_empty() {
        return;
    }
    let Some(src) = event_source() else {
        return;
    };
    if let Ok(ev_down) = CGEvent::new_keyboard_event(src.clone(), 0, true) {
        ev_down.set_string(text);
        ev_down.post(CGEventTapLocation::HID);
    }
    if let Ok(ev_up) = CGEvent::new_keyboard_event(src, 0, false) {
        ev_up.set_string(text);
        ev_up.post(CGEventTapLocation::HID);
    }
}

pub fn read_clipboard_text() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

pub fn write_clipboard_text(text: &str) {
    if let Ok(mut cb) = arboard::Clipboard::new() {
        let _ = cb.set_text(text.to_string());
    }
}

pub fn spawn_emergency_hotkey_listener(_flag: Arc<AtomicBool>) {
    // On macOS, in-window Ctrl+Alt+Shift+Esc shortcut and the green banner button handle emergency stop
    // without triggering an invasive background Input Monitoring TCC prompt at startup.
}

#[allow(dead_code)]
pub fn on_host_session_ended() {
    set_selected_display_id(None);
}

pub fn take_last_capture_error() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_macos_cgcontext_bgra_orientation_and_channel_order() {
        let cs = CGColorSpace::create_device_rgb();
        // Build a 4x4 top-red, bottom-blue CGImage in RGBA byte order
        let src_ctx = CGContext::create_bitmap_context(
            None,
            4,
            4,
            8,
            16,
            &cs,
            core_graphics::base::kCGBitmapByteOrder32Big | kCGImageAlphaPremultipliedFirst,
        );
        // Bottom half blue (Quartz origin is bottom-left)
        src_ctx.set_rgb_fill_color(0.0, 0.0, 1.0, 1.0);
        src_ctx.fill_rect(CGRect::new(&CGPoint::new(0.0, 0.0), &CGSize::new(4.0, 2.0)));
        // Top half red
        src_ctx.set_rgb_fill_color(1.0, 0.0, 0.0, 1.0);
        src_ctx.fill_rect(CGRect::new(&CGPoint::new(0.0, 2.0), &CGSize::new(4.0, 2.0)));
        let img = src_ctx.create_image().expect("create CGImage");

        let mut buf = Vec::new();
        let captured = cgimage_to_bgra(&img, &mut buf);
        assert_eq!(captured.width, 4);
        assert_eq!(captured.height, 4);
        // Row 0 in memory must be RED in BGRA: [0, 0, 255, 255]
        assert!(captured.data[2] > 200 && captured.data[0] < 30);
        // Row 3 in memory must be BLUE in BGRA: [255, 0, 0, 255]
        let row3 = 3 * captured.stride;
        assert!(captured.data[row3] > 200 && captured.data[row3 + 2] < 30);
    }
}
