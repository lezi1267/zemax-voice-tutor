use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::audio::{resample_linear, rms_f32, AudioState};

#[allow(dead_code)]
pub struct MicCapture {
    _stream: Stream,
    pub device_name: String,
    pub sample_rate: u32,
}

impl MicCapture {
    pub fn start(
        want_device: &str,
        state: AudioState,
        tx: mpsc::Sender<Vec<f32>>,
        broken: Arc<AtomicBool>,
    ) -> Result<Self> {
        let host = cpal::default_host();
        let device = if !want_device.is_empty() {
            let needle = want_device.to_lowercase();
            host.input_devices()
                .ok()
                .and_then(|mut devs| {
                    devs.find(|d| {
                        d.name()
                            .map(|n| n.to_lowercase().contains(&needle))
                            .unwrap_or(false)
                    })
                })
                .or_else(|| {
                    warn!("找不到名字含 '{}' 的麦克风,使用系统默认", want_device);
                    host.default_input_device()
                })
        } else {
            host.default_input_device()
        }
        .ok_or_else(|| anyhow!("未找到可用的麦克风设备"))?;

        let device_name = device.name().unwrap_or_else(|_| "默认麦克风".to_string());
        let supported = device.default_input_config()?;
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let src_rate = config.sample_rate.0;
        let channels = config.channels as usize;

        info!(
            "麦克风已打开: {} ({} Hz, {} ch, {:?})",
            device_name, src_rate, channels, sample_format
        );

        let broken_err = broken.clone();
        let err_fn = move |err| {
            warn!("麦克风采集流错误(将自动重连): {}", err);
            broken_err.store(true, Ordering::Release);
        };

        let push_mono = move |mono: Vec<f32>| {
            let pcm16k = if src_rate == 16000 {
                mono
            } else {
                resample_linear(&mono, src_rate, 16000)
            };
            let rms = rms_f32(&pcm16k);
            state.set_mic_rms(rms);
            // Non-blocking send: never stall real-time audio callback thread
            let _ = tx.try_send(pcm16k);
        };

        let stream = match sample_format {
            SampleFormat::F32 => {
                let f = push_mono;
                device.build_input_stream(
                    &config,
                    move |data: &[f32], _| {
                        let mono = downmix_f32(data, channels);
                        f(mono);
                    },
                    err_fn,
                    None,
                )?
            }
            SampleFormat::I16 => {
                let f = push_mono;
                device.build_input_stream(
                    &config,
                    move |data: &[i16], _| {
                        let mono = downmix_i16(data, channels);
                        f(mono);
                    },
                    err_fn,
                    None,
                )?
            }
            SampleFormat::U16 => {
                let f = push_mono;
                device.build_input_stream(
                    &config,
                    move |data: &[u16], _| {
                        let mono = downmix_u16(data, channels);
                        f(mono);
                    },
                    err_fn,
                    None,
                )?
            }
            other => return Err(anyhow!("不支持的麦克风采样格式: {:?}", other)),
        };

        stream.play()?;
        Ok(Self {
            _stream: stream,
            device_name,
            sample_rate: src_rate,
        })
    }

    #[allow(dead_code)]
    pub fn list_input_devices() -> Vec<String> {
        let host = cpal::default_host();
        host.input_devices()
            .map(|devs| devs.filter_map(|d| d.name().ok()).collect())
            .unwrap_or_default()
    }
}

fn downmix_f32(data: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return data.to_vec();
    }
    let frames = data.len() / channels;
    let mut out = Vec::with_capacity(frames);
    for frame in data.chunks_exact(channels) {
        let sum: f32 = frame.iter().copied().sum();
        out.push(sum / channels as f32);
    }
    out
}

fn downmix_i16(data: &[i16], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return data.iter().map(|&s| s as f32 / 32768.0).collect();
    }
    let frames = data.len() / channels;
    let mut out = Vec::with_capacity(frames);
    for frame in data.chunks_exact(channels) {
        let sum: f32 = frame.iter().map(|&s| s as f32 / 32768.0).sum();
        out.push(sum / channels as f32);
    }
    out
}

fn downmix_u16(data: &[u16], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return data
            .iter()
            .map(|&s| (s as f32 - 32768.0) / 32768.0)
            .collect();
    }
    let frames = data.len() / channels;
    let mut out = Vec::with_capacity(frames);
    for frame in data.chunks_exact(channels) {
        let sum: f32 = frame
            .iter()
            .map(|&s| (s as f32 - 32768.0) / 32768.0)
            .sum();
        out.push(sum / channels as f32);
    }
    out
}
