use anyhow::{anyhow, Result};
use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::OnceLock;

use crate::audio::{rms_f32, AudioState};

static ORT_ENV: OnceLock<Environment> = OnceLock::new();

pub fn get_ort_env(dll_path: Option<&Path>) -> Result<&'static Environment> {
    if let Some(env) = ORT_ENV.get() {
        return Ok(env);
    }
    let built = if let Some(p) = dll_path {
        ort::init_from(p)
            .map_err(|e| anyhow!("加载 onnxruntime.dll ({}) 失败: {e}", p.display()))?
            .with_name("voice-tutor-rs")
            .build()
            .map_err(|e| anyhow!("构建 ORT Environment 失败: {e}"))?
    } else {
        ort::init()
            .with_name("voice-tutor-rs")
            .build()
            .map_err(|e| anyhow!("构建 ORT Environment 失败: {e}"))?
    };
    let _ = ORT_ENV.set(built);
    ORT_ENV
        .get()
        .ok_or_else(|| anyhow!("获取全局 ORT Environment 失败"))
}

/// Silero VAD v5 (16 kHz, 512-sample chunks + 64-sample context = 576 input).
pub struct SileroVad {
    session: Session,
    state: Vec<f32>, // [2, 1, 128] = 256 floats
    context: [f32; 64],
}

impl SileroVad {
    pub fn load(model_path: &Path, ort_dll: Option<&Path>) -> Result<Self> {
        let env = get_ort_env(ort_dll)?;
        let session = Session::builder(env)
            .map_err(|e| anyhow!("{e}"))?
            .with_intra_threads(1)
            .map_err(|e| anyhow!("{e}"))?
            .with_inter_threads(1)
            .map_err(|e| anyhow!("{e}"))?
            .commit_from_file(model_path)
            .map_err(|e| anyhow!("加载 Silero VAD 失败: {e}"))?;
        Ok(Self {
            session,
            state: vec![0.0f32; 2 * 1 * 128],
            context: [0.0f32; 64],
        })
    }

    pub fn reset(&mut self) {
        self.state.fill(0.0);
        self.context.fill(0.0);
    }

    /// Evaluate one 512-sample (32 ms @ 16 kHz) chunk and return speech probability [0, 1].
    pub fn infer_chunk(&mut self, chunk_512: &[f32]) -> Result<f32> {
        debug_assert_eq!(chunk_512.len(), 512);
        let mut input_vec = Vec::with_capacity(576);
        input_vec.extend_from_slice(&self.context);
        input_vec.extend_from_slice(chunk_512);
        self.context.copy_from_slice(&chunk_512[512 - 64..]);

        let t_in = Tensor::from_array(([1usize, 576], input_vec)).map_err(|e| anyhow!("{e}"))?;
        let t_st = Tensor::from_array(([2usize, 1, 128], self.state.clone()))
            .map_err(|e| anyhow!("{e}"))?;
        let t_sr = Tensor::from_array(([1usize], vec![16000_i64])).map_err(|e| anyhow!("{e}"))?;

        let outputs = self
            .session
            .run(ort::inputs![
                "input" => t_in,
                "state" => t_st,
                "sr" => t_sr,
            ])
            .map_err(|e| anyhow!("{e}"))?;

        let (_, prob_slice) = outputs["output"]
            .try_extract_tensor::<f32>()
            .map_err(|e| anyhow!("{e}"))?;
        let prob = prob_slice.first().copied().unwrap_or(0.0);

        let (_, next_slice) = outputs["stateN"]
            .try_extract_tensor::<f32>()
            .map_err(|e| anyhow!("{e}"))?;
        if next_slice.len() == 256 {
            self.state.copy_from_slice(next_slice);
        }

        Ok(prob)
    }
}

#[derive(Debug)]
pub enum VadEvent {
    SpeechStart,
    SpeechEnd(Vec<f32>),
}

/// Real-time endpointing state machine with pre-roll preservation and playback-aware Echo Guard.
pub struct SpeechSegmenter {
    vad: SileroVad,
    min_volume: f32,
    confidence: f32,
    stop_chunks: usize,
    start_chunks: usize,
    max_speech_samples: usize,

