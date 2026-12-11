use std::ffi::c_void;
use std::mem::size_of;

use windows::core::Interface;
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetIconInfo, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, ICONINFO,
};

use crate::input_win32::MonitorDescriptor;
use crate::media_types::CapturedBgra;

struct DxgiDup {
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging: ID3D11Texture2D,
    width: u32,
    height: u32,
    last_frame: Vec<u8>,
}

impl DxgiDup {
    fn try_create(mon: &MonitorDescriptor) -> Result<Self, String> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()
                .map_err(|e| format!("CreateDXGIFactory1 failed: {e}"))?;

            let mut matched: Option<(IDXGIAdapter, IDXGIOutput1)> = None;
            let mut adapter_idx = 0u32;
            while let Ok(adapter1) = factory.EnumAdapters1(adapter_idx) {
                adapter_idx += 1;
                let mut out_idx = 0u32;
                while let Ok(output) = adapter1.EnumOutputs(out_idx) {
                    out_idx += 1;
                    if let Ok(desc) = output.GetDesc() {
                        let r = desc.DesktopCoordinates;
                        let rw = r.right - r.left;
                        let rh = r.bottom - r.top;
                        if r.left == mon.x && r.top == mon.y && rw == mon.width && rh == mon.height {
                            // Rotated displays (e.g. 90/270 deg portrait 1080x1920) expose unrotated
                            // DXGI textures whose dimensions mismatch staging -> silently black CopyResource.
                            // Delegate rotated monitors cleanly to DWM-composited GDI BitBlt.
                            if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY {
                                return Err(
                                    "Rotated monitor: use DWM-composited GDI capture".to_string(),
                                );
                            }
                            let adapter: IDXGIAdapter = adapter1
                                .cast()
                                .map_err(|e| format!("cast IDXGIAdapter failed: {e}"))?;
                            let out1: IDXGIOutput1 = output
                                .cast()
                                .map_err(|e| format!("cast IDXGIOutput1 failed: {e}"))?;
                            matched = Some((adapter, out1));
                            break;
                        }
                    }
                }
                if matched.is_some() {
                    break;
                }
            }

            let (adapter, out1) = matched.ok_or("No matching DXGI output for monitor")?;

            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let feature_levels = [D3D_FEATURE_LEVEL_11_0];
            // Direct3D 11 requires D3D_DRIVER_TYPE_UNKNOWN whenever a non-null adapter is provided.
            D3D11CreateDevice(
                Some(&adapter),
                D3D_DRIVER_TYPE_UNKNOWN,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| format!("D3D11CreateDevice failed: {e}"))?;

            let device = device.ok_or("no D3D11 device")?;
            let context = context.ok_or("no D3D11 context")?;

            let duplication = out1
                .DuplicateOutput(&device)
                .map_err(|e| format!("DuplicateOutput failed: {e}"))?;
            let dupl_desc = duplication.GetDesc();
            if dupl_desc.Rotation != DXGI_MODE_ROTATION_IDENTITY {
                return Err("Rotated DXGI duplication output: use GDI capture".to_string());
            }
            let width = dupl_desc.ModeDesc.Width.max(1);
            let height = dupl_desc.ModeDesc.Height.max(1);
            if width as i32 != mon.width || height as i32 != mon.height {
                return Err("DXGI mode dimensions mismatch monitor desktop bounds".to_string());
            }

            let tex_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&tex_desc, None, Some(&mut staging))
                .map_err(|e| format!("CreateTexture2D staging failed: {e}"))?;
            let staging = staging.ok_or("no staging texture")?;

            Ok(Self {
                _device: device,
                context,
                duplication,
                staging,
                width,
                height,
                last_frame: Vec::new(),
            })
        }
    }

    /// Returns `(bgra_slice, width, height, is_duplicate)`.
    fn capture(&mut self, timeout_ms: u32) -> Result<Option<(&[u8], u32, u32, bool)>, i32> {
        unsafe {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            match self
                .duplication
                .AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource)
            {
                Ok(()) => {}
                Err(e) => {
                    if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                        if !self.last_frame.is_empty() {
                            return Ok(Some((&self.last_frame, self.width, self.height, true)));
                        }
                        return Ok(None);
                    }
                    return Err(e.code().0);
                }
            }

            let copy_res = (|| -> Result<(), i32> {
                let res = resource.ok_or(-1)?;
                let src_tex: ID3D11Texture2D = res.cast().map_err(|e| e.code().0)?;
                let mut src_desc = D3D11_TEXTURE2D_DESC::default();
                src_tex.GetDesc(&mut src_desc);
                if src_desc.Width != self.width || src_desc.Height != self.height {
                    return Err(-2);
                }
                self.context.CopyResource(&self.staging, &src_tex);

                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(|e| e.code().0)?;

                let row_bytes = (self.width as usize) * 4;
                let total = row_bytes * (self.height as usize);
                if self.last_frame.len() != total {
                    self.last_frame.resize(total, 0);
                }
                let src_base = mapped.pData as *const u8;
                let pitch = mapped.RowPitch as usize;
                for y in 0..self.height as usize {
                    let src_row = std::slice::from_raw_parts(src_base.add(y * pitch), row_bytes);
                    let dst_row = &mut self.last_frame[y * row_bytes..(y + 1) * row_bytes];
                    dst_row.copy_from_slice(src_row);
                }
                self.context.Unmap(&self.staging, 0);
                Ok(())
            })();

            let _ = self.duplication.ReleaseFrame();
            copy_res?;
            Ok(Some((&self.last_frame, self.width, self.height, false)))
        }
    }
}

