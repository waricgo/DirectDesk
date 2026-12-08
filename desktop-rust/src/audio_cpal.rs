#![cfg(not(target_os = "windows"))]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use webrtc::media::Sample;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;

use crate::opus_codec::{
    OpusStereoDecoder, OpusStereoEncoder, OPUS_CHANNELS, OPUS_FRAME_TOTAL_SAMPLES, OPUS_SAMPLE_RATE,
};

fn push_resampled_stereo(
    ring: &mut VecDeque<f32>,
    pcm_48k: &[i16],
    dst_rate: u32,
    dst_channels: usize,
    max_samples: usize,
) {
    let in_frames = pcm_48k.len() / OPUS_CHANNELS;
    if in_frames == 0 || dst_channels == 0 {
        return;
    }

    if dst_rate == OPUS_SAMPLE_RATE {
        for frame in pcm_48k.chunks_exact(2) {
            let l = frame[0] as f32 / 32768.0;
            let r = frame[1] as f32 / 32768.0;
            if dst_channels == 1 {
                ring.push_back((l + r) * 0.5);
            } else {
                ring.push_back(l);
                ring.push_back(r);
                for _ in 2..dst_channels {
                    ring.push_back(0.0);
                }
            }
        }
    } else {
        let out_frames =
            ((in_frames as u64 * dst_rate as u64) / OPUS_SAMPLE_RATE as u64).max(1) as usize;
        for of in 0..out_frames {
            let src_pos = (of as f64) * (in_frames as f64) / (out_frames as f64);
            let idx0 = (src_pos.floor() as usize).min(in_frames - 1);
            let idx1 = (idx0 + 1).min(in_frames - 1);
            let frac = (src_pos - idx0 as f64) as f32;

            let l0 = pcm_48k[idx0 * 2] as f32 / 32768.0;
            let l1 = pcm_48k[idx1 * 2] as f32 / 32768.0;
            let r0 = pcm_48k[idx0 * 2 + 1] as f32 / 32768.0;
            let r1 = pcm_48k[idx1 * 2 + 1] as f32 / 32768.0;
            let l = l0 + (l1 - l0) * frac;
            let r = r0 + (r1 - r0) * frac;

            if dst_channels == 1 {
                ring.push_back((l + r) * 0.5);
            } else {
                ring.push_back(l);
                ring.push_back(r);
                for _ in 2..dst_channels {
                    ring.push_back(0.0);
                }
            }
        }
    }

    while ring.len() > max_samples {
        ring.pop_front();
    }
}

pub fn spawn_client_audio_player(
    mut opus_rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    muted: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let Ok(mut decoder) = OpusStereoDecoder::new() else {
                return;
            };
            let host = cpal::default_host();
            let Some(device) = host.default_output_device() else {
                return;
            };
            let Ok(default_cfg) = device.default_output_config() else {
                return;
            };

            let sample_format = default_cfg.sample_format();
            let cfg = default_cfg.config();
            let dst_rate = cfg.sample_rate;
            let dst_channels = (cfg.channels as usize).max(1);
            let max_ring_samples = ((dst_rate as usize * dst_channels) / 8).max(4096); // ~125 ms cap

            let ring: Arc<Mutex<VecDeque<f32>>> =
                Arc::new(Mutex::new(VecDeque::with_capacity(max_ring_samples)));
            let ring_cb = ring.clone();
            let muted_cb = muted.clone();

            let stream = match sample_format {
                SampleFormat::F32 => device.build_output_stream(
                    cfg,
                    move |data: &mut [f32], _| {
                        let is_muted = muted_cb.load(Ordering::Relaxed);
                        if let Ok(mut q) = ring_cb.lock() {
                            for sample in data.iter_mut() {
                                let val = q.pop_front().unwrap_or(0.0);
                                *sample = if is_muted { 0.0 } else { val };
                            }
                        } else {
                            data.fill(0.0);
                        }
                    },
                    |_| {},
                    None,
                ),
                SampleFormat::I16 => device.build_output_stream(
                    cfg,
                    move |data: &mut [i16], _| {
                        let is_muted = muted_cb.load(Ordering::Relaxed);
                        if let Ok(mut q) = ring_cb.lock() {
                            for sample in data.iter_mut() {
                                let val = q.pop_front().unwrap_or(0.0);
                                *sample = if is_muted {
                                    0
                                } else {
                                    (val.clamp(-1.0, 1.0) * 32767.0) as i16
                                };
                            }
                        } else {
                            data.fill(0);
                        }
                    },
                    |_| {},
                    None,
                ),
                _ => return,
            };

            let Ok(stream) = stream else {
                return;
            };
            if stream.play().is_err() {
                return;
            }

            let mut pcm_out = vec![0i16; 5760 * OPUS_CHANNELS];
            while let Some(pkt) = opus_rx.blocking_recv() {
                let Ok(samples_per_ch) = decoder.decode_packet(&pkt, &mut pcm_out) else {
                    continue;
                };
                if muted.load(Ordering::Relaxed) {
                    continue;
                }
                if let Ok(mut q) = ring.lock() {
                    push_resampled_stereo(
                        &mut q,
                        &pcm_out[..samples_per_ch * OPUS_CHANNELS],
                        dst_rate,
                        dst_channels,
                        max_ring_samples,
                    );
                }
            }
        }));
    });
}

