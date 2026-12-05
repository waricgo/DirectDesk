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

use crate::opus_codec::{
    OpusStereoDecoder, OpusStereoEncoder, OPUS_CHANNELS, OPUS_FRAME_TOTAL_SAMPLES, OPUS_SAMPLE_RATE,
};

const WAVE_FORMAT_PCM_TAG: u16 = 1;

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
