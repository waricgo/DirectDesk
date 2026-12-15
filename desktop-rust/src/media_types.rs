use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::protocol::ScreenInfo;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseArbitration {
    /// Proceed with full pointer move / click / wheel injection.
    Allow,
    /// Host mouse is currently active, so do not move cursor, but allow button release to prevent stuck keys/buttons.
    AllowReleaseOnly,
    /// Host user physically moved their mouse; temporarily yield remote mouse input.
    Yield,
}

/// Cooperative mouse priority between the local Host user and remote Client (AnyDesk/Supremo style).
/// If the physical OS cursor diverges by > 10 px from the last position injected by DirectDesk,
/// remote mouse moves/clicks/wheel yield for 1200 ms (extended while the Host keeps moving).
/// Button-release (`!down`) events are never blocked so held mouse buttons cannot get stuck.
#[derive(Default)]
pub struct HostMouseArbitrator {
    expected_pos: Option<(i32, i32)>,
    prev_actual_pos: Option<(i32, i32)>,
    last_remote_at: Option<Instant>,
    yield_until: Option<Instant>,
}

impl HostMouseArbitrator {
    pub const YIELD_DURATION: Duration = Duration::from_millis(1200);
    const ACTIVE_WINDOW: Duration = Duration::from_millis(2000);
    const OVERRIDE_THRESHOLD_PX: i32 = 10;
    const MOTION_KEEPALIVE_PX: i32 = 4;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.expected_pos = None;
        self.prev_actual_pos = None;
        self.last_remote_at = None;
        self.yield_until = None;
    }

    pub fn check_remote_event(
        &mut self,
        actual_pos: Option<(i32, i32)>,
        target_pos: Option<(i32, i32)>,
        is_release: bool,
    ) -> MouseArbitration {
        self.check_remote_event_at(Instant::now(), actual_pos, target_pos, is_release)
    }

    pub fn check_remote_event_at(
        &mut self,
        now: Instant,
        actual_pos: Option<(i32, i32)>,
        target_pos: Option<(i32, i32)>,
        is_release: bool,
    ) -> MouseArbitration {
        if let Some(until) = self.yield_until {
            if now < until {
                if let (Some((ax, ay)), Some((ex, ey))) = (actual_pos, self.expected_pos) {
                    if (ax - ex).abs().max((ay - ey).abs()) > Self::MOTION_KEEPALIVE_PX {
                        self.yield_until = Some(now + Self::YIELD_DURATION);
                        self.expected_pos = Some((ax, ay));
                    }
                }
                if let Some(a) = actual_pos {
                    self.prev_actual_pos = Some(a);
                }
                return if is_release {
                    MouseArbitration::AllowReleaseOnly
                } else {
                    MouseArbitration::Yield
                };
            }
            self.yield_until = None;
            self.expected_pos = None;
        }

        if let (Some((ax, ay)), Some((ex, ey)), Some(last_t)) =
            (actual_pos, self.expected_pos, self.last_remote_at)
        {
            let diverged_from_expected =
                (ax - ex).abs().max((ay - ey).abs()) > Self::OVERRIDE_THRESHOLD_PX;
            let moved_since_prev = self.prev_actual_pos.map_or(true, |(px, py)| {
                (ax - px).abs().max((ay - py).abs()) > Self::MOTION_KEEPALIVE_PX
            });
            if now.saturating_duration_since(last_t) <= Self::ACTIVE_WINDOW
                && diverged_from_expected
                && moved_since_prev
            {
                self.yield_until = Some(now + Self::YIELD_DURATION);
                self.expected_pos = Some((ax, ay));
                self.prev_actual_pos = Some((ax, ay));
                return if is_release {
                    MouseArbitration::AllowReleaseOnly
                } else {
                    MouseArbitration::Yield
                };
            }
        }

        if let Some(t) = target_pos {
            self.expected_pos = Some(t);
        } else if let Some(a) = actual_pos {
            self.expected_pos = Some(a);
        }
        if let Some(a) = actual_pos {
            self.prev_actual_pos = Some(a);
        }
        self.last_remote_at = Some(now);
        MouseArbitration::Allow
    }
}

