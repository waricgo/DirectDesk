use crate::protocol::ScreenInfo;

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
}