    pending: Vec<f32>,
    pre_roll: VecDeque<[f32; 512]>,
    in_speech: bool,
    speech_buf: Vec<f32>,
    consec_speech: usize,
    consec_silence: usize,
}

impl SpeechSegmenter {
    pub fn new(vad: SileroVad, min_volume: f32, confidence: f32, stop_secs: f32) -> Self {
        let stop_chunks = ((stop_secs / 0.032).round() as usize).max(5);
        Self {
            vad,
            min_volume,
            confidence,
            stop_chunks,
            start_chunks: 3, // ~96 ms of speech confirms SpeechStart (filters clicks/pops)
            max_speech_samples: 16000 * 25,
            pending: Vec::with_capacity(2048),
            pre_roll: VecDeque::with_capacity(12),
            in_speech: false,
            speech_buf: Vec::with_capacity(16000 * 6),
            consec_speech: 0,
            consec_silence: 0,
        }
    }

    pub fn push_samples(&mut self, samples: &[f32], audio_state: &AudioState) -> Vec<VadEvent> {
        let mut events = Vec::new();
        if audio_state.mic_muted.load(Ordering::Relaxed)
            || audio_state.startup_mute.load(Ordering::Relaxed)
        {
            if self.in_speech {
                self.in_speech = false;
                self.speech_buf.clear();
                self.consec_speech = 0;
                self.consec_silence = 0;
            }
            audio_state.set_vad_prob(0.0);
            return events;
        }

        self.pending.extend_from_slice(samples);
        while self.pending.len() >= 512 {
            let chunk: Vec<f32> = self.pending.drain(..512).collect();
            let rms = rms_f32(&chunk);
            let prob = self.vad.infer_chunk(&chunk).unwrap_or(0.0);
            audio_state.set_vad_prob(prob);

            // Playback-aware smart Echo Guard:
            // When the assistant is playing aloud and Echo Guard is enabled, require a noticeably
            // stronger voice (higher confidence + RMS well above speaker bleed) to trigger barge-in.
            let bot_speaking = audio_state.bot_speaking.load(Ordering::Acquire);
            let echo_guard = audio_state.echo_guard.load(Ordering::Relaxed);
            let spk_rms = audio_state.speaker_rms();

            let (eff_conf, eff_vol, req_start) = if bot_speaking && echo_guard {
                let boosted_vol = (self.min_volume * 2.5).max(spk_rms * 0.45);
                (self.confidence.max(0.86), boosted_vol, 6usize)
            } else {
                (self.confidence, self.min_volume, self.start_chunks)
            };

            let is_voice = prob >= eff_conf && rms >= eff_vol;

            if !self.in_speech {
                let mut arr = [0.0f32; 512];
                arr.copy_from_slice(&chunk);
                if self.pre_roll.len() >= 10 {
                    self.pre_roll.pop_front();
                }
                self.pre_roll.push_back(arr);

                if is_voice {
                    self.consec_speech += 1;
                    if self.consec_speech >= req_start {
                        self.in_speech = true;
                        self.consec_silence = 0;
                        self.speech_buf.clear();
                        for pre in &self.pre_roll {
                            self.speech_buf.extend_from_slice(pre);
                        }
                        self.pre_roll.clear();
                        events.push(VadEvent::SpeechStart);
                    }
                } else {
                    self.consec_speech = 0;
                }
            } else {
                self.speech_buf.extend_from_slice(&chunk);
                if prob >= self.confidence * 0.7 && rms >= self.min_volume * 0.6 {
                    self.consec_silence = 0;
                } else {
                    self.consec_silence += 1;
                }

                if self.consec_silence >= self.stop_chunks
                    || self.speech_buf.len() >= self.max_speech_samples
                {
                    let audio = std::mem::take(&mut self.speech_buf);
                    self.in_speech = false;
                    self.consec_speech = 0;
                    self.consec_silence = 0;
                    self.vad.reset();
                    // Only emit utterances >= 0.35s so tiny coughs/clicks don't hit LLM
                    if audio.len() >= 16000 * 35 / 100 {
                        events.push(VadEvent::SpeechEnd(audio));
                    }
                }
            }
        }

        events
    }
}