/// Maps normalized `[0.0, 1.0]` monitor coordinates to pixel coordinates clamped to both the
/// selected monitor bounds and optional virtual desktop bounds `(left, top, width, height)`.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn clamp_pointer_to_bounds(
    x_norm: f64,
    y_norm: f64,
    mon_x: i32,
    mon_y: i32,
    mon_w: i32,
    mon_h: i32,
    virt_bounds: Option<(i32, i32, i32, i32)>,
) -> (i32, i32) {
    let cx = if x_norm.is_finite() {
        x_norm.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let cy = if y_norm.is_finite() {
        y_norm.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let mon_max_x = mon_x.saturating_add(mon_w.saturating_sub(1).max(0));
    let mon_max_y = mon_y.saturating_add(mon_h.saturating_sub(1).max(0));

    let raw_x = (mon_x as f64 + cx * mon_w.saturating_sub(1).max(0) as f64).round() as i32;
    let raw_y = (mon_y as f64 + cy * mon_h.saturating_sub(1).max(0) as f64).round() as i32;

    let mut px = raw_x.clamp(mon_x, mon_max_x);
    let mut py = raw_y.clamp(mon_y, mon_max_y);

    if let Some((vl, vt, vw, vh)) = virt_bounds {
        let v_max_x = vl.saturating_add(vw.saturating_sub(1).max(0));
        let v_max_y = vt.saturating_add(vh.saturating_sub(1).max(0));
        px = px.clamp(vl, v_max_x);
        py = py.clamp(vt, v_max_y);
    }
    (px, py)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct X11KeysymMatch {
    pub keycode: u8,
    pub needs_shift: bool,
    pub group: usize,
}

/// Indexes all columns/levels of an X11 `GetKeyboardMapping` reply so group + Shift state
/// can be resolved accurately across Latin and non-Latin (e.g. Russian) layouts.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn build_x11_keysym_table(
    min_keycode: u8,
    keysyms_per_keycode: u8,
    keysyms: &[u32],
) -> HashMap<u32, Vec<X11KeysymMatch>> {
    let mut table: HashMap<u32, Vec<X11KeysymMatch>> = HashMap::new();
    let per = keysyms_per_keycode as usize;
    if per == 0 {
        return table;
    }
    for (idx, chunk) in keysyms.chunks(per).enumerate() {
        let Some(kc) = u8::try_from(min_keycode as usize + idx).ok() else {
            break;
        };
        for (col, &sym) in chunk.iter().enumerate() {
            if sym == 0 {
                continue;
            }
            let group = col / 2;
            let needs_shift = (col % 2) == 1;
            let entry = table.entry(sym).or_default();
            let candidate = X11KeysymMatch {
                keycode: kc,
                needs_shift,
                group,
            };
            if !entry.contains(&candidate) {
                entry.push(candidate);
            }
        }
    }
    table
}

/// Finds `(keycode, needs_shift)` for `keysym` within `active_group` (e.g. `((mask >> 13) & 3)`).
/// Returns `None` if the keysym is not mapped in the active group so the caller can fall back.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn lookup_x11_keysym_for_group(
    table: &HashMap<u32, Vec<X11KeysymMatch>>,
    keysym: u32,
    active_group: usize,
) -> Option<(u8, bool)> {
    let matches = table.get(&keysym)?;
    matches
        .iter()
        .filter(|m| m.group == active_group)
        .min_by_key(|m| m.needs_shift as u8)
        .map(|m| (m.keycode, m.needs_shift))
}

/// Clamps an X11 monitor capture rectangle to the root window bounds to prevent `BadMatch`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn clamp_x11_capture_rect(
    mon_x: i32,
    mon_y: i32,
    mon_w: i32,
    mon_h: i32,
    root_w: u16,
    root_h: u16,
) -> Option<(i16, i16, u16, u16)> {
    let rw = root_w as i32;
    let rh = root_h as i32;
    if rw <= 0 || rh <= 0 {
        return None;
    }
    let x0 = mon_x.max(0);
    let y0 = mon_y.max(0);
    if x0 >= rw || y0 >= rh {
        return None;
    }
    let x1 = mon_x.saturating_add(mon_w.max(1)).clamp(0, rw);
    let y1 = mon_y.saturating_add(mon_h.max(1)).clamp(0, rh);
    let w = (x1 - x0).min(i16::MAX as i32);
    let h = (y1 - y0).min(i16::MAX as i32);
    if w <= 0 || h <= 0 {
        return None;
    }
    Some((x0 as i16, y0 as i16, w as u16, h as u16))
}

