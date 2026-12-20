use anyhow::{anyhow, Context, Result};
use ort::session::Session;
use ort::value::Tensor;
use parking_lot::Mutex;
use rustfft::num_complex::Complex;
use rustfft::FftPlanner;
use std::f32::consts::PI;
use std::path::Path;
use std::sync::Arc;
use tracing::info;

use crate::audio::vad::get_ort_env;

/// Pure-Rust SenseVoiceSmall INT8 ONNX Speech-to-Text engine.
///
/// Pipeline:
/// 16 kHz mono f32 [-1, 1] -> scale to [-32768, 32767] (`normalize_samples=0`)
/// -> Kaldi 80-dim Hamming Fbank (25ms frame / 10ms shift / preemph 0.97 / snip_edges=true)
/// -> LFR(m=7, n=6) -> 560-dim -> CMVN (loaded from ONNX metadata)
/// -> ONNX Runtime INT8 inference -> CTC greedy argmax -> tokens.txt -> clean Chinese/English text.
pub struct SenseVoiceStt {
    session: Mutex<Session>,
    tokens: Vec<String>,
    neg_mean: Vec<f32>,
    inv_stddev: Vec<f32>,
    lfr_m: usize,
    lfr_n: usize,
    lang_id: i32,
    text_norm_id: i32,
    fbank: KaldiFbank,
}

impl SenseVoiceStt {
    pub fn load(
        model_path: &Path,
        tokens_path: &Path,
        ort_dll: Option<&Path>,
        language: &str,
    ) -> Result<Self> {
        let env = get_ort_env(ort_dll)?;

        let num_threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 6))
            .unwrap_or(4);

        let session = Session::builder(env)
            .map_err(|e| anyhow!("{e}"))?
            .with_intra_threads(num_threads)
            .map_err(|e| anyhow!("{e}"))?
            .with_inter_threads(1)
            .map_err(|e| anyhow!("{e}"))?
            .commit_from_file(model_path)
            .map_err(|e| anyhow!("加载 SenseVoice ONNX ({}) 失败: {e}", model_path.display()))?;

        let meta = session.metadata().map_err(|e| anyhow!("{e}"))?;
        let neg_mean = parse_csv_f32(&meta.custom("neg_mean").unwrap_or_default())?;
        let inv_stddev = parse_csv_f32(&meta.custom("inv_stddev").unwrap_or_default())?;
        if neg_mean.len() != 560 || inv_stddev.len() != 560 {
            return Err(anyhow!(
                "SenseVoice CMVN 维度异常: neg_mean={}, inv_stddev={}",
                neg_mean.len(),
                inv_stddev.len()
            ));
        }

        let lfr_m = meta
            .custom("lfr_window_size")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(7);
        let lfr_n = meta
            .custom("lfr_window_shift")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(6);

        let lang_key = match language.to_lowercase().as_str() {
            "zh" | "zh-cn" => "lang_zh",
            "en" => "lang_en",
            "yue" => "lang_yue",
            "ja" => "lang_ja",
            "ko" => "lang_ko",
            _ => "lang_auto",
        };
        let lang_id = meta
            .custom(lang_key)
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(3);
        let text_norm_id = meta
            .custom("with_itn")
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(14);
        drop(meta);

        let tokens = load_tokens(tokens_path)?;
        info!(
            "SenseVoice INT8 ONNX 就绪: vocab={}, threads={}, lang_id={}, itn={}",
            tokens.len(),
            num_threads,
            lang_id,
            text_norm_id
        );

        Ok(Self {
            session: Mutex::new(session),
            tokens,
            neg_mean,
            inv_stddev,
            lfr_m,
            lfr_n,
            lang_id,
            text_norm_id,
            fbank: KaldiFbank::new(16000, 80, 400, 160),
        })
    }

    /// Transcribe 16 kHz mono f32 audio in [-1.0, 1.0].
    pub fn transcribe(&self, pcm_16k: &[f32]) -> Result<String> {
        if pcm_16k.len() < 400 {
            return Ok(String::new());
        }

        // normalize_samples=0: SenseVoice expects PCM scaled to [-32768, 32767]
        let scaled: Vec<f32> = pcm_16k.iter().map(|&s| s * 32768.0).collect();
        let fb = self.fbank.compute(&scaled);
        if fb.is_empty() {
            return Ok(String::new());
        }

        let (t_lfr, feat) = apply_lfr_cmvn(
            &fb,
            self.lfr_m,
            self.lfr_n,
            &self.neg_mean,
            &self.inv_stddev,
        );
        if t_lfr == 0 {
            return Ok(String::new());
        }

        let t_x = Tensor::from_array(([1usize, t_lfr, 560], feat)).map_err(|e| anyhow!("{e}"))?;
        let t_len = Tensor::from_array(([1usize], vec![t_lfr as i32])).map_err(|e| anyhow!("{e}"))?;
        let t_lang = Tensor::from_array(([1usize], vec![self.lang_id])).map_err(|e| anyhow!("{e}"))?;
        let t_norm = Tensor::from_array(([1usize], vec![self.text_norm_id])).map_err(|e| anyhow!("{e}"))?;

        let mut sess = self.session.lock();
        let outputs = sess
            .run(ort::inputs![
                "x" => t_x,
                "x_length" => t_len,
                "language" => t_lang,
                "text_norm" => t_norm,
            ])
            .map_err(|e| anyhow!("{e}"))?;

        let (shape, slice) = outputs["logits"]
            .try_extract_tensor::<f32>()
            .map_err(|e| anyhow!("{e}"))?;
        if shape.len() != 3 {
            return Err(anyhow!("unexpected logits shape: {:?}", shape));
        }
        let seq_len = shape[1] as usize;
        let vocab = shape[2] as usize;

        // SenseVoice prepends 4 metadata tokens (lang, emotion, event, itn).
        // Skip them and perform greedy CTC decoding on remaining frames.
        let mut raw_ids = Vec::with_capacity(seq_len);
        let mut prev_id = 0usize;
        for t in 4..seq_len {
            let row = &slice[t * vocab..(t + 1) * vocab];
            let mut best_idx = 0usize;
            let mut best_val = f32::NEG_INFINITY;
            for (idx, &v) in row.iter().enumerate() {
                if v > best_val {
                    best_val = v;
                    best_idx = idx;
                }
            }
            if best_idx != 0 && best_idx != prev_id {
                raw_ids.push(best_idx);
            }
            prev_id = best_idx;
        }

        let mut text = String::new();
        for id in raw_ids {
            if let Some(tok) = self.tokens.get(id) {
                if tok.starts_with("<|") && tok.ends_with("|>") {
                    continue;
                }
                if tok == "<unk>" || tok == "<s>" || tok == "</s>" {
                    continue;
                }
                text.push_str(tok);
            }
        }
        let cleaned = text.replace('\u{2581}', " ").trim().to_string();
        Ok(crate::audio::optics_fix::normalize_optics_transcript(&cleaned))
    }

    /// Convenience helper to transcribe a 16kHz PCM WAV file (great for tests & benchmarks).
    pub fn transcribe_wav(&self, wav_path: &Path) -> Result<String> {
        let mut reader = hound::WavReader::open(wav_path)?;
        let spec = reader.spec();
        let samples: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Int => {
                let scale = (1_i64 << (spec.bits_per_sample - 1)) as f32;
                reader
                    .samples::<i32>()
                    .map(|s| s.unwrap_or(0) as f32 / scale)
                    .collect()
            }
            hound::SampleFormat::Float => {
                reader.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect()
            }
        };
        let mono = if spec.channels > 1 {
            let ch = spec.channels as usize;
            samples
                .chunks_exact(ch)
                .map(|c| c.iter().sum::<f32>() / ch as f32)
                .collect()
        } else {
            samples
        };
        let pcm16k = if spec.sample_rate == 16000 {
            mono
        } else {
            crate::audio::resample_linear(&mono, spec.sample_rate, 16000)
        };
        self.transcribe(&pcm16k)
    }
}

