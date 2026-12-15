use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Foundation::{GlobalFree, BOOL, HGLOBAL, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, SendInput, UnregisterHotKey, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetMessageW, GetSystemMetrics, MONITORINFOF_PRIMARY, MSG, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WM_HOTKEY,
};

pub use crate::media_types::MonitorDescriptor;
use crate::media_types::{clamp_pointer_to_bounds, HostMouseArbitrator, MouseArbitration};

const CF_UNICODETEXT_U32: u32 = 13;

static CONTROL_AUTHORIZED: AtomicBool = AtomicBool::new(false);
static SELECTED_DISPLAY_ID: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static MOUSE_ARBITRATOR: OnceLock<Mutex<HostMouseArbitrator>> = OnceLock::new();
static ACTIVE_SHORTCUT_MODS: OnceLock<Mutex<HashMap<String, (bool, bool, bool, bool)>>> =
    OnceLock::new();
static HELD_MOD_KEYS: OnceLock<Mutex<HashSet<(u16, bool)>>> = OnceLock::new();

fn active_shortcut_mods() -> &'static Mutex<HashMap<String, (bool, bool, bool, bool)>> {
    ACTIVE_SHORTCUT_MODS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn held_mod_keys() -> &'static Mutex<HashSet<(u16, bool)>> {
    HELD_MOD_KEYS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn mouse_arbitrator() -> &'static Mutex<HostMouseArbitrator> {
    MOUSE_ARBITRATOR.get_or_init(|| Mutex::new(HostMouseArbitrator::new()))
}

fn current_cursor_pos() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    unsafe { GetCursorPos(&mut pt).ok()? };
    Some((pt.x, pt.y))
}

pub fn init_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn set_control_authorized(authorized: bool) {
    CONTROL_AUTHORIZED.store(authorized, Ordering::SeqCst);
    if !authorized {
        if let Ok(mut arb) = mouse_arbitrator().lock() {
            arb.reset();
        }
        if let Ok(mut map) = active_shortcut_mods().lock() {
            map.clear();
        }
        let dangling: Vec<(u16, bool)> = held_mod_keys()
            .lock()
            .map(|mut s| s.drain().collect())
            .unwrap_or_default();
        if !dangling.is_empty() {
            let inputs: Vec<INPUT> = dangling
                .into_iter()
                .map(|(vk, ext)| {
                    let mut fl = KEYEVENTF_KEYUP;
                    if ext {
                        fl |= KEYEVENTF_EXTENDEDKEY;
                    }
                    INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: VIRTUAL_KEY(vk),
                                wScan: 0,
                                dwFlags: fl,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    }
                })
                .collect();
            send_inputs(&inputs);
        }
    }
}

pub fn is_control_authorized() -> bool {
    CONTROL_AUTHORIZED.load(Ordering::SeqCst)
}

pub fn set_selected_display_id(id: Option<String>) {
    let lock = SELECTED_DISPLAY_ID.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = lock.lock() {
        *guard = id;
    }
}

pub fn get_selected_display_id() -> Option<String> {
    let lock = SELECTED_DISPLAY_ID.get_or_init(|| Mutex::new(None));
    lock.lock().ok().and_then(|g| g.clone())
}

unsafe extern "system" fn enum_monitor_cb(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<MonitorDescriptor>);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(hmon, &mut info.monitorInfo).as_bool() {
        let rc = info.monitorInfo.rcMonitor;
        let wa = info.monitorInfo.rcWork;
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);
        let idx = list.len() + 1;
        let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
        let raw_dev: Vec<u16> = info
            .szDevice
            .iter()
            .copied()
            .take_while(|&c| c != 0)
            .collect();
        let dev_str = String::from_utf16_lossy(&raw_dev);
        let id = if dev_str.is_empty() {
            format!("display-{idx}")
        } else {
            dev_str.clone()
        };
        list.push(MonitorDescriptor {
            id,
            name: format!("Monitor {idx} ({w}x{h})"),
            x: rc.left,
            y: rc.top,
            width: w,
            height: h,
            work_x: wa.left,
            work_y: wa.top,
            work_w: (wa.right - wa.left).max(1),
            work_h: (wa.bottom - wa.top).max(1),
            is_primary,
        });
    }
    BOOL(1)
}

