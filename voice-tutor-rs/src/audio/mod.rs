pub mod capture;
pub mod mimo_asr;
pub mod optics_fix;
pub mod playback;
pub mod speed;
pub mod stt;
pub mod vad;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

/// Shared lock-free audio telemetry & instant barge-in control.
#[derive(Clone)]
pub struct AudioState {
    /// Monotonic generation bumped on every barge-in / Esc interrupt.
    /// Playback immediately drops any queued audio from older generations (<15ms stop).
    pub generation: Arc<AtomicU64>,
    pub bot_speaking: Arc<AtomicBool>,
    pub mic_muted: Arc<AtomicBool>,
    pub echo_guard: Arc<AtomicBool>,
    /// Legacy startup gate (default false so users can barge in immediately on greeting too)
    pub startup_mute: Arc<AtomicBool>,
    mic_rms_bits: Arc<AtomicU32>,
    speaker_rms_bits: Arc<AtomicU32>,
    vad_prob_bits: Arc<AtomicU32>,
    tts_speed_bits: Arc<AtomicU32>,
}

impl AudioState {
    pub fn new(echo_guard: bool, tts_speed: f32) -> Self {
        Self {
            generation: Arc::new(AtomicU64::new(1)),
            bot_speaking: Arc::new(AtomicBool::new(false)),
            mic_muted: Arc::new(AtomicBool::new(false)),
            echo_guard: Arc::new(AtomicBool::new(echo_guard)),
            startup_mute: Arc::new(AtomicBool::new(false)),
            mic_rms_bits: Arc::new(AtomicU32::new(0)),
            speaker_rms_bits: Arc::new(AtomicU32::new(0)),
            vad_prob_bits: Arc::new(AtomicU32::new(0)),
            tts_speed_bits: Arc::new(AtomicU32::new(tts_speed.clamp(0.80, 1.60).to_bits())),
        }
    }

    pub fn tts_speed(&self) -> f32 {
        f32::from_bits(self.tts_speed_bits.load(Ordering::Relaxed)).clamp(0.80, 1.60)
    }

    pub fn set_tts_speed(&self, v: f32) {
        self.tts_speed_bits
            .store(v.clamp(0.80, 1.60).to_bits(), Ordering::Relaxed);
    }

    pub fn current_gen(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn bump_gen(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn set_mic_rms(&self, v: f32) {
        self.mic_rms_bits.store(v.to_bits(), Ordering::Relaxed);
    }

    pub fn mic_rms(&self) -> f32 {
        f32::from_bits(self.mic_rms_bits.load(Ordering::Relaxed))
    }

    pub fn set_speaker_rms(&self, v: f32) {
        self.speaker_rms_bits.store(v.to_bits(), Ordering::Relaxed);
    }

    #[allow(dead_code)]
    pub fn speaker_rms(&self) -> f32 {
        f32::from_bits(self.speaker_rms_bits.load(Ordering::Relaxed))
    }

    pub fn set_vad_prob(&self, v: f32) {
        self.vad_prob_bits.store(v.to_bits(), Ordering::Relaxed);
    }

    pub fn vad_prob(&self) -> f32 {
        f32::from_bits(self.vad_prob_bits.load(Ordering::Relaxed))
    }
}

/// Fast high-quality linear resampler for mono f32 audio.
pub fn resample_linear(input: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if input.is_empty() || src_rate == dst_rate {
        return input.to_vec();
    }
    let ratio = src_rate as f64 / dst_rate as f64;
    let out_len = ((input.len() as f64) / ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let a = input[idx.min(input.len() - 1)];
        let b = input[(idx + 1).min(input.len() - 1)];
        out.push(a + (b - a) * frac);
    }
    out
}

pub fn rms_f32(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f32 = samples.iter().map(|&x| x * x).sum();
    (sum / samples.len() as f32).sqrt()
}
