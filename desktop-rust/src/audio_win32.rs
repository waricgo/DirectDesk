use std::ffi::c_int;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use webrtc::media::Sample;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
};

pub const OPUS_SAMPLE_RATE: u32 = 48_000;
pub const OPUS_CHANNELS: usize = 2;
pub const OPUS_FRAME_SAMPLES_PER_CH: usize = 960; // 20 ms at 48 kHz
pub const OPUS_FRAME_TOTAL_SAMPLES: usize = OPUS_FRAME_SAMPLES_PER_CH * OPUS_CHANNELS; // 1920 i16s

const OPUS_OK: c_int = 0;
const OPUS_APPLICATION_AUDIO: c_int = 2049;
const OPUS_SET_BITRATE_REQUEST: c_int = 4002;
const OPUS_SET_INBAND_FEC_REQUEST: c_int = 4012;
const WAVE_FORMAT_PCM_TAG: u16 = 1;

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

fn stereo_48k_i16_format() -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM_TAG,
        nChannels: OPUS_CHANNELS as u16,
        nSamplesPerSec: OPUS_SAMPLE_RATE,
        nAvgBytesPerSec: OPUS_SAMPLE_RATE * (OPUS_CHANNELS as u32) * 2,
        nBlockAlign: (OPUS_CHANNELS * 2) as u16,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

struct WasapiLoopbackCapturer {
    audio_client: IAudioClient,
    capture_client: IAudioCaptureClient,
}

impl WasapiLoopbackCapturer {
    fn new() -> Result<Self, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("CoCreateInstance MMDeviceEnumerator: {e}"))?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| format!("GetDefaultAudioEndpoint(loopback): {e}"))?;
            let audio_client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Activate IAudioClient(loopback): {e}"))?;

            let wfx = stereo_48k_i16_format();
            let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            audio_client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 600_000, 0, &wfx, None)
                .map_err(|e| format!("IAudioClient::Initialize(loopback): {e}"))?;

            let capture_client: IAudioCaptureClient = audio_client
                .GetService()
                .map_err(|e| format!("GetService IAudioCaptureClient: {e}"))?;
            audio_client
                .Start()
                .map_err(|e| format!("IAudioClient::Start(loopback): {e}"))?;

            Ok(Self {
                audio_client,
                capture_client,
            })
        }
    }

    fn poll_pcm(&mut self, out_pcm: &mut Vec<i16>) -> Result<(), i32> {
        unsafe {
            loop {
                let pkt_len = self
                    .capture_client
                    .GetNextPacketSize()
                    .map_err(|e| e.code().0)?;
                if pkt_len == 0 {
                    break;
                }
                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                self.capture_client
                    .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                    .map_err(|e| e.code().0)?;

                let total_samples = (num_frames as usize) * OPUS_CHANNELS;
                if (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || data_ptr.is_null() {
                    out_pcm.resize(out_pcm.len() + total_samples, 0);
                } else {
                    let src = std::slice::from_raw_parts(data_ptr as *const i16, total_samples);
                    out_pcm.extend_from_slice(src);
                }

                self.capture_client
                    .ReleaseBuffer(num_frames)
                    .map_err(|e| e.code().0)?;
            }
            Ok(())
        }
    }
}

impl Drop for WasapiLoopbackCapturer {
    fn drop(&mut self) {
        unsafe {
            let _ = self.audio_client.Stop();
        }
    }
}

struct WasapiAudioPlayer {
    audio_client: IAudioClient,
    render_client: IAudioRenderClient,
    buffer_frames: u32,
}