fn parse_csv_f32(s: &str) -> Result<Vec<f32>> {
    let mut out = Vec::with_capacity(560);
    for tok in s.split(',') {
        let t = tok.trim();
        if t.is_empty() {
            continue;
        }
        out.push(t.parse::<f32>()?);
    }
    Ok(out)
}

fn load_tokens(path: &Path) -> Result<Vec<String>> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("读取 tokens.txt 失败: {}", path.display()))?;
    let mut pairs: Vec<(usize, String)> = Vec::new();
    let mut max_id = 0usize;
    for line in content.lines() {
        let line = line.trim_end_matches(&['\r', '\n'][..]);
        if line.is_empty() {
            continue;
        }
        if let Some((tok, id_str)) = line.rsplit_once(' ') {
            if let Ok(id) = id_str.parse::<usize>() {
                max_id = max_id.max(id);
                pairs.push((id, tok.to_string()));
            }
        }
    }
    let mut table = vec![String::new(); max_id + 1];
    for (id, tok) in pairs {
        table[id] = tok;
    }
    Ok(table)
}

/// Kaldi-compatible 80-dim Mel Filterbank (matching kaldi-native-fbank / FunASR WavFrontend).
struct KaldiFbank {
    frame_len: usize,
    frame_shift: usize,
    n_fft: usize,
    n_mels: usize,
    window: Vec<f32>,
    mel_bins: Vec<(usize, Vec<f32>)>, // (start_fft_bin, weights)
    fft: Arc<dyn rustfft::Fft<f32>>,
}

