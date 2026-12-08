#![cfg(not(target_os = "windows"))]

use openh264::decoder::Decoder;
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode,
    SpsPpsStrategy, UsageType,
};
use openh264::formats::{YUVSlices, YUVSource};
use openh264::{nal_units, OpenH264API, Timestamp};

use crate::media_types::{bgra_to_i420_scaled, CapturedBgra, DecodedRgbaFrame};

pub struct H264Encoder {
    inner: Encoder,
    pub width: u32,
    pub height: u32,
    y_buf: Vec<u8>,
    u_buf: Vec<u8>,
    v_buf: Vec<u8>,
}

impl H264Encoder {
    pub fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> Result<Self, String> {
        let fps = fps.clamp(15, 60);
        let cfg = EncoderConfig::new()
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(bitrate_bps))
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .sps_pps_strategy(SpsPpsStrategy::ConstantId)
            .complexity(Complexity::Low)
            .intra_frame_period(IntraFramePeriod::from_num_frames(fps * 5))
            .skip_frames(false);

        let inner = Encoder::with_api_config(OpenH264API::from_source(), cfg)
            .map_err(|e| format!("OpenH264 encoder init failed: {e}"))?;

        Ok(Self {
            inner,
            width,
            height,
            y_buf: Vec::new(),
            u_buf: Vec::new(),
            v_buf: Vec::new(),
        })
    }

    pub fn encode_bgra(
        &mut self,
        bgra: &CapturedBgra,
        timestamp_100ns: i64,
        force_keyframe: bool,
    ) -> Result<Vec<u8>, String> {
        bgra_to_i420_scaled(
            &bgra.data,
            bgra.stride,
            bgra.width,
            bgra.height,
            &mut self.y_buf,
            &mut self.u_buf,
            &mut self.v_buf,
            self.width,
            self.height,
        );

        if force_keyframe {
            self.inner.force_intra_frame();
        }

        let w = self.width as usize;
        let h = self.height as usize;
        let yuv = YUVSlices::new(
            (&self.y_buf, &self.u_buf, &self.v_buf),
            (w, h),
            (w, w / 2, w / 2),
        );
        let ts_ms = (timestamp_100ns / 10_000).max(0) as u64;
        let bs = self
            .inner
            .encode_at(&yuv, Timestamp::from_millis(ts_ms))
            .map_err(|e| format!("OpenH264 encode failed: {e}"))?;

        let mut out = Vec::new();
        bs.write_vec(&mut out);
        Ok(out)
    }
}

pub struct H264Decoder {
    inner: Decoder,
}