impl WasapiAudioPlayer {
    fn new() -> Result<Self, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("CoCreateInstance MMDeviceEnumerator(play): {e}"))?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| format!("GetDefaultAudioEndpoint(play): {e}"))?;
            let audio_client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Activate IAudioClient(play): {e}"))?;

            let wfx = stereo_48k_i16_format();
            let flags =
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            audio_client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 600_000, 0, &wfx, None)
                .map_err(|e| format!("IAudioClient::Initialize(play): {e}"))?;

            let buffer_frames = audio_client
                .GetBufferSize()
                .map_err(|e| format!("GetBufferSize(play): {e}"))?;
            let render_client: IAudioRenderClient = audio_client
                .GetService()
                .map_err(|e| format!("GetService IAudioRenderClient: {e}"))?;
            audio_client
                .Start()
                .map_err(|e| format!("IAudioClient::Start(play): {e}"))?;

            Ok(Self {
                audio_client,
                render_client,
                buffer_frames,
            })
        }
    }

    fn write_stereo_i16(&mut self, samples: &[i16]) -> Result<(), i32> {
        let frames = (samples.len() / OPUS_CHANNELS) as u32;
        if frames == 0 {
            return Ok(());
        }
        unsafe {
            let padding = self
                .audio_client
                .GetCurrentPadding()
                .map_err(|e| e.code().0)?;
            let avail = self.buffer_frames.saturating_sub(padding);
            let to_write = frames.min(avail);
            if to_write == 0 {
                return Ok(());
            }
            let ptr = self
                .render_client
                .GetBuffer(to_write)
                .map_err(|e| e.code().0)?;
            std::ptr::copy_nonoverlapping(
                samples.as_ptr(),
                ptr as *mut i16,
                (to_write as usize) * OPUS_CHANNELS,
            );
            self.render_client
                .ReleaseBuffer(to_write, 0)
                .map_err(|e| e.code().0)?;
            Ok(())
        }
    }
}

impl Drop for WasapiAudioPlayer {
    fn drop(&mut self) {
        unsafe {
            let _ = self.audio_client.Stop();
        }
    }
}

/// Captures Windows system audio via WASAPI Loopback, encodes 20ms 48kHz stereo Opus frames
/// at 96 kbps, and pushes samples onto the WebRTC audio track.
pub fn run_host_audio_loop(
    stop: Arc<AtomicBool>,
    track: Arc<TrackLocalStaticSample>,
    rt: tokio::runtime::Handle,
) {
    let Ok(mut encoder) = OpusStereoEncoder::new(96_000) else {
        return;
    };
    let mut capturer: Option<WasapiLoopbackCapturer> = WasapiLoopbackCapturer::new().ok();
    if capturer.is_none() {
        return;
    }

    let mut pcm_accum: Vec<i16> = Vec::with_capacity(OPUS_FRAME_TOTAL_SAMPLES * 4);
    let mut opus_buf = [0u8; 4000];

    while !stop.load(Ordering::SeqCst) {
        if capturer.is_none() {
            std::thread::sleep(Duration::from_millis(250));
            capturer = WasapiLoopbackCapturer::new().ok();
            pcm_accum.clear();
            continue;
        }

        if let Some(cap) = capturer.as_mut() {
            match cap.poll_pcm(&mut pcm_accum) {
                Ok(()) => {}
                Err(code) if code == AUDCLNT_E_DEVICE_INVALIDATED.0 => {
                    capturer = None;
                    pcm_accum.clear();
                    continue;
                }
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
            }
        }

        while pcm_accum.len() >= OPUS_FRAME_TOTAL_SAMPLES {
            let frame: Vec<i16> = pcm_accum.drain(..OPUS_FRAME_TOTAL_SAMPLES).collect();
            if let Ok(len) = encoder.encode_frame(&frame, &mut opus_buf) {
                if len > 0 {
                    let sample = Sample {
                        data: Bytes::copy_from_slice(&opus_buf[..len]),
                        duration: Duration::from_millis(20),
                        ..Default::default()
                    };
                    let _ = rt.block_on(track.write_sample(&sample));
                }
            }
        }

        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Decodes incoming WebRTC Opus RTP payloads and plays 48kHz stereo audio via WASAPI.
pub fn spawn_client_audio_player(
    mut opus_rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    muted: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let Ok(mut decoder) = OpusStereoDecoder::new() else {
            return;
        };
        let mut player: Option<WasapiAudioPlayer> = None;
        let mut pcm_out = vec![0i16; 5760 * OPUS_CHANNELS]; // supports up to 120ms Opus packets

        while let Some(pkt) = opus_rx.blocking_recv() {
            let Ok(samples_per_ch) = decoder.decode_packet(&pkt, &mut pcm_out) else {
                continue;
            };
            if muted.load(Ordering::Relaxed) {
                continue;
            }
            if player.is_none() {
                player = WasapiAudioPlayer::new().ok();
            }
            if let Some(p) = player.as_mut() {
                let total = samples_per_ch * OPUS_CHANNELS;
                if let Err(code) = p.write_stereo_i16(&pcm_out[..total]) {
                    if code == AUDCLNT_E_DEVICE_INVALIDATED.0 {
                        player = None;
                    }
                }
            }
        }
    });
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
