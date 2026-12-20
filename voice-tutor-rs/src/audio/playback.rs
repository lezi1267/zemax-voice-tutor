use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use parking_lot::Mutex;
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::HeapRb;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn};

use crate::audio::{resample_linear, AudioState};

/// Lock-free WASAPI audio player with generation-checked <15ms barge-in silence.
#[derive(Clone)]
pub struct AudioPlayer {
    inner: Arc<PlayerInner>,
}

struct PlayerInner {
    _stream: Stream,
    pub device_name: String,
    pub output_rate: u32,
    state: AudioState,
    producer: Mutex<ringbuf::HeapProd<(f32, u64)>>,
    active_gen: Arc<AtomicU64>,
}

// SAFETY: Stream lives on the owner and is only kept alive inside Arc<PlayerInner>.
// On Windows WASAPI (cpal), the stream callback runs on an OS MMCSS thread and dropping
// Stream safely stops playback.
unsafe impl Send for PlayerInner {}
unsafe impl Sync for PlayerInner {}

impl AudioPlayer {
    pub fn start(want_device: &str, state: AudioState) -> Result<Self> {
        let host = cpal::default_host();
        let device = if !want_device.is_empty() {
            let needle = want_device.to_lowercase();
            host.output_devices()
                .ok()
                .and_then(|mut devs| {
                    devs.find(|d| {
                        d.name()
                            .map(|n| n.to_lowercase().contains(&needle))
                            .unwrap_or(false)
                    })
                })
                .or_else(|| {
                    warn!("找不到名字含 '{}' 的输出设备,使用系统默认", want_device);
                    host.default_output_device()
                })
        } else {
            host.default_output_device()
        }
        .ok_or_else(|| anyhow!("未找到可用的扬声器/耳机输出设备"))?;

        let device_name = device.name().unwrap_or_else(|_| "默认输出设备".to_string());
        let supported = device.default_output_config()?;
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let output_rate = config.sample_rate.0;
        let channels = config.channels as usize;

        info!(
            "扬声器已打开: {} ({} Hz, {} ch, {:?})",
            device_name, output_rate, channels, sample_format
        );

        // ~8 seconds ring buffer at output_rate
        let cap = (output_rate as usize) * 8;
        let rb = HeapRb::<(f32, u64)>::new(cap);
        let (prod, mut cons) = rb.split();

        let state_cb = state.clone();
        let active_gen = Arc::new(AtomicU64::new(state.current_gen()));
        let active_gen_cb = active_gen.clone();
        // ~120ms debounce before dropping `bot_speaking` to false on brief underruns
        // (generation change on barge-in still drops `bot_speaking` to false immediately!)
        let hold_frames = (output_rate as usize * 12) / 100;
        let mut silence_frames = hold_frames;

        let err_fn = |err| warn!("扬声器播放流错误: {}", err);

        let stream = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                &config,
                move |data: &mut [f32], _| {
                    fill_output_f32(
                        data,
                        channels,
                        &mut cons,
                        &state_cb,
                        &active_gen_cb,
                        &mut silence_frames,
                        hold_frames,
                    );
                },
                err_fn,
                None,
            )?,
            SampleFormat::I16 => device.build_output_stream(
                &config,
                move |data: &mut [i16], _| {
                    fill_output_i16(
                        data,
                        channels,
                        &mut cons,
                        &state_cb,
                        &active_gen_cb,
                        &mut silence_frames,
                        hold_frames,
                    );
                },
                err_fn,
                None,
            )?,
            SampleFormat::U16 => device.build_output_stream(
                &config,
                move |data: &mut [u16], _| {
                    fill_output_u16(
                        data,
                        channels,
                        &mut cons,
                        &state_cb,
                        &active_gen_cb,
                        &mut silence_frames,
                        hold_frames,
                    );
                },
                err_fn,
                None,
            )?,
            other => return Err(anyhow!("不支持的输出采样格式: {:?}", other)),
        };

        stream.play()?;
        Ok(Self {
            inner: Arc::new(PlayerInner {
                _stream: stream,
                device_name,
                output_rate,
                state,
                producer: Mutex::new(prod),
                active_gen,
            }),
        })
    }

    pub fn device_name(&self) -> &str {
        &self.inner.device_name
    }

    /// Enqueue mono f32 PCM samples at `src_rate` tied to generation `gen`.
    /// Returns `false` if generation was superseded (barge-in occurred).
    pub async fn push_pcm(&self, pcm_mono: &[f32], src_rate: u32, gen: u64) -> bool {
        if self.inner.state.current_gen() != gen {
            return false;
        }
        let samples = resample_linear(pcm_mono, src_rate, self.inner.output_rate);
        self.inner.active_gen.store(gen, Ordering::Release);

        let mut offset = 0usize;
        while offset < samples.len() {
            if self.inner.state.current_gen() != gen {
                return false;
            }
            {
                let mut prod = self.inner.producer.lock();
                while offset < samples.len() {
                    if prod.try_push((samples[offset], gen)).is_ok() {
                        offset += 1;
                    } else {
                        break;
                    }
                }
            }
            if offset < samples.len() {
                tokio::time::sleep(Duration::from_millis(8)).await;
            }
        }
        true
    }

    /// Wait until queued samples for `gen` finish playing or `gen` is interrupted.
    /// Includes a 2.5s stall guard so a broken WASAPI output stream can never freeze a turn forever.
    pub async fn wait_drained(&self, gen: u64) {
        let mut last_occ = usize::MAX;
        let mut stagnant_ms = 0u32;
        loop {
            if self.inner.state.current_gen() != gen {
                return;
            }
            let (empty, occ) = {
                let prod = self.inner.producer.lock();
                (prod.is_empty(), prod.occupied_len())
            };
            if empty && !self.inner.state.bot_speaking.load(Ordering::Acquire) {
                return;
            }
            if occ == last_occ {
                stagnant_ms += 15;
                if stagnant_ms >= 2500 {
                    warn!(
                        "扬声器排空停滞({}ms, 剩余={} 样本), 强制释放播报状态",
                        stagnant_ms, occ
                    );
                    self.inner.state.bot_speaking.store(false, Ordering::Release);
                    return;
                }
            } else {
                last_occ = occ;
                stagnant_ms = 0;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }
}

fn next_valid_sample(cons: &mut ringbuf::HeapCons<(f32, u64)>, current_gen: u64) -> Option<f32> {
    while let Some((sample, gen)) = cons.try_pop() {
        if gen == current_gen {
            return Some(sample);
        }
        // Instantly discard stale audio from interrupted generation!
    }
    None
}

fn update_speaking_state(
    state: &AudioState,
    active_gen: &AtomicU64,
    cur_gen: u64,
    played: usize,
    total_frames: usize,
    sum_sq: f32,
    silence_frames: &mut usize,
    hold_frames: usize,
) {
    if played > 0 {
        *silence_frames = 0;
        state.bot_speaking.store(true, Ordering::Release);
        state.set_speaker_rms((sum_sq / played as f32).sqrt());
    } else if active_gen.load(Ordering::Acquire) != cur_gen {
        // Generation bumped by barge-in / Esc -> immediately clear speaking flag!
        *silence_frames = hold_frames;
        state.bot_speaking.store(false, Ordering::Release);
        state.set_speaker_rms(0.0);
    } else {
        *silence_frames = silence_frames.saturating_add(total_frames);
        if *silence_frames >= hold_frames {
            state.bot_speaking.store(false, Ordering::Release);
            state.set_speaker_rms(0.0);
        }
    }
}

fn fill_output_f32(
    data: &mut [f32],
    channels: usize,
    cons: &mut ringbuf::HeapCons<(f32, u64)>,
    state: &AudioState,
    active_gen: &AtomicU64,
    silence_frames: &mut usize,
    hold_frames: usize,
) {
    let cur_gen = state.current_gen();
    let mut sum_sq = 0.0f32;
    let mut played = 0usize;
    let ch_n = channels.max(1);
    let total_frames = data.len() / ch_n;

    for frame in data.chunks_mut(ch_n) {
        let s = match next_valid_sample(cons, cur_gen) {
            Some(v) => {
                played += 1;
                sum_sq += v * v;
                v
            }
            None => 0.0,
        };
        for ch in frame.iter_mut() {
            *ch = s;
        }
    }
    update_speaking_state(
        state,
        active_gen,
        cur_gen,
        played,
        total_frames,
        sum_sq,
        silence_frames,
        hold_frames,
    );
}

fn fill_output_i16(
    data: &mut [i16],
    channels: usize,
    cons: &mut ringbuf::HeapCons<(f32, u64)>,
    state: &AudioState,
    active_gen: &AtomicU64,
    silence_frames: &mut usize,
    hold_frames: usize,
) {
    let cur_gen = state.current_gen();
    let mut sum_sq = 0.0f32;
    let mut played = 0usize;
    let ch_n = channels.max(1);
    let total_frames = data.len() / ch_n;

    for frame in data.chunks_mut(ch_n) {
        let s = match next_valid_sample(cons, cur_gen) {
            Some(v) => {
                played += 1;
                sum_sq += v * v;
                v.clamp(-1.0, 1.0)
            }
            None => 0.0,
        };
        let q = (s * 32767.0) as i16;
        for ch in frame.iter_mut() {
            *ch = q;
        }
    }
    update_speaking_state(
        state,
        active_gen,
        cur_gen,
        played,
        total_frames,
        sum_sq,
        silence_frames,
        hold_frames,
    );
}

fn fill_output_u16(
    data: &mut [u16],
    channels: usize,
    cons: &mut ringbuf::HeapCons<(f32, u64)>,
    state: &AudioState,
    active_gen: &AtomicU64,
    silence_frames: &mut usize,
    hold_frames: usize,
) {
    let cur_gen = state.current_gen();
    let mut sum_sq = 0.0f32;
    let mut played = 0usize;
    let ch_n = channels.max(1);
    let total_frames = data.len() / ch_n;

    for frame in data.chunks_mut(ch_n) {
        let s = match next_valid_sample(cons, cur_gen) {
            Some(v) => {
                played += 1;
                sum_sq += v * v;
                v.clamp(-1.0, 1.0)
            }
            None => 0.0,
        };
        let q = ((s * 32767.0) + 32768.0).clamp(0.0, 65535.0) as u16;
        for ch in frame.iter_mut() {
            *ch = q;
        }
    }
    update_speaking_state(
        state,
        active_gen,
        cur_gen,
        played,
        total_frames,
        sum_sq,
        silence_frames,
        hold_frames,
    );
}