/// Detects an unwritten all-zero BGRA buffer (all 4 channels == 0 across 64 samples).
/// Real Windows DWM desktop frames always have opaque alpha (255) even on a solid black wallpaper.
fn is_frame_all_zero(bgra: &[u8]) -> bool {
    if bgra.len() < 4 {
        return true;
    }
    let pixels = bgra.len() / 4;
    let samples = 64usize.min(pixels);
    let step = (pixels / samples).max(1);
    for i in 0..samples {
        let idx = (i * step) * 4;
        if (bgra[idx] | bgra[idx + 1] | bgra[idx + 2] | bgra[idx + 3]) != 0 {
            return false;
        }
    }
    true
}

struct GdiScratch {
    mem_dc: HDC,
    dib: HBITMAP,
    old_obj: HGDIOBJ,
    bits_ptr: *mut u8,
    width: i32,
    height: i32,
}

unsafe impl Send for GdiScratch {}

impl GdiScratch {
    unsafe fn new(screen_dc: HDC, width: i32, height: i32) -> Result<Self, String> {
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_invalid() {
            return Err("CreateCompatibleDC failed".to_string());
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down 32-bit BGRA
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut raw_bits: *mut c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(
            mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut raw_bits,
            HANDLE::default(),
            0,
        )
        .map_err(|e| {
            let _ = DeleteDC(mem_dc);
            format!("CreateDIBSection failed: {e}")
        })?;
        if dib.is_invalid() || raw_bits.is_null() {
            let _ = DeleteObject(dib);
            let _ = DeleteDC(mem_dc);
            return Err("CreateDIBSection returned null buffer".to_string());
        }
        let old_obj = SelectObject(mem_dc, dib);
        Ok(Self {
            mem_dc,
            dib,
            old_obj,
            bits_ptr: raw_bits as *mut u8,
            width,
            height,
        })
    }
}

impl Drop for GdiScratch {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old_obj);
            let _ = DeleteObject(self.dib);
            let _ = DeleteDC(self.mem_dc);
        }
    }
}

/// Queries the live OS cursor with hotspot correction and returns `(hcursor, mon_rel_x, mon_rel_y, screen_x, screen_y)`.
unsafe fn query_cursor_for_monitor(
    mon: &MonitorDescriptor,
) -> Option<(windows::Win32::UI::WindowsAndMessaging::HCURSOR, i32, i32, i32, i32)> {
    let mut ci = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    if GetCursorInfo(&mut ci).is_err() || (ci.flags.0 & CURSOR_SHOWING.0) == 0 {
        return None;
    }
    let mut hot_x = 0i32;
    let mut hot_y = 0i32;
    let mut ii = ICONINFO::default();
    if GetIconInfo(ci.hCursor, &mut ii).is_ok() {
        hot_x = ii.xHotspot as i32;
        hot_y = ii.yHotspot as i32;
        if !ii.hbmMask.is_invalid() {
            let _ = DeleteObject(ii.hbmMask);
        }
        if !ii.hbmColor.is_invalid() {
            let _ = DeleteObject(ii.hbmColor);
        }
    }
    let cx = ci.ptScreenPos.x - mon.x - hot_x;
    let cy = ci.ptScreenPos.y - mon.y - hot_y;
    if cx >= -128 && cy >= -128 && cx < mon.width + 128 && cy < mon.height + 128 {
        Some((ci.hCursor, cx, cy, ci.ptScreenPos.x, ci.ptScreenPos.y))
    } else {
        None
    }
}