/// Captures system loopback audio on Linux via `parec @DEFAULT_MONITOR@` and streams 48 kHz Opus.
#[cfg(target_os = "linux")]
pub fn run_host_audio_loop(
    stop: Arc<AtomicBool>,
    track: Arc<TrackLocalStaticSample>,
    rt: tokio::runtime::Handle,
) {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let Ok(mut enc) = OpusStereoEncoder::new(96_000) else {
        return;
    };
    let Ok(mut child) = Command::new("parec")
        .args([
            "--format=s16le",
            "--rate=48000",
            "--channels=2",
            "--latency-msec=20",
            "@DEFAULT_MONITOR@",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        return;
    };

    let mut raw_buf = vec![0u8; OPUS_FRAME_TOTAL_SAMPLES * 2];
    let mut pcm_buf = vec![0i16; OPUS_FRAME_TOTAL_SAMPLES];
    let mut opus_out = [0u8; 4000];

    while !stop.load(Ordering::SeqCst) {
        if stdout.read_exact(&mut raw_buf).is_err() {
            break;
        }
        for (dst, src) in pcm_buf.iter_mut().zip(raw_buf.chunks_exact(2)) {
            *dst = i16::from_le_bytes([src[0], src[1]]);
        }
        if let Ok(n) = enc.encode_frame(&pcm_buf, &mut opus_out) {
            let sample = Sample {
                data: Bytes::copy_from_slice(&opus_out[..n]),
                duration: Duration::from_millis(20),
                ..Default::default()
            };
            let _ = rt.block_on(track.write_sample(&sample));
        }
    }

    let _ = child.kill();
    let _ = child.wait();
}

/// Captures system loopback audio on macOS ONLY when a virtual loopback driver (BlackHole/Loopback/Soundflower) is installed.
#[cfg(target_os = "macos")]
pub fn run_host_audio_loop(
    stop: Arc<AtomicBool>,
    track: Arc<TrackLocalStaticSample>,
    rt: tokio::runtime::Handle,
) {
    let Ok(mut enc) = OpusStereoEncoder::new(96_000) else {
        return;
    };
    let host = cpal::default_host();
    let Ok(devices) = host.input_devices() else {
        return;
    };
    let Some(loopback) = devices.into_iter().find(|dev| {
        dev.description()
            .map(|d| {
                let name = d.name().to_lowercase();
                name.contains("blackhole") || name.contains("loopback") || name.contains("soundflower")
            })
            .unwrap_or(false)
    }) else {
        // Never fall back to capturing the user's microphone
        return;
    };

    let Ok(default_cfg) = loopback.default_input_config() else {
        return;
    };
    let sample_format = default_cfg.sample_format();
    let cfg = default_cfg.config();
    let in_rate = cfg.sample_rate;
    let in_ch = (cfg.channels as usize).max(1);

    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<i16>>(16);
    let stream = match sample_format {
        SampleFormat::F32 => loopback.build_input_stream(
            cfg,
            move |data: &[f32], _| {
                let mut out = Vec::with_capacity((data.len() / in_ch) * 2);
                for frame in data.chunks(in_ch) {
                    let l = (frame[0].clamp(-1.0, 1.0) * 32767.0) as i16;
                    let r = (frame.get(1).copied().unwrap_or(frame[0]).clamp(-1.0, 1.0) * 32767.0) as i16;
                    out.push(l);
                    out.push(r);
                }
                let _ = tx.try_send(out);
            },
            |_| {},
            None,
        ),
        SampleFormat::I16 => loopback.build_input_stream(
            cfg,
            move |data: &[i16], _| {
                let mut out = Vec::with_capacity((data.len() / in_ch) * 2);
                for frame in data.chunks(in_ch) {
                    let l = frame[0];
                    let r = frame.get(1).copied().unwrap_or(l);
                    out.push(l);
                    out.push(r);
                }
                let _ = tx.try_send(out);
            },
            |_| {},
            None,
        ),
        _ => return,
    };

    let Ok(stream) = stream else {
        return;
    };
    if stream.play().is_err() {
        return;
    }

    let mut fifo: VecDeque<i16> = VecDeque::with_capacity(OPUS_FRAME_TOTAL_SAMPLES * 4);
    let mut pcm_frame = vec![0i16; OPUS_FRAME_TOTAL_SAMPLES];
    let mut opus_out = [0u8; 4000];

    while !stop.load(Ordering::SeqCst) {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(chunk) => {
                if in_rate == OPUS_SAMPLE_RATE {
                    fifo.extend(chunk);
                } else {
                    let in_frames = chunk.len() / 2;
                    let out_frames = ((in_frames as u64 * OPUS_SAMPLE_RATE as u64)
                        / in_rate.max(1) as u64)
                        .max(1) as usize;
                    for of in 0..out_frames {
                        let idx = ((of * in_frames) / out_frames).min(in_frames.saturating_sub(1));
                        fifo.push_back(chunk[idx * 2]);
                        fifo.push_back(chunk[idx * 2 + 1]);
                    }
                }
                while fifo.len() >= OPUS_FRAME_TOTAL_SAMPLES {
                    for s in pcm_frame.iter_mut() {
                        *s = fifo.pop_front().unwrap_or(0);
                    }
                    if let Ok(n) = enc.encode_frame(&pcm_frame, &mut opus_out) {
                        let sample = Sample {
                            data: Bytes::copy_from_slice(&opus_out[..n]),
                            duration: Duration::from_millis(20),
                            ..Default::default()
                        };
                        let _ = rt.block_on(track.write_sample(&sample));
                    }
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        }
    }
}