impl H264Decoder {
    pub fn new() -> Result<Self, String> {
        let inner = Decoder::new().map_err(|e| format!("OpenH264 decoder init failed: {e}"))?;
        Ok(Self { inner })
    }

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
        _timestamp_100ns: i64,
        convert_rgba: bool,
        recycle: &mut Option<Vec<u8>>,
    ) -> Result<Option<DecodedRgbaFrame>, String> {
        let mut latest_frame: Option<DecodedRgbaFrame> = None;
        let mut decode_err: Option<String> = None;
        for nal in nal_units(annex_b) {
            match self.inner.decode(nal) {
                Ok(Some(yuv)) => {
                    if !convert_rgba {
                        continue;
                    }
                    let (w, h) = yuv.dimensions();
                    let needed = yuv.rgba8_len();
                    let mut rgba = recycle.take().unwrap_or_default();
                    if rgba.len() != needed {
                        rgba.resize(needed, 0);
                    }
                    yuv.write_rgba8(&mut rgba);
                    if let Some(prev) = latest_frame.replace(DecodedRgbaFrame {
                        width: w as u32,
                        height: h as u32,
                        rgba,
                    }) {
                        *recycle = Some(prev.rgba);
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    decode_err = Some(format!("OpenH264 decode failed: {e}"));
                }
            }
        }
        if latest_frame.is_none() {
            if let Some(err) = decode_err {
                if let Ok(fresh) = Decoder::new() {
                    self.inner = fresh;
                }
                return Err(err);
            }
        }
        Ok(latest_frame)
    }

    pub fn flush(&mut self) {
        let _ = self.inner.flush_remaining();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_openh264_encode_decode_roundtrip() {
        let w = 640u32;
        let h = 368u32;
        let mut enc = H264Encoder::new(w, h, 30, 2_000_000).expect("create OpenH264 encoder");
        let mut dec = H264Decoder::new().expect("create OpenH264 decoder");

        let mut data = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                data[idx] = 220; // B
                data[idx + 1] = ((x * 255) / w) as u8; // G
                data[idx + 2] = ((y * 255) / h) as u8; // R
                data[idx + 3] = 255;
            }
        }
        let bgra = CapturedBgra {
            width: w,
            height: h,
            stride: (w * 4) as usize,
            data,
            is_duplicate: false,
        };

        let mut decoded_frame = None;
        for i in 0..5i64 {
            let annex_b = enc
                .encode_bgra(&bgra, i * 333_333, i == 0)
                .expect("encode frame");
            if !annex_b.is_empty() {
                if let Some(f) = dec.decode_annex_b(&annex_b, i * 333_333).expect("decode") {
                    decoded_frame = Some(f);
                    break;
                }
            }
        }
        let frame = decoded_frame.expect("OpenH264 decoder must produce a frame");
        assert_eq!(frame.width, w);
        assert_eq!(frame.height, h);
        let center_idx = (((h / 2) * w + (w / 2)) * 4) as usize;
        assert!(frame.rgba[center_idx + 2] > 150);
    }

    #[test]
    fn test_openh264_dynamic_landscape_to_portrait_switch() {
        let mut dec = H264Decoder::new().expect("create OpenH264 decoder");

        // 1. Landscape 640x368
        let (lw, lh) = (640u32, 368u32);
        let mut enc_l = H264Encoder::new(lw, lh, 30, 2_000_000).expect("landscape encoder");
        let bgra_l = CapturedBgra {
            width: lw,
            height: lh,
            stride: (lw * 4) as usize,
            data: vec![200u8; (lw * lh * 4) as usize],
            is_duplicate: false,
        };
        let mut got_l = None;
        for i in 0..4i64 {
            let bs = enc_l.encode_bgra(&bgra_l, i * 333_333, i == 0).expect("enc landscape");
            if let Some(f) = dec.decode_annex_b(&bs, i * 333_333).expect("dec landscape") {
                got_l = Some(f);
                break;
            }
        }
        let fl = got_l.expect("must decode landscape frame");
        assert_eq!((fl.width, fl.height), (lw, lh));

        // 2. Switch live to portrait 368x640 on the SAME decoder instance
        let (pw, ph) = (368u32, 640u32);
        let mut enc_p = H264Encoder::new(pw, ph, 30, 2_000_000).expect("portrait encoder");
        let bgra_p = CapturedBgra {
            width: pw,
            height: ph,
            stride: (pw * 4) as usize,
            data: vec![120u8; (pw * ph * 4) as usize],
            is_duplicate: false,
        };
        let mut got_p = None;
        for i in 0..4i64 {
            let bs = enc_p.encode_bgra(&bgra_p, (i + 10) * 333_333, i == 0).expect("enc portrait");
            if let Some(f) = dec.decode_annex_b(&bs, (i + 10) * 333_333).expect("dec portrait") {
                got_p = Some(f);
                break;
            }
        }
        let fp = got_p.expect("must decode portrait frame after monitor switch");
        assert_eq!((fp.width, fp.height), (pw, ph));
    }

    #[test]
    fn test_openh264_propagates_corrupted_slice_error_and_recovers() {
        let mut dec = H264Decoder::new().expect("create OpenH264 decoder");
        let corrupted = [0u8, 0, 0, 1, 0x65, 0xFF, 0xFF, 0x00, 0x01, 0xDE, 0xAD];
        let res = dec.decode_annex_b(&corrupted, 0);
        assert!(res.is_err(), "corrupted IDR without SPS/PPS must return Err to trigger PLI");

        // Verify clean recovery right after error reset
        let (w, h) = (320u32, 240u32);
        let mut enc = H264Encoder::new(w, h, 30, 1_500_000).expect("recovery encoder");
        let bgra = CapturedBgra {
            width: w,
            height: h,
            stride: (w * 4) as usize,
            data: vec![180u8; (w * h * 4) as usize],
            is_duplicate: false,
        };
        let mut recovered = None;
        for i in 0..4i64 {
            let bs = enc.encode_bgra(&bgra, i * 333_333, i == 0).expect("enc recovery");
            if let Some(f) = dec.decode_annex_b(&bs, i * 333_333).expect("dec recovery") {
                recovered = Some(f);
                break;
            }
        }
        assert!(recovered.is_some(), "decoder must recover cleanly on next valid IDR");
    }
}