/// Validates X11 `GetImage` reply depth (`24` or `32`) and byte length before reading BGRA pixels.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn validate_x11_bgra_reply(
    depth: u8,
    data_len: usize,
    width: u16,
    height: u16,
) -> Result<usize, String> {
    if depth != 24 && depth != 32 {
        return Err(format!("Unsupported X11 pixel depth: {depth}"));
    }
    let stride = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| "X11 stride overflow".to_string())?;
    let needed = stride
        .checked_mul(height as usize)
        .ok_or_else(|| "X11 frame size overflow".to_string())?;
    if data_len < needed {
        return Err(format!(
            "X11 GetImage buffer too short: got {data_len} bytes, need {needed}"
        ));
    }
    Ok(stride)
}

#[derive(Debug, Clone)]
pub struct MonitorDescriptor {
    pub id: String,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub work_x: i32,
    pub work_y: i32,
    pub work_w: i32,
    pub work_h: i32,
    pub is_primary: bool,
}

impl MonitorDescriptor {
    pub fn to_screen_info(&self) -> ScreenInfo {
        ScreenInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            width: self.width.max(1) as u32,
            height: self.height.max(1) as u32,
            is_primary: self.is_primary,
        }
    }
}

#[derive(Clone)]
pub struct CapturedBgra {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub data: Vec<u8>,
    pub is_duplicate: bool,
}

#[derive(Debug, Clone)]
pub struct DecodedRgbaFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Computes 16px-aligned target dimensions respecting preset height cap & encoder max dimensions.
pub fn compute_encode_dimensions(
    src_w: u32,
    src_h: u32,
    max_height_preset: Option<u32>,
    encoder_max_w: u32,
    encoder_max_h: u32,
) -> (u32, u32) {
    let sw = src_w.max(320) as f64;
    let sh = src_h.max(240) as f64;
    let mut scale = 1.0f64;
    if let Some(mh) = max_height_preset {
        if sh > mh as f64 {
            scale = scale.min(mh as f64 / sh);
        }
    }
    if sw * scale > encoder_max_w as f64 {
        scale = scale.min(encoder_max_w as f64 / sw);
    }
    if sh * scale > encoder_max_h as f64 {
        scale = scale.min(encoder_max_h as f64 / sh);
    }
    let w = ((((sw * scale) as u32) / 16) * 16).max(320);
    let h = ((((sh * scale) as u32) / 16) * 16).max(240);
    (w, h)
}

/// Fast scaled BGRA -> NV12 converter (BT.601 studio-swing integer math).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn bgra_to_nv12_scaled(
    src: &[u8],
    src_stride: usize,
    src_w: u32,
    src_h: u32,
    dst_nv12: &mut Vec<u8>,
    dst_w: u32,
    dst_h: u32,
) {
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let y_size = dw * dh;
    let uv_size = dw * (dh / 2);
    if dst_nv12.len() != y_size + uv_size {
        dst_nv12.resize(y_size + uv_size, 128);
    }

    let x_step = ((src_w as u64) << 16) / (dst_w as u64).max(1);
    let y_step = ((src_h as u64) << 16) / (dst_h as u64).max(1);
    let max_sx = (src_w.saturating_sub(1)) as usize;
    let max_sy = (src_h.saturating_sub(1)) as usize;

    let (y_plane, uv_plane) = dst_nv12.split_at_mut(y_size);

    for dy in 0..dh {
        let sy = (((dy as u64 * y_step) >> 16) as usize).min(max_sy);
        let src_row = &src[sy * src_stride..];
        let y_row = &mut y_plane[dy * dw..(dy + 1) * dw];

        if dy & 1 == 0 {
            let uv_row = &mut uv_plane[(dy / 2) * dw..(dy / 2 + 1) * dw];
            for dx in (0..dw).step_by(2) {
                let sx0 = (((dx as u64 * x_step) >> 16) as usize).min(max_sx) * 4;
                let sx1 = ((((dx + 1) as u64 * x_step) >> 16) as usize).min(max_sx) * 4;

                let b0 = src_row[sx0] as i32;
                let g0 = src_row[sx0 + 1] as i32;
                let r0 = src_row[sx0 + 2] as i32;
                let y0 = ((66 * r0 + 129 * g0 + 25 * b0 + 128) >> 8) + 16;

                let b1 = src_row[sx1] as i32;
                let g1 = src_row[sx1 + 1] as i32;
                let r1 = src_row[sx1 + 2] as i32;
                let y1 = ((66 * r1 + 129 * g1 + 25 * b1 + 128) >> 8) + 16;

                y_row[dx] = y0.clamp(16, 235) as u8;
                y_row[dx + 1] = y1.clamp(16, 235) as u8;

                let r = (r0 + r1) >> 1;
                let g = (g0 + g1) >> 1;
                let b = (b0 + b1) >> 1;
                let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
                let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
                uv_row[dx] = u.clamp(16, 240) as u8;
                uv_row[dx + 1] = v.clamp(16, 240) as u8;
            }
        } else {
            for dx in 0..dw {
                let sx = (((dx as u64 * x_step) >> 16) as usize).min(max_sx) * 4;
                let b = src_row[sx] as i32;
                let g = src_row[sx + 1] as i32;
                let r = src_row[sx + 2] as i32;
                let yv = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
                y_row[dx] = yv.clamp(16, 235) as u8;
            }
        }
    }
}