pub struct ScreenCapturer {
    monitor: MonitorDescriptor,
    dxgi: Option<DxgiDup>,
    dxgi_zero_streak: u32,
    gdi_scratch: Option<GdiScratch>,
    cursor_scratch: Option<GdiScratch>,
    last_cursor_pos: Option<(i32, i32)>,
    gdi_buf: Vec<u8>,
}

impl ScreenCapturer {
    pub fn new(monitor: MonitorDescriptor) -> Self {
        let dxgi = DxgiDup::try_create(&monitor).ok();
        Self {
            monitor,
            dxgi,
            dxgi_zero_streak: 0,
            gdi_scratch: None,
            cursor_scratch: None,
            last_cursor_pos: None,
            gdi_buf: Vec::new(),
        }
    }

    pub fn switch_monitor(&mut self, monitor: MonitorDescriptor) {
        self.monitor = monitor;
        self.dxgi = DxgiDup::try_create(&self.monitor).ok();
        self.dxgi_zero_streak = 0;
        self.gdi_scratch = None;
        self.last_cursor_pos = None;
    }

    /// Composites the live Windows hardware cursor onto a DXGI BGRA frame using a tiny 128x128 DIB
    /// patch (~15 us) so the remote viewer always sees the Host cursor even over a hardware plane.
    /// Returns `true` if the cursor moved since the previous frame.
    fn overlay_cursor_on_bgra(&mut self, bgra: &mut [u8], w: u32, h: u32) -> bool {
        const PATCH: i32 = 128;
        unsafe {
            let Some((hcursor, cx, cy, sx, sy)) = query_cursor_for_monitor(&self.monitor) else {
                let moved = self.last_cursor_pos.is_some();
                self.last_cursor_pos = None;
                return moved;
            };
            let moved = self.last_cursor_pos != Some((sx, sy));
            self.last_cursor_pos = Some((sx, sy));

            if self.cursor_scratch.is_none() {
                let screen_dc = GetDC(HWND::default());
                if !screen_dc.is_invalid() {
                    self.cursor_scratch = GdiScratch::new(screen_dc, PATCH, PATCH).ok();
                    let _ = ReleaseDC(HWND::default(), screen_dc);
                }
            }
            let Some(scratch) = self.cursor_scratch.as_ref() else {
                return moved;
            };

            let fw = w as i32;
            let fh = h as i32;
            let patch_x0 = cx.clamp(0, (fw - 1).max(0));
            let patch_y0 = cy.clamp(0, (fh - 1).max(0));
            let copy_w = (fw - patch_x0).clamp(0, PATCH) as usize;
            let copy_h = (fh - patch_y0).clamp(0, PATCH) as usize;
            if copy_w == 0 || copy_h == 0 {
                return moved;
            }

            let patch_stride = (PATCH as usize) * 4;
            let frame_stride = (w as usize) * 4;
            let dib_slice = std::slice::from_raw_parts_mut(
                scratch.bits_ptr,
                patch_stride * (PATCH as usize),
            );
            dib_slice.fill(0);
            for row in 0..copy_h {
                let src_off = ((patch_y0 as usize) + row) * frame_stride + (patch_x0 as usize) * 4;
                let dst_off = row * patch_stride;
                dib_slice[dst_off..dst_off + copy_w * 4]
                    .copy_from_slice(&bgra[src_off..src_off + copy_w * 4]);
            }

            let _ = DrawIconEx(
                scratch.mem_dc,
                cx - patch_x0,
                cy - patch_y0,
                hcursor,
                0,
                0,
                0,
                None,
                DI_NORMAL,
            );
            let _ = GdiFlush();

            let dib_out = std::slice::from_raw_parts(
                scratch.bits_ptr,
                patch_stride * (PATCH as usize),
            );
            for row in 0..copy_h {
                let dst_off = ((patch_y0 as usize) + row) * frame_stride + (patch_x0 as usize) * 4;
                let src_off = row * patch_stride;
                bgra[dst_off..dst_off + copy_w * 4]
                    .copy_from_slice(&dib_out[src_off..src_off + copy_w * 4]);
                for px in bgra[dst_off..dst_off + copy_w * 4].chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
            moved
        }
    }

    /// Captures the current screen frame into BGRA bytes. Uses DXGI Desktop Duplication first
    /// and seamlessly falls back to Win32 GDI CreateDIBSection BitBlt if DXGI is unavailable,
    /// returns unwritten all-zero buffers, or the monitor is rotated.
    pub fn capture_bgra(&mut self, timeout_ms: u32) -> Result<CapturedBgra, String> {
        let dxgi_result = if let Some(dx) = self.dxgi.as_mut() {
            Some(match dx.capture(timeout_ms) {
                Ok(Some((slice, w, h, is_duplicate))) => {
                    if is_frame_all_zero(slice) {
                        Ok(None)
                    } else {
                        Ok(Some((slice.to_vec(), w, h, is_duplicate)))
                    }
                }
                Ok(None) => Ok(None),
                Err(code) => Err(code),
            })
        } else {
            None
        };

        if let Some(res) = dxgi_result {
            match res {
                Ok(Some((mut data, w, h, mut is_duplicate))) => {
                    self.dxgi_zero_streak = 0;
                    let cursor_moved = self.overlay_cursor_on_bgra(&mut data, w, h);
                    if cursor_moved {
                        is_duplicate = false;
                    }
                    return Ok(CapturedBgra {
                        width: w,
                        height: h,
                        stride: (w as usize) * 4,
                        data,
                        is_duplicate,
                    });
                }
                Ok(None) => {
                    self.dxgi_zero_streak = self.dxgi_zero_streak.saturating_add(1);
                    if self.dxgi_zero_streak >= 3 {
                        self.dxgi = None;
                    }
                }
                Err(code) => {
                    if code == DXGI_ERROR_ACCESS_LOST.0 {
                        self.dxgi = DxgiDup::try_create(&self.monitor).ok();
                    } else {
                        self.dxgi = None;
                    }
                }
            }
        }
        self.capture_gdi()
    }

    fn capture_gdi(&mut self) -> Result<CapturedBgra, String> {
        unsafe {
            let w = self.monitor.width.max(1);
            let h = self.monitor.height.max(1);
            let screen_dc = GetDC(HWND::default());
            if screen_dc.is_invalid() {
                return Err("GetDC failed".to_string());
            }

            let need_recreate = self
                .gdi_scratch
                .as_ref()
                .map(|s| s.width != w || s.height != h)
                .unwrap_or(true);
            if need_recreate {
                self.gdi_scratch = None;
                match GdiScratch::new(screen_dc, w, h) {
                    Ok(s) => self.gdi_scratch = Some(s),
                    Err(e) => {
                        let _ = ReleaseDC(HWND::default(), screen_dc);
                        return Err(e);
                    }
                }
            }

            let had_cached = self.gdi_scratch.is_some() && !need_recreate;
            let scratch = self.gdi_scratch.as_ref().unwrap();
            let mut blt_ok = BitBlt(
                scratch.mem_dc,
                0,
                0,
                w,
                h,
                screen_dc,
                self.monitor.x,
                self.monitor.y,
                SRCCOPY,
            );
            if blt_ok.is_err() && had_cached {
                self.gdi_scratch = None;
                if let Ok(fresh) = GdiScratch::new(screen_dc, w, h) {
                    self.gdi_scratch = Some(fresh);
                    let fresh_ref = self.gdi_scratch.as_ref().unwrap();
                    blt_ok = BitBlt(
                        fresh_ref.mem_dc,
                        0,
                        0,
                        w,
                        h,
                        screen_dc,
                        self.monitor.x,
                        self.monitor.y,
                        SRCCOPY,
                    );
                }
            }

            let scratch = self.gdi_scratch.as_ref().ok_or_else(|| {
                let _ = ReleaseDC(HWND::default(), screen_dc);
                "GdiScratch unavailable after retry".to_string()
            })?;

            // Overlay cursor onto captured frame with exact hotspot alignment
            if let Some((hcursor, cx, cy, sx, sy)) = query_cursor_for_monitor(&self.monitor) {
                self.last_cursor_pos = Some((sx, sy));
                let _ = DrawIconEx(
                    scratch.mem_dc,
                    cx,
                    cy,
                    hcursor,
                    0,
                    0,
                    0,
                    None,
                    DI_NORMAL,
                );
            }

            let _ = GdiFlush();
            let _ = ReleaseDC(HWND::default(), screen_dc);

            if let Err(e) = blt_ok {
                self.gdi_scratch = None;
                return Err(format!(
                    "GDI BitBlt failed (mon={}x{} @ {},{}): {e}",
                    w, h, self.monitor.x, self.monitor.y
                ));
            }

            let row_bytes = (w as usize) * 4;
            let total = row_bytes * (h as usize);
            if self.gdi_buf.len() != total {
                self.gdi_buf.resize(total, 0);
            }
            let src_slice = std::slice::from_raw_parts(scratch.bits_ptr, total);
            self.gdi_buf.copy_from_slice(src_slice);
            for px in self.gdi_buf.chunks_exact_mut(4) {
                px[3] = 255;
            }

            Ok(CapturedBgra {
                width: w as u32,
                height: h as u32,
                stride: row_bytes,
                data: self.gdi_buf.clone(),
                is_duplicate: false,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_win32::enumerate_monitors;

    #[test]
    fn test_all_zero_frame_detector() {
        assert!(is_frame_all_zero(&[]));
        assert!(is_frame_all_zero(&vec![0u8; 640 * 480 * 4]));
        let mut opaque_black = vec![0u8; 640 * 480 * 4];
        for px in opaque_black.chunks_exact_mut(4) {
            px[3] = 255;
        }
        assert!(!is_frame_all_zero(&opaque_black));
    }

    #[test]
    fn test_windows_gdi_and_screen_capturer_consecutive_frames() {
        // 1. Deterministic CreateDIBSection + BitBlt + GdiFlush + top-down BGRA readback test
        //    (works identically on headless Windows CI runners and minimized RDP sessions).
        unsafe {
            let (tw, th) = (320i32, 240i32);
            let screen_dc = GetDC(HWND::default());
            assert!(!screen_dc.is_invalid(), "GetDC(NULL) must return a valid DC");
            let src = GdiScratch::new(screen_dc, tw, th).expect("create source DIB scratch");
            let dst = GdiScratch::new(screen_dc, tw, th).expect("create dest DIB scratch");
            let _ = ReleaseDC(HWND::default(), screen_dc);

            let total = (tw as usize) * (th as usize) * 4;
            let src_pixels = std::slice::from_raw_parts_mut(src.bits_ptr, total);
            for (i, px) in src_pixels.chunks_exact_mut(4).enumerate() {
                px[0] = (i % 251) as u8; // B
                px[1] = 140;             // G
                px[2] = 210;             // R
                px[3] = 255;             // A
            }
            let _ = GdiFlush();
            BitBlt(dst.mem_dc, 0, 0, tw, th, src.mem_dc, 0, 0, SRCCOPY)
                .expect("in-memory DIB BitBlt must succeed");
            let _ = GdiFlush();

            let dst_pixels = std::slice::from_raw_parts(dst.bits_ptr, total);
            assert!(!is_frame_all_zero(dst_pixels));
            assert_eq!(&dst_pixels[0..3], &[0, 140, 210]);
            assert_eq!(&dst_pixels[400..403], &[100, 140, 210]);
        }

        // 2. Verify cursor overlay helper never panics across consecutive frames
        let mon = enumerate_monitors()
            .into_iter()
            .next()
            .expect("at least one monitor descriptor");
        let mut cap = ScreenCapturer::new(mon.clone());
        let mut synthetic = vec![200u8; 320 * 240 * 4];
        for _ in 0..3 {
            let _ = cap.overlay_cursor_on_bgra(&mut synthetic, 320, 240);
        }

        // 3. Live screen_dc BitBlt + DXGI hybrid check when an interactive desktop surface is present
        let expected_len = (mon.width.max(1) as usize) * (mon.height.max(1) as usize) * 4;
        let first = match cap.capture_gdi() {
            Ok(f) => f,
            Err(e) if e.contains("0x80070006") => {
                eprintln!(
                    "[TEST] Headless/minimized desktop surface ({e}), skipping live screen_dc BitBlt"
                );
                return;
            }
            Err(e) => panic!("capture_gdi frame 0 failed: {e}"),
        };
        assert_eq!(first.width, mon.width.max(1) as u32);
        assert_eq!(first.height, mon.height.max(1) as u32);
        assert_eq!(first.data.len(), expected_len);
        assert!(!is_frame_all_zero(&first.data));

        for i in 1..3 {
            let f = cap
                .capture_gdi()
                .unwrap_or_else(|e| panic!("capture_gdi frame {i} failed: {e}"));
            assert_eq!(f.width, mon.width.max(1) as u32);
            assert_eq!(f.height, mon.height.max(1) as u32);
            assert_eq!(f.data.len(), expected_len);
            assert!(!is_frame_all_zero(&f.data));
        }

        for i in 0..3 {
            let f = cap
                .capture_bgra(50)
                .unwrap_or_else(|e| panic!("capture_bgra frame {i} failed: {e}"));
            assert_eq!(f.width, mon.width.max(1) as u32);
            assert_eq!(f.height, mon.height.max(1) as u32);
            assert_eq!(f.data.len(), expected_len);
            assert!(!is_frame_all_zero(&f.data));
        }
    }
}