pub fn enumerate_monitors() -> Vec<MonitorDescriptor> {
    let mut list: Vec<MonitorDescriptor> = Vec::new();
    unsafe {
        let ptr = &mut list as *mut Vec<MonitorDescriptor> as isize;
        let _ = EnumDisplayMonitors(HDC::default(), None, Some(enum_monitor_cb), LPARAM(ptr));
    }
    if list.is_empty() {
        let w = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1920);
        let h = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1080);
        list.push(MonitorDescriptor {
            id: "primary".to_string(),
            name: format!("Monitor 1 ({w}x{h})"),
            x: 0,
            y: 0,
            width: w,
            height: h,
            work_x: 0,
            work_y: 0,
            work_w: w,
            work_h: h,
            is_primary: true,
        });
    }
    list
}

pub fn get_selected_monitor() -> MonitorDescriptor {
    let monitors = enumerate_monitors();
    if let Some(sel_id) = get_selected_display_id() {
        if let Some(m) = monitors.iter().find(|m| m.id == sel_id) {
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

fn norm_to_virtual_coords(x_norm: f64, y_norm: f64) -> (i32, i32, i32, i32) {
    let mon = get_selected_monitor();

    let (v_left, v_top, v_width, v_height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    };

    let (target_x, target_y) = clamp_pointer_to_bounds(
        x_norm,
        y_norm,
        mon.x,
        mon.y,
        mon.width,
        mon.height,
        Some((v_left, v_top, v_width, v_height)),
    );

    let vx = (((target_x - v_left) as f64 * 65535.0) / (v_width - 1).max(1) as f64).round() as i32;
    let vy = (((target_y - v_top) as f64 * 65535.0) / (v_height - 1).max(1) as f64).round() as i32;
    (vx.clamp(0, 65535), vy.clamp(0, 65535), target_x, target_y)
}

fn send_inputs(inputs: &[INPUT]) {
    if inputs.is_empty() {
        return;
    }
    unsafe {
        let _ = SendInput(inputs, size_of::<INPUT>() as i32);
    }
}

pub fn inject_mouse_move(x_norm: f64, y_norm: f64) {
    if !is_control_authorized() {
        return;
    }
    let (vx, vy, px, py) = norm_to_virtual_coords(x_norm, y_norm);
    let decision = mouse_arbitrator()
        .lock()
        .map(|mut arb| arb.check_remote_event(current_cursor_pos(), Some((px, py)), false))
        .unwrap_or(MouseArbitration::Allow);
    if decision != MouseArbitration::Allow {
        return;
    }
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: vx,
                dy: vy,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    send_inputs(&[input]);
}

pub fn inject_mouse_button(button: &str, down: bool, x_norm: f64, y_norm: f64) {
    if !is_control_authorized() {
        return;
    }
    let (vx, vy, px, py) = norm_to_virtual_coords(x_norm, y_norm);
    let decision = mouse_arbitrator()
        .lock()
        .map(|mut arb| arb.check_remote_event(current_cursor_pos(), Some((px, py)), !down))
        .unwrap_or(MouseArbitration::Allow);
    if decision == MouseArbitration::Yield {
        return;
    }
    let btn_flag: MOUSE_EVENT_FLAGS = match (button, down) {
        ("right", true) => MOUSEEVENTF_RIGHTDOWN,
        ("right", false) => MOUSEEVENTF_RIGHTUP,
        ("middle", true) => MOUSEEVENTF_MIDDLEDOWN,
        ("middle", false) => MOUSEEVENTF_MIDDLEUP,
        (_, true) => MOUSEEVENTF_LEFTDOWN,
        (_, false) => MOUSEEVENTF_LEFTUP,
    };
    let (dx, dy, flags) = if decision == MouseArbitration::AllowReleaseOnly {
        (0, 0, btn_flag)
    } else {
        (
            vx,
            vy,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | btn_flag,
        )
    };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    send_inputs(&[input]);
}

pub fn inject_mouse_wheel(delta_x: f64, delta_y: f64) {
    if !is_control_authorized() {
        return;
    }
    let decision = mouse_arbitrator()
        .lock()
        .map(|mut arb| arb.check_remote_event(current_cursor_pos(), None, false))
        .unwrap_or(MouseArbitration::Allow);
    if decision != MouseArbitration::Allow {
        return;
    }
    let mut inputs = Vec::with_capacity(2);
    if delta_y.abs() > 0.01 {
        let amt = (-delta_y.signum() * delta_y.abs().clamp(60.0, 360.0)).round() as i32;
        inputs.push(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: amt as u32,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    if delta_x.abs() > 0.01 {
        let amt = (delta_x.signum() * delta_x.abs().clamp(60.0, 360.0)).round() as i32;
        inputs.push(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: amt as u32,
                    dwFlags: MOUSEEVENTF_HWHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    send_inputs(&inputs);
}

fn resolve_vk(code: &str) -> Option<(u16, bool)> {
    match code {
        "Backspace" => Some((0x08, false)),
        "Tab" => Some((0x09, false)),
        "Enter" => Some((0x0d, false)),
        "NumpadEnter" => Some((0x0d, true)),
        "ShiftLeft" | "ShiftRight" => Some((0x10, false)),
        "ControlLeft" => Some((0x11, false)),
        "ControlRight" => Some((0x11, true)),
        "AltLeft" => Some((0x12, false)),
        "AltRight" => Some((0x12, true)),
        "Pause" => Some((0x13, false)),
        "CapsLock" => Some((0x14, false)),
        "Escape" => Some((0x1b, false)),
        "Space" => Some((0x20, false)),
        "PageUp" => Some((0x21, true)),
        "PageDown" => Some((0x22, true)),
        "End" => Some((0x23, true)),
        "Home" => Some((0x24, true)),
        "ArrowLeft" => Some((0x25, true)),
        "ArrowUp" => Some((0x26, true)),
        "ArrowRight" => Some((0x27, true)),
        "ArrowDown" => Some((0x28, true)),
        "PrintScreen" => Some((0x2c, true)),
        "Insert" => Some((0x2d, true)),
        "Delete" => Some((0x2e, true)),
        "MetaLeft" => Some((0x5b, true)),
        "MetaRight" => Some((0x5c, true)),
        "ContextMenu" => Some((0x5d, true)),
        "F1" => Some((0x70, false)),
        "F2" => Some((0x71, false)),
        "F3" => Some((0x72, false)),
        "F4" => Some((0x73, false)),
        "F5" => Some((0x74, false)),
        "F6" => Some((0x75, false)),
        "F7" => Some((0x76, false)),
        "F8" => Some((0x77, false)),
        "F9" => Some((0x78, false)),
        "F10" => Some((0x79, false)),
        "F11" => Some((0x7a, false)),
        "F12" => Some((0x7b, false)),
        "Semicolon" => Some((0xba, false)),
        "Equal" => Some((0xbb, false)),
        "Comma" => Some((0xbc, false)),
        "Minus" => Some((0xbd, false)),
        "Period" => Some((0xbe, false)),
        "Slash" => Some((0xbf, false)),
        "Backquote" => Some((0xc0, false)),
        "BracketLeft" => Some((0xdb, false)),
        "Backslash" => Some((0xdc, false)),
        "BracketRight" => Some((0xdd, false)),
        "Quote" => Some((0xde, false)),
        _ => {
            if let Some(rest) = code.strip_prefix("Key") {
                let mut chars = rest.chars();
                if let (Some(ch), None) = (chars.next(), chars.next()) {
                    if ch.is_ascii_alphabetic() {
                        return Some((ch.to_ascii_uppercase() as u16, false));
                    }
                }
            }
            if let Some(rest) = code.strip_prefix("Digit") {
                let mut chars = rest.chars();
                if let (Some(ch), None) = (chars.next(), chars.next()) {
                    if ch.is_ascii_digit() {
                        return Some((ch as u16, false));
                    }
                }
            }
            None
        }
    }
}

fn is_modifier_code(code: &str) -> bool {
    matches!(
        code,
        "ControlLeft"
            | "ControlRight"
            | "AltLeft"
            | "AltRight"
            | "ShiftLeft"
            | "ShiftRight"
            | "MetaLeft"
            | "MetaRight"
    )
}

fn resolve_effective_key_mods(
    shortcuts: &mut HashMap<String, (bool, bool, bool, bool)>,
    code: &str,
    down: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    meta: bool,
) -> (bool, bool, bool, bool) {
    if is_modifier_code(code) {
        return (false, false, false, false);
    }
    if down {
        if ctrl || alt || meta {
            shortcuts.insert(code.to_string(), (ctrl, alt, shift, meta));
        }
        (ctrl, alt, shift, meta)
    } else if let Some((pc, pa, ps, pm)) = shortcuts.remove(code) {
        (ctrl || pc, alt || pa, shift || ps, meta || pm)
    } else {
        (ctrl, alt, shift, meta)
    }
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
    let is_mod_key = is_modifier_code(code);
    let (eff_ctrl, eff_alt, eff_shift, eff_meta) = active_shortcut_mods()
        .lock()
        .map(|mut map| resolve_effective_key_mods(&mut map, code, down, ctrl, alt, shift, meta))
        .unwrap_or((ctrl, alt, shift, meta));

    let has_shortcut_mod = eff_ctrl || eff_alt || eff_meta;
    if !is_mod_key && !has_shortcut_mod && key.chars().count() == 1 {
        if !down {
            return;
        }
        inject_text(key);
        return;
    }
    let Some((vk, extended)) = resolve_vk(code) else {
        return;
    };

    let mut mod_keys: Vec<(u16, bool)> = Vec::new();
    if !is_mod_key {
        if eff_ctrl {
            mod_keys.push((0x11, false));
        }
        if eff_alt {
            mod_keys.push((0x12, false));
        }
        if eff_shift {
            mod_keys.push((0x10, false));
        }
        if eff_meta {
            mod_keys.push((0x5b, true));
        }
    }

    if let Ok(mut held) = held_mod_keys().lock() {
        if is_mod_key {
            if down {
                held.insert((vk, extended));
            } else {
                held.remove(&(vk, extended));
            }
        } else if down {
            for &mk in &mod_keys {
                held.insert(mk);
            }
        } else {
            for &mk in &mod_keys {
                held.remove(&mk);
            }
        }
    }

    let make_kbd = |k: u16, ext: bool, is_down: bool| -> INPUT {
        let mut fl = KEYBD_EVENT_FLAGS(0);
        if ext {
            fl |= KEYEVENTF_EXTENDEDKEY;
        }
        if !is_down {
            fl |= KEYEVENTF_KEYUP;
        }
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(k),
                    wScan: 0,
                    dwFlags: fl,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    };

    let mut inputs = Vec::with_capacity(mod_keys.len() + 1);
    if down {
        for &(mvk, mext) in &mod_keys {
            inputs.push(make_kbd(mvk, mext, true));
        }
        inputs.push(make_kbd(vk, extended, true));
    } else {
        inputs.push(make_kbd(vk, extended, false));
        for &(mvk, mext) in mod_keys.iter().rev() {
            inputs.push(make_kbd(mvk, mext, false));
        }
    }
    send_inputs(&inputs);
}

pub fn inject_text(text: &str) {
    if !is_control_authorized() || text.is_empty() {
        return;
    }
    let mut inputs = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    send_inputs(&inputs);
}

pub fn read_clipboard_text() -> Option<String> {
    unsafe {
        if OpenClipboard(HWND::default()).is_err() {
            return None;
        }
        let result = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT_U32).ok()?;
            let hglobal = HGLOBAL(handle.0);
            let ptr = GlobalLock(hglobal) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *ptr.add(len) != 0 && len < 1_000_000 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let text = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(hglobal);
            Some(text)
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn write_clipboard_text(text: &str) {
    unsafe {
        if OpenClipboard(HWND::default()).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len() * 2;
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            let ptr = GlobalLock(hmem) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let _ = GlobalUnlock(hmem);
                if SetClipboardData(CF_UNICODETEXT_U32, windows::Win32::Foundation::HANDLE(hmem.0))
                    .is_err()
                {
                    let _ = GlobalFree(hmem);
                }
            } else {
                let _ = GlobalFree(hmem);
            }
        }
        let _ = CloseClipboard();
    }
}

/// Spawns a Win32 message-loop thread listening for Ctrl+Alt+Shift+Esc emergency stop.
pub fn spawn_emergency_hotkey_listener(flag: Arc<AtomicBool>) {
    std::thread::spawn(move || unsafe {
        if RegisterHotKey(
            HWND::default(),
            1,
            MOD_CONTROL | MOD_ALT | MOD_SHIFT,
            VK_ESCAPE.0 as u32,
        )
        .is_err()
        {
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            if msg.message == WM_HOTKEY && msg.wParam.0 == 1 {
                set_control_authorized(false);
                flag.store(true, Ordering::SeqCst);
            }
        }
        let _ = UnregisterHotKey(HWND::default(), 1);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shortcut_modifier_release_even_when_keyup_clears_ctrl_flag() {
        let mut shortcuts = HashMap::new();
        // Press Ctrl+C
        let mods_down = resolve_effective_key_mods(&mut shortcuts, "KeyC", true, true, false, false, false);
        assert_eq!(mods_down, (true, false, false, false));

        // Release C with ctrl=false (common on Android/touch/quick-release) -> still remembers ctrl=true to release VK_CONTROL
        let mods_up = resolve_effective_key_mods(&mut shortcuts, "KeyC", false, false, false, false, false);
        assert_eq!(mods_up, (true, false, false, false));
        assert!(shortcuts.is_empty());

        // ControlLeft release with ctrl=false must be recognized as modifier key (not swallowed)
        assert!(is_modifier_code("ControlLeft"));
        assert_eq!(resolve_vk("ControlLeft"), Some((0x11, false)));
    }
}
