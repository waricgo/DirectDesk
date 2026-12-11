use std::mem::ManuallyDrop;
use std::sync::Once;

use crate::media_types::{bgra_to_nv12_scaled, CapturedBgra, DecodedRgbaFrame};

use windows::core::{GUID, Interface, VARIANT};
use windows::Win32::Media::MediaFoundation::{
    ICodecAPI, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFStartup, MFVideoFormat_H264, MFVideoFormat_NV12,
    MFMediaType_Video, MFSTARTUP_NOSOCKET, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_OUTPUT_DATA_BUFFER, MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE,
    MF_MT_MPEG2_PROFILE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_VERSION, MFVideoArea,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

// Built-in Windows H.264 Encoder & Decoder MFT CLSIDs
const CLSID_CMS_H264_ENCODER_MFT: GUID = GUID::from_u128(0x6ca50344_051a_4ded_9779_a43305165e35);
const CLSID_CMS_H264_DECODER_MFT: GUID = GUID::from_u128(0x62ce7e72_4c71_4d20_b15d_452831a87d9d);

// CodecAPI GUIDs for ultra-low-latency streaming
const CODECAPI_AV_LOW_LATENCY_MODE: GUID = GUID::from_u128(0x9c27891a_ed7a_40e1_88e8_b22727a024ee);
const CODECAPI_AV_ENC_VIDEO_FORCE_KEY_FRAME: GUID =
    GUID::from_u128(0x398c1b98_8353_475a_9ef2_8f265d260345);
const CODECAPI_AV_ENC_MPV_GOP_SIZE: GUID = GUID::from_u128(0x95f31b26_95a4_41aa_9303_246a7fc6eef1);

const MF_VIDEO_INTERLACE_PROGRESSIVE: u32 = 2;
const H264_PROFILE_BASELINE: u32 = 66;

static MF_INIT: Once = Once::new();

pub fn ensure_mf_initialized() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    MF_INIT.call_once(|| unsafe {
        let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
    });
}

#[inline]
fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

#[inline]
fn unpack_u64(val: u64) -> (u32, u32) {
    ((val >> 32) as u32, (val & 0xffff_ffff) as u32)
}

pub struct MfH264Encoder {
    mft: IMFTransform,
    codec_api: Option<ICodecAPI>,
    pub width: u32,
    pub height: u32,
    #[allow(dead_code)]
    pub fps: u32,
    #[allow(dead_code)]
    pub bitrate_bps: u32,
    sps_pps: Vec<u8>,
    frame_duration_100ns: i64,
    nv12_buf: Vec<u8>,
}

