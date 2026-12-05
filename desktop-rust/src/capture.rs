use std::mem::size_of;

use windows::core::Interface;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, CURSORINFO, CURSOR_SHOWING, DI_NORMAL,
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
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let feature_levels = [D3D_FEATURE_LEVEL_11_0];
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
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
            let dxgi_device: IDXGIDevice = device
                .cast()
                .map_err(|e| format!("cast IDXGIDevice failed: {e}"))?;
            let adapter: IDXGIAdapter = dxgi_device
                .GetAdapter()
                .map_err(|e| format!("GetAdapter failed: {e}"))?;

            let mut selected_out1: Option<IDXGIOutput1> = None;
            let mut fallback_out1: Option<IDXGIOutput1> = None;
            let mut idx = 0u32;
            while let Ok(output) = adapter.EnumOutputs(idx) {
                idx += 1;
                if let Ok(desc) = output.GetDesc() {
                    if let Ok(out1) = output.cast::<IDXGIOutput1>() {
                        if fallback_out1.is_none() {
                            fallback_out1 = Some(out1.clone());
                        }
                        let r = desc.DesktopCoordinates;
                        if r.left == mon.x && r.top == mon.y {
                            selected_out1 = Some(out1);
                            break;
                        }
                    }
                }
            }
            let out1 = selected_out1
                .or(fallback_out1)
                .ok_or("no DXGI outputs found")?;

            let duplication = out1
                .DuplicateOutput(&device)
                .map_err(|e| format!("DuplicateOutput failed: {e}"))?;
            let dupl_desc = duplication.GetDesc();
            let width = dupl_desc.ModeDesc.Width.max(1);
            let height = dupl_desc.ModeDesc.Height.max(1);

            let tex_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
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

    fn capture(&mut self, timeout_ms: u32) -> Result<Option<(&[u8], u32, u32)>, i32> {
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
                            return Ok(Some((&self.last_frame, self.width, self.height)));
                        }
                        return Ok(None);
                    }
                    return Err(e.code().0);
                }
            }

            let copy_res = (|| -> Result<(), i32> {
                let res = resource.ok_or(-1)?;
                let src_tex: ID3D11Texture2D = res.cast().map_err(|e| e.code().0)?;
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
            Ok(Some((&self.last_frame, self.width, self.height)))
        }
    }
}

pub struct ScreenCapturer {
    monitor: MonitorDescriptor,
    dxgi: Option<DxgiDup>,
    gdi_buf: Vec<u8>,
}

impl ScreenCapturer {
    pub fn new(monitor: MonitorDescriptor) -> Self {
        let dxgi = DxgiDup::try_create(&monitor).ok();
        Self {
            monitor,
            dxgi,
            gdi_buf: Vec::new(),
        }
    }

    pub fn switch_monitor(&mut self, monitor: MonitorDescriptor) {
        self.monitor = monitor;
        self.dxgi = DxgiDup::try_create(&self.monitor).ok();
    }

    /// Captures the current screen frame into BGRA bytes. Uses DXGI Desktop Duplication first
    /// and seamlessly falls back to Win32 GDI BitBlt if DXGI is unavailable (e.g., RDP/headless).
    pub fn capture_bgra(&mut self, timeout_ms: u32) -> Result<CapturedBgra, String> {
        if let Some(dx) = self.dxgi.as_mut() {
            match dx.capture(timeout_ms) {
                Ok(Some((slice, w, h))) => {
                    return Ok(CapturedBgra {
                        width: w,
                        height: h,
                        stride: (w as usize) * 4,
                        data: slice.to_vec(),
                    });
                }
                Ok(None) => {
                    // First frame not yet available via DXGI timeout — fall through to GDI once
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
            let mem_dc = CreateCompatibleDC(screen_dc);
            let bmp = CreateCompatibleBitmap(screen_dc, w, h);
            let old = SelectObject(mem_dc, bmp);

            let blt_ok = BitBlt(mem_dc, 0, 0, w, h, screen_dc, self.monitor.x, self.monitor.y, SRCCOPY);

            // Overlay cursor onto captured frame
            let mut ci = CURSORINFO {
                cbSize: size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut ci).is_ok() && (ci.flags.0 & CURSOR_SHOWING.0) != 0 {
                let cx = ci.ptScreenPos.x - self.monitor.x;
                let cy = ci.ptScreenPos.y - self.monitor.y;
                if cx >= -32 && cy >= -32 && cx < w + 32 && cy < h + 32 {
                    let _ = DrawIconEx(mem_dc, cx, cy, ci.hCursor, 0, 0, 0, None, DI_NORMAL);
                }
            }

            let row_bytes = (w as usize) * 4;
            let total = row_bytes * (h as usize);
            if self.gdi_buf.len() != total {
                self.gdi_buf.resize(total, 0);
            }

            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down BGRA
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let lines = GetDIBits(
                mem_dc,
                bmp,
                0,
                h as u32,
                Some(self.gdi_buf.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            );

            let _ = SelectObject(mem_dc, old);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);

            if blt_ok.is_err() || lines == 0 {
                return Err("GDI BitBlt/GetDIBits failed".to_string());
            }

            Ok(CapturedBgra {
                width: w as u32,
                height: h as u32,
                stride: row_bytes,
                data: self.gdi_buf.clone(),
            })
        }
    }
}