impl KaldiFbank {
    fn new(sample_rate: usize, n_mels: usize, frame_len: usize, frame_shift: usize) -> Self {
        let n_fft = frame_len.next_power_of_two(); // 400 -> 512
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(n_fft);

        // Kaldi Hamming window: 0.54 - 0.46 * cos(2*pi*i / (N-1))
        let window: Vec<f32> = (0..frame_len)
            .map(|i| 0.54 - 0.46 * (2.0 * PI * i as f32 / (frame_len - 1) as f32).cos())
            .collect();

        // Kaldi mel scale: mel(f) = 1127 * ln(1 + f / 700), low_freq=20Hz, high_freq=nyquist
        let mel_of = |f: f32| 1127.0_f32 * (1.0 + f / 700.0).ln();
        let low_mel = mel_of(20.0);
        let high_mel = mel_of(sample_rate as f32 / 2.0);
        let mel_delta = (high_mel - low_mel) / (n_mels + 1) as f32;
        let fft_bin_width = sample_rate as f32 / n_fft as f32;
        let num_fft_bins = n_fft / 2;

        let mut mel_bins = Vec::with_capacity(n_mels);
        for m in 0..n_mels {
            let left_mel = low_mel + m as f32 * mel_delta;
            let center_mel = low_mel + (m + 1) as f32 * mel_delta;
            let right_mel = low_mel + (m + 2) as f32 * mel_delta;

            let mut first_idx = None;
            let mut weights = Vec::new();
            for j in 0..=num_fft_bins {
                let freq = fft_bin_width * j as f32;
                let mel = mel_of(freq);
                if mel > left_mel && mel < right_mel {
                    let w = if mel <= center_mel {
                        (mel - left_mel) / (center_mel - left_mel)
                    } else {
                        (right_mel - mel) / (right_mel - center_mel)
                    };
                    if first_idx.is_none() {
                        first_idx = Some(j);
                    }
                    weights.push(w);
                } else if first_idx.is_some() {
                    break;
                }
            }
            mel_bins.push((first_idx.unwrap_or(0), weights));
        }

        Self {
            frame_len,
            frame_shift,
            n_fft,
            n_mels,
            window,
            mel_bins,
            fft,
        }
    }

    fn compute(&self, samples: &[f32]) -> Vec<[f32; 80]> {
        if samples.len() < self.frame_len {
            return Vec::new();
        }
        let num_frames = 1 + (samples.len() - self.frame_len) / self.frame_shift;
        let mut frames = Vec::with_capacity(num_frames);
        let mut buf = vec![Complex::<f32>::new(0.0, 0.0); self.n_fft];
        let mut power = vec![0.0f32; self.n_fft / 2 + 1];
        let mut scratch = vec![Complex::<f32>::new(0.0, 0.0); self.fft.get_inplace_scratch_len()];

        for f in 0..num_frames {
            let start = f * self.frame_shift;
            let slice = &samples[start..start + self.frame_len];

            // Remove DC offset per frame (Kaldi default remove_dc_offset=true)
            let mean: f32 = slice.iter().sum::<f32>() / self.frame_len as f32;

            // Pre-emphasis (0.97) + Hamming window
            for i in 0..self.frame_len {
                let cur = slice[i] - mean;
                let prev = if i == 0 { cur } else { slice[i - 1] - mean };
                let pre = cur - 0.97 * prev;
                buf[i] = Complex::new(pre * self.window[i], 0.0);
            }
            for item in buf.iter_mut().take(self.n_fft).skip(self.frame_len) {
                *item = Complex::new(0.0, 0.0);
            }

            self.fft.process_with_scratch(&mut buf, &mut scratch);

            for k in 0..=self.n_fft / 2 {
                power[k] = buf[k].re * buf[k].re + buf[k].im * buf[k].im;
            }

            let mut mel_frame = [0.0f32; 80];
            for (m, (start_bin, weights)) in self.mel_bins.iter().enumerate() {
                if m >= self.n_mels {
                    break;
                }
                let mut energy = 0.0f32;
                for (offset, &w) in weights.iter().enumerate() {
                    energy += power[start_bin + offset] * w;
                }
                mel_frame[m] = energy.max(1.1920929e-7_f32).ln();
            }
            frames.push(mel_frame);
        }
        frames
    }
}

/// Apply Low Frame Rate (LFR m=7, n=6) stacking + CMVN normalization.
/// Matches FunASR / sherpa-onnx `ApplyLFR` exactly:
/// prepends `(m - 1) / 2` copies of frame 0, then takes stride `n` windows of length `m`.
fn apply_lfr_cmvn(
    fb: &[[f32; 80]],
    m: usize,
    n: usize,
    neg_mean: &[f32],
    inv_stddev: &[f32],
) -> (usize, Vec<f32>) {
    let t = fb.len();
    if t == 0 {
        return (0, Vec::new());
    }
    let left_pad = (m - 1) / 2;
    let t_lfr = (t as f32 / n as f32).ceil() as usize;
    let dim = 80 * m;
    let mut out = Vec::with_capacity(t_lfr * dim);

    for i in 0..t_lfr {
        let base = i * n;
        for k in 0..m {
            let src_idx = if base + k < left_pad {
                0
            } else {
                (base + k - left_pad).min(t - 1)
            };
            let frame = &fb[src_idx];
            let feat_offset = k * 80;
            for j in 0..80 {
                let d = feat_offset + j;
                out.push((frame[j] + neg_mean[d]) * inv_stddev[d]);
            }
        }
    }
    (t_lfr, out)
}
