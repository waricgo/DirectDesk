use std::ffi::c_int;

pub const OPUS_SAMPLE_RATE: u32 = 48_000;
pub const OPUS_CHANNELS: usize = 2;
pub const OPUS_FRAME_SAMPLES_PER_CH: usize = 960; // 20 ms at 48 kHz
pub const OPUS_FRAME_TOTAL_SAMPLES: usize = OPUS_FRAME_SAMPLES_PER_CH * OPUS_CHANNELS; // 1920 i16s

const OPUS_OK: c_int = 0;
const OPUS_APPLICATION_AUDIO: c_int = 2049;
const OPUS_SET_BITRATE_REQUEST: c_int = 4002;
const OPUS_SET_INBAND_FEC_REQUEST: c_int = 4012;

#[repr(C)]
struct OpusEncoderRaw {
    _private: [u8; 0],
}

#[repr(C)]
struct OpusDecoderRaw {
    _private: [u8; 0],
}

extern "C" {
    fn opus_encoder_create(
        fs: i32,
        channels: c_int,
        application: c_int,
        error: *mut c_int,
    ) -> *mut OpusEncoderRaw;
    fn opus_encoder_ctl(st: *mut OpusEncoderRaw, request: c_int, ...) -> c_int;
    fn opus_encode(
        st: *mut OpusEncoderRaw,
        pcm: *const i16,
        frame_size: c_int,
        data: *mut u8,
        max_data_bytes: i32,
    ) -> i32;
    fn opus_encoder_destroy(st: *mut OpusEncoderRaw);

    fn opus_decoder_create(fs: i32, channels: c_int, error: *mut c_int) -> *mut OpusDecoderRaw;
    fn opus_decode(
        st: *mut OpusDecoderRaw,
        data: *const u8,
        len: i32,
        pcm: *mut i16,
        frame_size: c_int,
        decode_fec: c_int,
    ) -> c_int;
    fn opus_decoder_destroy(st: *mut OpusDecoderRaw);
}

pub struct OpusStereoEncoder {
    raw: *mut OpusEncoderRaw,
}

unsafe impl Send for OpusStereoEncoder {}

impl OpusStereoEncoder {
    pub fn new(bitrate_bps: i32) -> Result<Self, String> {
        let mut err: c_int = 0;
        let raw = unsafe {
            opus_encoder_create(
                OPUS_SAMPLE_RATE as i32,
                OPUS_CHANNELS as c_int,
                OPUS_APPLICATION_AUDIO,
                &mut err,
            )
        };
        if raw.is_null() || err != OPUS_OK {
            return Err(format!("opus_encoder_create failed (err={err})"));
        }
        unsafe {
            let _ = opus_encoder_ctl(raw, OPUS_SET_BITRATE_REQUEST, bitrate_bps);
            let _ = opus_encoder_ctl(raw, OPUS_SET_INBAND_FEC_REQUEST, 1 as c_int);
        }
        Ok(Self { raw })
    }

    pub fn encode_frame(&mut self, pcm_interleaved: &[i16], out: &mut [u8]) -> Result<usize, String> {
        if pcm_interleaved.len() < OPUS_FRAME_TOTAL_SAMPLES {
            return Err("PCM frame too short".to_string());
        }
        let written = unsafe {
            opus_encode(
                self.raw,
                pcm_interleaved.as_ptr(),
                OPUS_FRAME_SAMPLES_PER_CH as c_int,
                out.as_mut_ptr(),
                out.len() as i32,
            )
        };
        if written < 0 {
            Err(format!("opus_encode failed (err={written})"))
        } else {
            Ok(written as usize)
        }
    }
}

impl Drop for OpusStereoEncoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { opus_encoder_destroy(self.raw) };
            self.raw = std::ptr::null_mut();
        }
    }
}

pub struct OpusStereoDecoder {
    raw: *mut OpusDecoderRaw,
}

unsafe impl Send for OpusStereoDecoder {}

impl OpusStereoDecoder {
    pub fn new() -> Result<Self, String> {
        let mut err: c_int = 0;
        let raw =
            unsafe { opus_decoder_create(OPUS_SAMPLE_RATE as i32, OPUS_CHANNELS as c_int, &mut err) };
        if raw.is_null() || err != OPUS_OK {
            return Err(format!("opus_decoder_create failed (err={err})"));
        }
        Ok(Self { raw })
    }

    pub fn decode_packet(
        &mut self,
        packet: &[u8],
        out_pcm: &mut [i16],
    ) -> Result<usize, String> {
        if out_pcm.len() < OPUS_FRAME_TOTAL_SAMPLES {
            return Err("PCM output buffer too small".to_string());
        }
        let samples_per_ch = unsafe {
            opus_decode(
                self.raw,
                packet.as_ptr(),
                packet.len() as i32,
                out_pcm.as_mut_ptr(),
                (out_pcm.len() / OPUS_CHANNELS) as c_int,
                0,
            )
        };
        if samples_per_ch < 0 {
            Err(format!("opus_decode failed (err={samples_per_ch})"))
        } else {
            Ok(samples_per_ch as usize)
        }
    }
}

impl Drop for OpusStereoDecoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { opus_decoder_destroy(self.raw) };
            self.raw = std::ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn test_opus_48khz_stereo_encode_decode_roundtrip() {
        let mut enc = OpusStereoEncoder::new(96_000).expect("create Opus encoder");
        let mut dec = OpusStereoDecoder::new().expect("create Opus decoder");

        let mut opus_pkt = [0u8; 4000];
        let mut decoded = vec![0i16; OPUS_FRAME_TOTAL_SAMPLES];
        let mut last_rms = 0.0f64;

        for frame_idx in 0..5usize {
            let mut pcm = vec![0i16; OPUS_FRAME_TOTAL_SAMPLES];
            for i in 0..OPUS_FRAME_SAMPLES_PER_CH {
                let t = (frame_idx * OPUS_FRAME_SAMPLES_PER_CH + i) as f64 / OPUS_SAMPLE_RATE as f64;
                let left = (14_000.0 * (2.0 * PI * 440.0 * t).sin()) as i16;
                let right = (14_000.0 * (2.0 * PI * 880.0 * t).sin()) as i16;
                pcm[i * 2] = left;
                pcm[i * 2 + 1] = right;
            }
            let encoded_len = enc.encode_frame(&pcm, &mut opus_pkt).expect("opus encode");
            assert!(
                (10..=600).contains(&encoded_len),
                "unexpected opus packet length: {encoded_len}"
            );

            let decoded_frames = dec
                .decode_packet(&opus_pkt[..encoded_len], &mut decoded)
                .expect("opus decode");
            assert_eq!(decoded_frames, OPUS_FRAME_SAMPLES_PER_CH);

            let sum_sq: f64 = decoded.iter().map(|&s| (s as f64) * (s as f64)).sum();
            last_rms = (sum_sq / decoded.len() as f64).sqrt();
        }

        assert!(
            last_rms > 5_000.0,
            "decoded stereo sine wave RMS too low: {last_rms}"
        );
    }
}