impl MfH264Encoder {
    pub fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> Result<Self, String> {
        ensure_mf_initialized();
        let fps = fps.clamp(15, 60);
        unsafe {
            let mft: IMFTransform =
                CoCreateInstance(&CLSID_CMS_H264_ENCODER_MFT, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("CoCreateInstance H264Encoder failed: {e}"))?;

            if let Ok(attrs) = mft.GetAttributes() {
                let _ = attrs.SetUINT32(&CODECAPI_AV_LOW_LATENCY_MODE, 1);
            }
            let codec_api = mft.cast::<ICodecAPI>().ok();
            if let Some(api) = &codec_api {
                if api
                    .SetValue(&CODECAPI_AV_LOW_LATENCY_MODE, &VARIANT::from(1u32))
                    .is_err()
                {
                    let _ = api.SetValue(&CODECAPI_AV_LOW_LATENCY_MODE, &VARIANT::from(true));
                }
                let _ = api.SetValue(&CODECAPI_AV_ENC_MPV_GOP_SIZE, &VARIANT::from(fps * 5));
            }

            // 1. Output type MUST be set BEFORE input type on CMSH264EncoderMFT
            let out_type: IMFMediaType =
                MFCreateMediaType().map_err(|e| format!("MFCreateMediaType out: {e}"))?;
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("SetGUID major out: {e}"))?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| format!("SetGUID subtype out: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)
                .map_err(|e| format!("SetUINT32 bitrate: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MF_VIDEO_INTERLACE_PROGRESSIVE)
                .map_err(|e| format!("SetUINT32 interlace out: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
                .map_err(|e| format!("SetUINT64 frame_size out: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
                .map_err(|e| format!("SetUINT64 frame_rate out: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
                .map_err(|e| format!("SetUINT64 par out: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_MPEG2_PROFILE, H264_PROFILE_BASELINE)
                .map_err(|e| format!("SetUINT32 profile: {e}"))?;

            if mft.SetOutputType(0, &out_type, 0).is_err() {
                let _ = out_type.DeleteItem(&MF_MT_MPEG2_PROFILE);
                mft.SetOutputType(0, &out_type, 0)
                    .map_err(|e| format!("Encoder SetOutputType({width}x{height}) failed: {e}"))?;
            }

            // 2. Input type (NV12)
            let in_type: IMFMediaType =
                MFCreateMediaType().map_err(|e| format!("MFCreateMediaType in: {e}"))?;
            in_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("SetGUID major in: {e}"))?;
            in_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(|e| format!("SetGUID subtype in: {e}"))?;
            in_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MF_VIDEO_INTERLACE_PROGRESSIVE)
                .map_err(|e| format!("SetUINT32 interlace in: {e}"))?;
            in_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
                .map_err(|e| format!("SetUINT64 frame_size in: {e}"))?;
            in_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
                .map_err(|e| format!("SetUINT64 frame_rate in: {e}"))?;
            in_type
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
                .map_err(|e| format!("SetUINT64 par in: {e}"))?;

            mft.SetInputType(0, &in_type, 0)
                .map_err(|e| format!("Encoder SetInputType failed: {e}"))?;

            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

            // Cache sequence header (SPS + PPS) if exposed by MFT
            let mut sps_pps = Vec::new();
            if let Ok(curr_out) = mft.GetOutputCurrentType(0) {
                if let Ok(len) = curr_out.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) {
                    if len > 0 {
                        let mut buf = vec![0u8; len as usize];
                        if curr_out
                            .GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut buf, None)
                            .is_ok()
                        {
                            sps_pps = buf;
                        }
                    }
                }
            }

            Ok(Self {
                mft,
                codec_api,
                width,
                height,
                fps,
                bitrate_bps,
                sps_pps,
                frame_duration_100ns: 10_000_000 / (fps as i64),
                nv12_buf: Vec::new(),
            })
        }
    }

    pub fn encode_bgra(
        &mut self,
        bgra: &CapturedBgra,
        timestamp_100ns: i64,
        force_keyframe: bool,
    ) -> Result<Vec<u8>, String> {
        let mut nv12 = std::mem::take(&mut self.nv12_buf);
        bgra_to_nv12_scaled(
            &bgra.data,
            bgra.stride,
            bgra.width,
            bgra.height,
            &mut nv12,
            self.width,
            self.height,
        );
        let res = self.encode_nv12(&nv12, timestamp_100ns, force_keyframe);
        self.nv12_buf = nv12;
        res
    }

    pub fn encode_nv12(
        &mut self,
        nv12: &[u8],
        timestamp_100ns: i64,
        force_keyframe: bool,
    ) -> Result<Vec<u8>, String> {
        unsafe {
            if force_keyframe {
                if let Some(api) = &self.codec_api {
                    let _ = api.SetValue(
                        &CODECAPI_AV_ENC_VIDEO_FORCE_KEY_FRAME,
                        &VARIANT::from(1u32),
                    );
                }
            }

            let sample: IMFSample =
                MFCreateSample().map_err(|e| format!("MFCreateSample in: {e}"))?;
            let buffer: IMFMediaBuffer = MFCreateMemoryBuffer(nv12.len() as u32)
                .map_err(|e| format!("MFCreateMemoryBuffer in: {e}"))?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            buffer
                .Lock(&mut ptr, None, None)
                .map_err(|e| format!("Buffer Lock in: {e}"))?;
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), ptr, nv12.len());
            let _ = buffer.Unlock();
            let _ = buffer.SetCurrentLength(nv12.len() as u32);
            sample
                .AddBuffer(&buffer)
                .map_err(|e| format!("AddBuffer in: {e}"))?;
            let _ = sample.SetSampleTime(timestamp_100ns);
            let _ = sample.SetSampleDuration(self.frame_duration_100ns);

            if let Err(e) = self.mft.ProcessInput(0, &sample, 0) {
                if e.code() != MF_E_NOTACCEPTING {
                    return Err(format!("Encoder ProcessInput failed: {e}"));
                }
            }

            let out_info = self
                .mft
                .GetOutputStreamInfo(0)
                .map_err(|e| format!("GetOutputStreamInfo failed: {e}"))?;
            let mft_provides_samples = (out_info.dwFlags & 0x0000_0100) != 0
                || (out_info.dwFlags & 0x0000_0200) != 0;

            let mut out_bytes = Vec::new();
            loop {
                let mut out_sample_opt: Option<IMFSample> = None;
                if !mft_provides_samples {
                    let s = MFCreateSample().map_err(|e| format!("MFCreateSample out: {e}"))?;
                    let alloc_sz = out_info.cbSize.max(512 * 1024);
                    let b = MFCreateMemoryBuffer(alloc_sz)
                        .map_err(|e| format!("MFCreateMemoryBuffer out: {e}"))?;
                    s.AddBuffer(&b)
                        .map_err(|e| format!("AddBuffer out: {e}"))?;
                    out_sample_opt = Some(s);
                }

                let mut odb = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(out_sample_opt),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status = 0u32;
                let res = self.mft.ProcessOutput(0, &mut odb, &mut status);
                let [buf_item] = odb;
                let out_sample = ManuallyDrop::into_inner(buf_item.pSample);
                let _out_events = ManuallyDrop::into_inner(buf_item.pEvents);
                match res {
                    Ok(()) => {
                        if let Some(sample_out) = out_sample.as_ref() {
                            if let Ok(buf) = sample_out.ConvertToContiguousBuffer() {
                                let mut p: *mut u8 = std::ptr::null_mut();
                                let mut cur_len = 0u32;
                                if buf.Lock(&mut p, None, Some(&mut cur_len)).is_ok() {
                                    let slice =
                                        std::slice::from_raw_parts(p, cur_len as usize);
                                    if !slice.is_empty() {
                                        if contains_idr_without_sps(slice) && !self.sps_pps.is_empty()
                                        {
                                            out_bytes.extend_from_slice(&self.sps_pps);
                                        }
                                        out_bytes.extend_from_slice(slice);
                                    }
                                    let _ = buf.Unlock();
                                }
                            }
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => continue,
                    Err(e) => return Err(format!("Encoder ProcessOutput failed: {e}")),
                }
            }

            Ok(out_bytes)
        }
    }
}

fn contains_idr_without_sps(annex_b: &[u8]) -> bool {
    let mut has_sps = false;
    let mut has_idr = false;
    let mut i = 0usize;
    while i + 4 < annex_b.len() {
        let sc_len = if annex_b[i] == 0 && annex_b[i + 1] == 0 && annex_b[i + 2] == 1 {
            3
        } else if annex_b[i] == 0
            && annex_b[i + 1] == 0
            && annex_b[i + 2] == 0
            && annex_b[i + 3] == 1
        {
            4
        } else {
            i += 1;
            continue;
        };
        let nal_idx = i + sc_len;
        if nal_idx < annex_b.len() {
            let nal_type = annex_b[nal_idx] & 0x1f;
            if nal_type == 7 {
                has_sps = true;
            } else if nal_type == 5 {
                has_idr = true;
            }
        }
        i = nal_idx + 1;
    }
    has_idr && !has_sps
}

// DecodedRgbaFrame is defined in crate::media_types

pub struct MfH264Decoder {
    mft: IMFTransform,
    coded_w: u32,
    coded_h: u32,
    display_w: u32,
    display_h: u32,
    stride: usize,
    mft_provides_samples: bool,
    out_buf_size: u32,
}

impl MfH264Decoder {
    pub fn new() -> Result<Self, String> {
        ensure_mf_initialized();
        unsafe {
            let mft: IMFTransform =
                CoCreateInstance(&CLSID_CMS_H264_DECODER_MFT, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("CoCreateInstance H264Decoder failed: {e}"))?;

            // Enable low-latency 0-frame-reorder mode BEFORE setting media types.
            // CMSH264DecoderMFT requires CODECAPI_AVLowLatencyMode via ICodecAPI as VT_UI4 = 1.
            if let Ok(attrs) = mft.GetAttributes() {
                let _ = attrs.SetUINT32(&CODECAPI_AV_LOW_LATENCY_MODE, 1);
            }
            if let Ok(api) = mft.cast::<ICodecAPI>() {
                let _ = api.SetValue(&CODECAPI_AV_LOW_LATENCY_MODE, &VARIANT::from(1u32));
            }

            let in_type: IMFMediaType =
                MFCreateMediaType().map_err(|e| format!("MFCreateMediaType dec in: {e}"))?;
            in_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("dec SetGUID major: {e}"))?;
            in_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| format!("dec SetGUID subtype: {e}"))?;
            in_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MF_VIDEO_INTERLACE_PROGRESSIVE)
                .map_err(|e| format!("dec SetUINT32 interlace: {e}"))?;
            in_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(1920, 1080))
                .map_err(|e| format!("dec SetUINT64 frame_size: {e}"))?;

            mft.SetInputType(0, &in_type, 0)
                .map_err(|e| format!("Decoder SetInputType failed: {e}"))?;

            let mut dec = Self {
                mft,
                coded_w: 1920,
                coded_h: 1080,
                display_w: 1920,
                display_h: 1080,
                stride: 1920,
                mft_provides_samples: false,
                out_buf_size: 1920 * 1088 * 3 / 2,
            };
            dec.configure_nv12_output()?;
            let _ = dec.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = dec.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            Ok(dec)
        }
    }

    fn configure_nv12_output(&mut self) -> Result<(), String> {
        unsafe {
            let mut idx = 0u32;
            let mut chosen: Option<IMFMediaType> = None;
            while let Ok(mt) = self.mft.GetOutputAvailableType(0, idx) {
                idx += 1;
                if let Ok(sub) = mt.GetGUID(&MF_MT_SUBTYPE) {
                    if sub == MFVideoFormat_NV12 {
                        chosen = Some(mt);
                        break;
                    }
                }
            }
            let mt = chosen.ok_or("NV12 output type not available on H264 decoder")?;
            self.mft
                .SetOutputType(0, &mt, 0)
                .map_err(|e| format!("Decoder SetOutputType NV12 failed: {e}"))?;

            if let Ok(cur) = self.mft.GetOutputCurrentType(0) {
                if let Ok(packed) = cur.GetUINT64(&MF_MT_FRAME_SIZE) {
                    let (w, h) = unpack_u64(packed);
                    if w > 0 && h > 0 {
                        self.coded_w = w;
                        self.coded_h = h;
                        self.display_w = w;
                        self.display_h = h;
                        self.stride = w as usize;
                    }
                }
                if let Ok(st) = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE) {
                    let signed = st as i32;
                    if signed.unsigned_abs() >= self.coded_w {
                        self.stride = signed.unsigned_abs() as usize;
                    }
                }
                let mut area = MFVideoArea::default();
                let area_bytes = std::slice::from_raw_parts_mut(
                    &mut area as *mut MFVideoArea as *mut u8,
                    std::mem::size_of::<MFVideoArea>(),
                );
                if cur
                    .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, area_bytes, None)
                    .is_ok()
                {
                    if area.Area.cx > 0 && area.Area.cy > 0 {
                        self.display_w = (area.Area.cx as u32).min(self.coded_w);
                        self.display_h = (area.Area.cy as u32).min(self.coded_h);
                    }
                }
            }

            if let Ok(info) = self.mft.GetOutputStreamInfo(0) {
                self.mft_provides_samples =
                    (info.dwFlags & 0x0000_0100) != 0 || (info.dwFlags & 0x0000_0200) != 0;
                self.out_buf_size = info
                    .cbSize
                    .max((self.stride * self.coded_h as usize * 3 / 2) as u32);
            }
            Ok(())
        }
    }