/// Fast scaled BGRA -> planar I420 converter (BT.601 studio-swing integer math) for OpenH264.
#[cfg_attr(target_os = "windows", allow(dead_code))]
#[allow(clippy::too_many_arguments)]
pub fn bgra_to_i420_scaled(
    src: &[u8],
    src_stride: usize,
    src_w: u32,
    src_h: u32,
    y_plane: &mut Vec<u8>,
    u_plane: &mut Vec<u8>,
    v_plane: &mut Vec<u8>,
    dst_w: u32,
    dst_h: u32,
) {
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let y_size = dw * dh;
    let half_w = dw / 2;
    let half_h = dh / 2;
    let uv_size = half_w * half_h;
    if y_plane.len() != y_size {
        y_plane.resize(y_size, 16);
    }
    if u_plane.len() != uv_size {
        u_plane.resize(uv_size, 128);
    }
    if v_plane.len() != uv_size {
        v_plane.resize(uv_size, 128);
    }

    let x_step = ((src_w as u64) << 16) / (dst_w as u64).max(1);
    let y_step = ((src_h as u64) << 16) / (dst_h as u64).max(1);
    let max_sx = (src_w.saturating_sub(1)) as usize;
    let max_sy = (src_h.saturating_sub(1)) as usize;

    for dy in 0..dh {
        let sy = (((dy as u64 * y_step) >> 16) as usize).min(max_sy);
        let src_row = &src[sy * src_stride..];
        let y_row = &mut y_plane[dy * dw..(dy + 1) * dw];

        if dy & 1 == 0 {
            let uv_row_idx = dy / 2;
            let u_row = &mut u_plane[uv_row_idx * half_w..(uv_row_idx + 1) * half_w];
            let v_row = &mut v_plane[uv_row_idx * half_w..(uv_row_idx + 1) * half_w];
            for (hx, dx) in (0..dw).step_by(2).enumerate() {
                let sx0 = (((dx as u64 * x_step) >> 16) as usize).min(max_sx) * 4;
                let sx1 = ((((dx + 1) as u64 * x_step) >> 16) as usize).min(max_sx) * 4;

                let b0 = src_row[sx0] as i32;
                let g0 = src_row[sx0 + 1] as i32;
                let r0 = src_row[sx0 + 2] as i32;
                let y0 = ((66 * r0 + 129 * g0 + 25 * b0 + 128) >> 8) + 16;

                let b1 = src_row[sx1] as i32;
                let g1 = src_row[sx1 + 1] as i32;
                let r1 = src_row[sx1 + 2] as i32;
                let y1 = ((66 * r1 + 129 * g1 + 25 * b1 + 128) >> 8) + 16;

                y_row[dx] = y0.clamp(16, 235) as u8;
                y_row[dx + 1] = y1.clamp(16, 235) as u8;

                let r = (r0 + r1) >> 1;
                let g = (g0 + g1) >> 1;
                let b = (b0 + b1) >> 1;
                let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
                let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
                u_row[hx] = u.clamp(16, 240) as u8;
                v_row[hx] = v.clamp(16, 240) as u8;
            }
        } else {
            for dx in 0..dw {
                let sx = (((dx as u64 * x_step) >> 16) as usize).min(max_sx) * 4;
                let b = src_row[sx] as i32;
                let g = src_row[sx + 1] as i32;
                let r = src_row[sx + 2] as i32;
                let yv = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
                y_row[dx] = yv.clamp(16, 235) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bgra_to_i420_and_nv12_dimensions_and_luma() {
        let w = 16u32;
        let h = 16u32;
        // Solid red BGRA pixel = [0, 0, 255, 255]
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            bgra.extend_from_slice(&[0, 0, 255, 255]);
        }

        let mut nv12 = Vec::new();
        bgra_to_nv12_scaled(&bgra, (w * 4) as usize, w, h, &mut nv12, w, h);
        assert_eq!(nv12.len(), 16 * 16 + 16 * 8);

        let mut y = Vec::new();
        let mut u = Vec::new();
        let mut v = Vec::new();
        bgra_to_i420_scaled(&bgra, (w * 4) as usize, w, h, &mut y, &mut u, &mut v, w, h);
        assert_eq!(y.len(), 16 * 16);
        assert_eq!(u.len(), 8 * 8);
        assert_eq!(v.len(), 8 * 8);
        // Expected studio BT.601 for pure red: Y≈82, U≈90, V≈240
        assert!((y[0] as i32 - 82).abs() <= 2);
        assert!((u[0] as i32 - 90).abs() <= 2);
        assert!((v[0] as i32 - 240).abs() <= 2);
    }

    #[test]
    fn test_host_mouse_arbitrator_yields_on_local_motion_and_never_blocks_release() {
        let mut arb = HostMouseArbitrator::new();
        let t0 = Instant::now();

        // First remote move establishes expected_pos = (500, 500)
        assert_eq!(
            arb.check_remote_event_at(t0, Some((100, 100)), Some((500, 500)), false),
            MouseArbitration::Allow
        );
        // Subsequent move with small rounding jitter (<= 10 px) stays allowed
        assert_eq!(
            arb.check_remote_event_at(
                t0 + Duration::from_millis(20),
                Some((503, 498)),
                Some((600, 520)),
                false,
            ),
            MouseArbitration::Allow
        );
        // Host physically moves cursor to (900, 520) -> immediate yield for 1200 ms
        assert_eq!(
            arb.check_remote_event_at(
                t0 + Duration::from_millis(50),
                Some((900, 520)),
                Some((610, 525)),
                false,
            ),
            MouseArbitration::Yield
        );
        // Button release during yield is never dropped, and must not warp cursor back
        assert_eq!(
            arb.check_remote_event_at(
                t0 + Duration::from_millis(100),
                Some((900, 520)),
                Some((610, 525)),
                true,
            ),
            MouseArbitration::AllowReleaseOnly
        );
        // Continued Host physical motion at +700 ms extends yield window another 1200 ms
        assert_eq!(
            arb.check_remote_event_at(
                t0 + Duration::from_millis(700),
                Some((960, 540)),
                Some((620, 530)),
                false,
            ),
            MouseArbitration::Yield
        );
        // Still yielded at +1400 ms (700 ms after last local move)
        assert_eq!(
            arb.check_remote_event_at(
                t0 + Duration::from_millis(1400),
                Some((960, 540)),
                Some((630, 530)),
                false,
            ),
            MouseArbitration::Yield
        );
        // Resumes smoothly after 1200 ms of Host stillness (t0 + 1950 ms)
        assert_eq!(
            arb.check_remote_event_at(
                t0 + Duration::from_millis(1950),
                Some((960, 540)),
                Some((640, 530)),
                false,
            ),
            MouseArbitration::Allow
        );
    }

    #[test]
    fn test_host_mouse_arbitrator_ignores_unmoved_uac_or_clamped_cursor() {
        let mut arb = HostMouseArbitrator::new();
        let t0 = Instant::now();

        // 1. UAC / elevated window blocks SendInput: cursor remains stuck at (200, 200)
        assert_eq!(
            arb.check_remote_event_at(t0, Some((200, 200)), Some((600, 500)), false),
            MouseArbitration::Allow
        );
        // Next remote move: actual_pos did not move from prev_actual_pos (200, 200) -> MUST NOT falsely yield
        assert_eq!(
            arb.check_remote_event_at(
                t0 + Duration::from_millis(20),
                Some((200, 200)),
                Some((620, 510)),
                false,
            ),
            MouseArbitration::Allow
        );
        assert_eq!(
            arb.check_remote_event_at(
                t0 + Duration::from_millis(40),
                Some((200, 200)),
                Some((640, 520)),
                false,
            ),
            MouseArbitration::Allow
        );

        // 2. Clamped monitor edge cursor: actual stays at (1919, 500) without drifting -> Allow
        arb.reset();
        assert_eq!(
            arb.check_remote_event_at(t0, Some((1919, 500)), Some((1940, 500)), false),
            MouseArbitration::Allow
        );
        assert_eq!(
            arb.check_remote_event_at(
                t0 + Duration::from_millis(20),
                Some((1919, 500)),
                Some((1950, 500)),
                false,
            ),
            MouseArbitration::Allow
        );

        // 3. Genuine local user motion while cursor diverges -> Yield immediately
        assert_eq!(
            arb.check_remote_event_at(
                t0 + Duration::from_millis(40),
                Some((1500, 300)),
                Some((1950, 500)),
                false,
            ),
            MouseArbitration::Yield
        );
    }

    #[test]
    fn test_pointer_clamp_x11_bounds_and_reply_validation() {
        // Clamp pointer inside selected monitor and virtual desktop bounds
        assert_eq!(
            clamp_pointer_to_bounds(1.5, -0.2, 0, 0, 1920, 1080, Some((0, 0, 1920, 1080))),
            (1919, 0)
        );
        assert_eq!(
            clamp_pointer_to_bounds(0.5, 0.5, 1920, 0, 1920, 1080, Some((0, 0, 3840, 1080))),
            (2880, 540)
        );
        assert_eq!(
            clamp_pointer_to_bounds(f64::NAN, 1.0, 0, 0, 1, 1, None),
            (0, 0)
        );

        // X11 capture bounds clamp
        assert_eq!(
            clamp_x11_capture_rect(1920, 0, 1920, 1200, 3840, 1080),
            Some((1920, 0, 1920, 1080))
        );
        assert_eq!(
            clamp_x11_capture_rect(-100, -50, 500, 300, 1920, 1080),
            Some((0, 0, 400, 250))
        );
        assert_eq!(clamp_x11_capture_rect(2000, 0, 500, 500, 1920, 1080), None);

        // X11 reply validation
        assert_eq!(validate_x11_bgra_reply(24, 1920 * 1080 * 4, 1920, 1080), Ok(1920 * 4));
        assert_eq!(validate_x11_bgra_reply(32, 100 * 100 * 4, 100, 100), Ok(400));
        assert!(validate_x11_bgra_reply(16, 100 * 100 * 4, 100, 100).is_err());
        assert!(validate_x11_bgra_reply(24, 100, 100, 100).is_err());
    }

    #[test]
    fn test_x11_multi_column_keysym_lookup_and_shift_state() {
        // Keycode 38 (evdev KEY_A=30 + 8):
        // Group 0: 'a' (0x61), 'A' (0x41)
        // Group 1 (Russian): 'ф' (0x06c6), 'Ф' (0x06e6)
        // Keycode 10 (Digit1):
        // Group 0: '1' (0x31), '!' (0x21)
        // Group 1: '1' (0x31), '!' (0x21)
        let keysyms = vec![
            0x0031, 0x0021, 0x0031, 0x0021, // kc 37? No, let min_keycode = 37 for test:
            0x0061, 0x0041, 0x06c6, 0x06e6, // kc 38
        ];
        let table = build_x11_keysym_table(37, 4, &keysyms);

        // Active group 0 (US): Latin mapped with Shift state, Cyrillic unmapped in active group
        assert_eq!(lookup_x11_keysym_for_group(&table, 0x0061, 0), Some((38, false)));
        assert_eq!(lookup_x11_keysym_for_group(&table, 0x0041, 0), Some((38, true)));
        assert_eq!(lookup_x11_keysym_for_group(&table, 0x0021, 0), Some((37, true)));
        assert_eq!(lookup_x11_keysym_for_group(&table, 0x06c6, 0), None);

        // Active group 1 (Russian): Cyrillic mapped with Shift state, Latin 'a' unmapped in active group
        assert_eq!(lookup_x11_keysym_for_group(&table, 0x06c6, 1), Some((38, false)));
        assert_eq!(lookup_x11_keysym_for_group(&table, 0x06e6, 1), Some((38, true)));
        assert_eq!(lookup_x11_keysym_for_group(&table, 0x0061, 1), None);
        assert_eq!(lookup_x11_keysym_for_group(&table, 0x0021, 1), Some((37, true)));
    }
}