    pub fn flush(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn decode_annex_b(
        &mut self,
        annex_b: &[u8],
        timestamp_100ns: i64,
    ) -> Result<Option<DecodedRgbaFrame>, String> {
        self.decode_annex_b_into(annex_b, timestamp_100ns, true, &mut None)
    }

    pub fn decode_annex_b_into(
        &mut self,
        annex_b: &[u8],
        timestamp_100ns: i64,
        convert_rgba: bool,
        recycle: &mut Option<Vec<u8>>,
    ) -> Result<Option<DecodedRgbaFrame>, String> {
        if annex_b.is_empty() {
            return Ok(None);
        }
        unsafe {
            let sample: IMFSample =
                MFCreateSample().map_err(|e| format!("dec MFCreateSample: {e}"))?;
            let buffer: IMFMediaBuffer = MFCreateMemoryBuffer(annex_b.len() as u32)
                .map_err(|e| format!("dec MFCreateMemoryBuffer: {e}"))?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            buffer
                .Lock(&mut ptr, None, None)
                .map_err(|e| format!("dec Lock: {e}"))?;
            std::ptr::copy_nonoverlapping(annex_b.as_ptr(), ptr, annex_b.len());
            let _ = buffer.Unlock();
            let _ = buffer.SetCurrentLength(annex_b.len() as u32);
            sample
                .AddBuffer(&buffer)
                .map_err(|e| format!("dec AddBuffer: {e}"))?;
            let _ = sample.SetSampleTime(timestamp_100ns);

            let mut latest: Option<DecodedRgbaFrame> = None;

            if let Err(e) = self.mft.ProcessInput(0, &sample, 0) {
                if e.code() == MF_E_NOTACCEPTING {
                    latest = self.drain_outputs_into(convert_rgba, recycle)?;
                    let _ = self.mft.ProcessInput(0, &sample, 0);
                } else {
                    return Err(format!("Decoder ProcessInput failed: {e}"));
                }
            }

            if let Some(frame) = self.drain_outputs_into(convert_rgba, recycle)? {
                latest = Some(frame);
            }
            Ok(latest)
        }
    }

    fn drain_outputs_into(
        &mut self,
        convert_rgba: bool,
        recycle: &mut Option<Vec<u8>>,
    ) -> Result<Option<DecodedRgbaFrame>, String> {
        unsafe {
            let mut latest_sample: Option<(IMFSample, usize, usize, u32, u32)> = None;
            for _ in 0..8 {
                let mut out_sample_opt: Option<IMFSample> = None;
                if !self.mft_provides_samples {
                    let s = MFCreateSample().map_err(|e| format!("dec out sample: {e}"))?;
                    let b = MFCreateMemoryBuffer(self.out_buf_size.max(512 * 1024))
                        .map_err(|e| format!("dec out buffer: {e}"))?;
                    s.AddBuffer(&b)
                        .map_err(|e| format!("dec out AddBuffer: {e}"))?;
                    out_sample_opt = Some(s);
                }

                let mut odb = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(out_sample_opt),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status = 0u32;
                let res = self.mft.ProcessOutput(0, &mut odb, &mut status);
                let [buf_item] = odb;
                let out_sample = ManuallyDrop::into_inner(buf_item.pSample);
                let _out_events = ManuallyDrop::into_inner(buf_item.pEvents);
                match res {
                    Ok(()) => {
                        if let Some(sample_out) = out_sample {
                            latest_sample = Some((
                                sample_out,
                                self.stride,
                                self.coded_h as usize,
                                self.display_w,
                                self.display_h,
                            ));
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.configure_nv12_output()?;
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                    Err(e) => return Err(format!("Decoder ProcessOutput failed: {e}")),
                }
            }

            if !convert_rgba {
                return Ok(None);
            }

            if let Some((sample_out, stride, coded_h, disp_w, disp_h)) = latest_sample {
                if let Ok(buf) = sample_out.ConvertToContiguousBuffer() {
                    let mut p: *mut u8 = std::ptr::null_mut();
                    let mut cur_len = 0u32;
                    if buf.Lock(&mut p, None, Some(&mut cur_len)).is_ok() {
                        let slice = std::slice::from_raw_parts(p, cur_len as usize);
                        let mut rgba = recycle.take().unwrap_or_default();
                        nv12_to_rgba_into(
                            slice,
                            stride,
                            coded_h,
                            disp_w as usize,
                            disp_h as usize,
                            &mut rgba,
                        );
                        let _ = buf.Unlock();
                        return Ok(Some(DecodedRgbaFrame {
                            width: disp_w,
                            height: disp_h,
                            rgba,
                        }));
                    }
                }
            }
            Ok(None)
        }
    }
}

#[inline(always)]
fn write_yuv_to_rgba_pixel(dst: &mut [u8], y_byte: u8, r_uv: i32, g_uv: i32, b_uv: i32) {
    let yv = (y_byte as i32 - 16).max(0);
    let c = 298 * yv;
    dst[0] = ((c + r_uv) >> 8).clamp(0, 255) as u8;
    dst[1] = ((c + g_uv) >> 8).clamp(0, 255) as u8;
    dst[2] = ((c + b_uv) >> 8).clamp(0, 255) as u8;
    dst[3] = 255;
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn nv12_to_rgba(
    nv12: &[u8],
    stride: usize,
    coded_h: usize,
    disp_w: usize,
    disp_h: usize,
) -> Vec<u8> {
    let mut rgba = Vec::new();
    nv12_to_rgba_into(nv12, stride, coded_h, disp_w, disp_h, &mut rgba);
    rgba
}

pub fn nv12_to_rgba_into(
    nv12: &[u8],
    stride: usize,
    coded_h: usize,
    disp_w: usize,
    disp_h: usize,
    rgba: &mut Vec<u8>,
) {
    let needed = disp_w * disp_h * 4;
    if rgba.len() != needed {
        rgba.resize(needed, 255);
    }
    if disp_w == 0 || disp_h == 0 || stride < disp_w || stride < 2 {
        return;
    }
    let uv_offset = stride * coded_h;
    let uv_rows = disp_h.div_ceil(2);
    if nv12.len() < uv_offset + stride * (disp_h / 2) {
        return;
    }
    let y_plane = &nv12[..uv_offset];
    let uv_plane = &nv12[uv_offset..];
    let max_uv_idx = stride - 2;
    let row_bytes = disp_w * 4;
    let even_w = disp_w & !1;
    let even_h = disp_h & !1;

    // Process 2x2 luma blocks per chroma pair for 4x fewer UV lookups
    for y in (0..even_h).step_by(2) {
        let uv_row_idx = (y / 2).min(uv_rows.saturating_sub(1));
        let uv_start = uv_row_idx * stride;
        if uv_start + stride > uv_plane.len() {
            break;
        }
        let y_row0 = &y_plane[y * stride..y * stride + disp_w];
        let y_row1 = &y_plane[(y + 1) * stride..(y + 1) * stride + disp_w];
        let uv_row = &uv_plane[uv_start..uv_start + stride];
        let (dst_top_all, dst_bot_all) =
            rgba[y * row_bytes..(y + 2) * row_bytes].split_at_mut(row_bytes);

        let mut x = 0usize;
        while x < even_w {
            let u = uv_row[x] as i32 - 128;
            let v = uv_row[x + 1] as i32 - 128;
            let r_uv = 409 * v + 128;
            let g_uv = -100 * u - 208 * v + 128;
            let b_uv = 516 * u + 128;

            let o = x * 4;
            write_yuv_to_rgba_pixel(&mut dst_top_all[o..o + 4], y_row0[x], r_uv, g_uv, b_uv);
            write_yuv_to_rgba_pixel(&mut dst_top_all[o + 4..o + 8], y_row0[x + 1], r_uv, g_uv, b_uv);
            write_yuv_to_rgba_pixel(&mut dst_bot_all[o..o + 4], y_row1[x], r_uv, g_uv, b_uv);
            write_yuv_to_rgba_pixel(&mut dst_bot_all[o + 4..o + 8], y_row1[x + 1], r_uv, g_uv, b_uv);
            x += 2;
        }

        if even_w < disp_w {
            let uv_idx = even_w.min(max_uv_idx);
            let u = uv_row[uv_idx] as i32 - 128;
            let v = uv_row[uv_idx + 1] as i32 - 128;
            let r_uv = 409 * v + 128;
            let g_uv = -100 * u - 208 * v + 128;
            let b_uv = 516 * u + 128;
            let o = even_w * 4;
            write_yuv_to_rgba_pixel(&mut dst_top_all[o..o + 4], y_row0[even_w], r_uv, g_uv, b_uv);
            write_yuv_to_rgba_pixel(&mut dst_bot_all[o..o + 4], y_row1[even_w], r_uv, g_uv, b_uv);
        }
    }

    if even_h < disp_h {
        let uv_start = (even_h / 2) * stride;
        if uv_start + stride <= uv_plane.len() {
            let y_row = &y_plane[even_h * stride..even_h * stride + disp_w];
            let uv_row = &uv_plane[uv_start..uv_start + stride];
            let dst_row = &mut rgba[even_h * row_bytes..(even_h + 1) * row_bytes];
            for x in 0..disp_w {
                let uv_idx = (x & !1).min(max_uv_idx);
                let u = uv_row[uv_idx] as i32 - 128;
                let v = uv_row[uv_idx + 1] as i32 - 128;
                let r_uv = 409 * v + 128;
                let g_uv = -100 * u - 208 * v + 128;
                let b_uv = 516 * u + 128;
                let o = x * 4;
                write_yuv_to_rgba_pixel(&mut dst_row[o..o + 4], y_row[x], r_uv, g_uv, b_uv);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_types::bgra_to_nv12_scaled;

    #[test]
    fn test_mf_h264_encode_decode_roundtrip() {
        let w = 640u32;
        let h = 368u32;
        let mut enc = MfH264Encoder::new(w, h, 30, 2_000_000).expect("create MF H264 encoder");
        let mut dec = MfH264Decoder::new().expect("create MF H264 decoder");

        // Build a bright cyan/blue gradient BGRA frame
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                bgra[idx] = 220; // B
                bgra[idx + 1] = ((x * 255) / w) as u8; // G
                bgra[idx + 2] = ((y * 255) / h) as u8; // R
                bgra[idx + 3] = 255;
            }
        }
        let mut nv12 = Vec::new();
        bgra_to_nv12_scaled(&bgra, (w * 4) as usize, w, h, &mut nv12, w, h);

        let mut decoded_frame = None;
        for i in 0..6i64 {
            let annex_b = enc
                .encode_nv12(&nv12, i * 333_333, i == 0)
                .expect("encode frame");
            if !annex_b.is_empty() {
                if let Some(f) = dec.decode_annex_b(&annex_b, i * 333_333).expect("decode") {
                    decoded_frame = Some(f);
                    break;
                }
            }
        }
        let frame = decoded_frame.expect("decoder must produce at least one RGBA frame");
        assert_eq!(frame.width, w);
        assert_eq!(frame.height, h);
        assert_eq!(frame.rgba.len(), (w * h * 4) as usize);
        // Verify dominant blue channel was preserved across H.264 encode/decode
        let center_idx = (((h / 2) * w + (w / 2)) * 4) as usize;
        assert!(frame.rgba[center_idx + 2] > 150);
    }

    #[test]
    fn test_nv12_to_rgba_accuracy_and_odd_dims() {
        // Pure neutral white-ish Y=235, U=128, V=128 -> R=255, G=255, B=255, A=255
        let stride = 8usize;
        let coded_h = 6usize;
        let mut nv12 = vec![0u8; stride * coded_h + stride * (coded_h / 2)];
        nv12[..stride * coded_h].fill(235);
        nv12[stride * coded_h..].fill(128);

        let even = nv12_to_rgba(&nv12, stride, coded_h, 8, 6);
        assert_eq!(even.len(), 8 * 6 * 4);
        assert!(even.chunks_exact(4).all(|px| px == [255, 255, 255, 255]));

        // Saturated red chroma Y=81, U=90, V=240 on odd 7x5 dimensions
        nv12[..stride * coded_h].fill(81);
        for chunk in nv12[stride * coded_h..].chunks_exact_mut(2) {
            chunk[0] = 90;
            chunk[1] = 240;
        }
        let odd = nv12_to_rgba(&nv12, stride, coded_h, 7, 5);
        assert_eq!(odd.len(), 7 * 5 * 4);
        let last_px = &odd[(7 * 5 - 1) * 4..];
        assert!(last_px[0] > 230 && last_px[1] < 25 && last_px[2] < 25 && last_px[3] == 255);
    }

    #[test]
    fn test_mf_h264_zero_frame_reorder_latency() {
        let w = 640u32;
        let h = 368u32;
        let mut enc = MfH264Encoder::new(w, h, 30, 2_000_000).expect("create MF H264 encoder");
        let mut dec = MfH264Decoder::new().expect("create MF H264 decoder");

        let mut nv12 = vec![128u8; (w * h * 3 / 2) as usize];
        nv12[..(w * h) as usize].fill(64);

        let idr = enc.encode_nv12(&nv12, 0, true).expect("encode idr");
        let mut recycle = Some(Vec::with_capacity((w * h * 4) as usize));
        let f0 = dec
            .decode_annex_b_into(&idr, 0, true, &mut recycle)
            .expect("decode idr")
            .expect("frame 0 (IDR) must decode immediately with 0-frame DPB delay");
        assert_eq!(f0.width, w);
        recycle = Some(f0.rgba);

        // Drain-only catchup step (convert_rgba=false) returns None and preserves DPB references
        nv12[..(w * h) as usize].fill(140);
        let p1 = enc.encode_nv12(&nv12, 333_333, false).expect("encode p1");
        let skipped = dec
            .decode_annex_b_into(&p1, 333_333, false, &mut recycle)
            .expect("decode p1 catchup");
        assert!(skipped.is_none());

        // Following frame converts using the recycled allocation immediately
        nv12[..(w * h) as usize].fill(200);
        let p2 = enc.encode_nv12(&nv12, 666_666, false).expect("encode p2");
        let f2 = dec
            .decode_annex_b_into(&p2, 666_666, true, &mut recycle)
            .expect("decode p2")
            .expect("frame 2 (P-frame) must decode immediately 1-in-1-out");
        assert_eq!(f2.width, w);
        assert_eq!(f2.height, h);
    }

    #[test]
    fn test_mf_h264_dynamic_landscape_to_portrait_switch() {
        let mut dec = MfH264Decoder::new().expect("create MF H264 decoder");

        // 1. Landscape 640x368
        let (lw, lh) = (640u32, 368u32);
        let mut enc_l = MfH264Encoder::new(lw, lh, 30, 2_000_000).expect("landscape encoder");
        let mut nv12_l = vec![128u8; (lw * lh * 3 / 2) as usize];
        nv12_l[..(lw * lh) as usize].fill(180);
        let mut got_l = None;
        for i in 0..4i64 {
            let bs = enc_l
                .encode_nv12(&nv12_l, i * 333_333, i == 0)
                .expect("enc landscape");
            if !bs.is_empty() {
                if let Some(f) = dec.decode_annex_b(&bs, i * 333_333).expect("dec landscape") {
                    got_l = Some(f);
                    break;
                }
            }
        }
        let fl = got_l.expect("must decode landscape frame");
        assert_eq!((fl.width, fl.height), (lw, lh));

        // 2. Live switch to rotated portrait 368x640 on the SAME decoder instance
        let (pw, ph) = (368u32, 640u32);
        let mut enc_p = MfH264Encoder::new(pw, ph, 30, 2_000_000).expect("portrait encoder");
        let mut nv12_p = vec![128u8; (pw * ph * 3 / 2) as usize];
        nv12_p[..(pw * ph) as usize].fill(90);
        let mut got_p = None;
        for i in 0..4i64 {
            let bs = enc_p
                .encode_nv12(&nv12_p, (i + 10) * 333_333, i == 0)
                .expect("enc portrait");
            if !bs.is_empty() {
                if let Some(f) = dec
                    .decode_annex_b(&bs, (i + 10) * 333_333)
                    .expect("dec portrait")
                {
                    got_p = Some(f);
                    break;
                }
            }
        }
        let fp = got_p.expect("must decode portrait frame after monitor switch");
        assert_eq!((fp.width, fp.height), (pw, ph));
    }

    #[test]
    fn test_mf_h264_1080p_60fps_and_portrait_auto_preset() {
        for (w, h, label) in [
            (1920u32, 1072u32, "1080p60 landscape Auto"),
            (592u32, 1072u32, "1080p60 portrait Auto"),
        ] {
            let mut enc = MfH264Encoder::new(w, h, 60, 4_500_000)
                .unwrap_or_else(|e| panic!("{label} encoder init failed: {e}"));
            let mut nv12 = vec![128u8; (w * h * 3 / 2) as usize];
            nv12[..(w * h) as usize].fill(145);

            let mut encoded_non_empty = false;
            for i in 0..4i64 {
                let bs = enc
                    .encode_nv12(&nv12, i * 166_667, i == 0)
                    .unwrap_or_else(|e| panic!("{label} encode frame {i} failed: {e}"));
                if !bs.is_empty() {
                    encoded_non_empty = true;
                    break;
                }
            }
            assert!(encoded_non_empty, "{label} must emit Annex-B H.264 output");
        }
    }
}
