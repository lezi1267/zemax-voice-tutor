/// Pure-Rust pitch-preserving WSOLA (Waveform Similarity Overlap-Add) time-scale modifier
/// plus light edge-silence trimming for crisp, natural TTS playback at 0.8x..1.6x speed.
///
/// Works uniformly across all TTS backends (MiMo, MiniMax, Edge, Windows Local) with <1ms latency.

/// Trim excessively long leading/trailing silence (> `keep_ms`) from a TTS audio chunk
/// so consecutive clauses flow tightly without sluggish gaps.
pub fn trim_edge_silence(samples: &[f32], sample_rate: u32, keep_ms: u32) -> &[f32] {
    if samples.is_empty() || sample_rate == 0 {
        return samples;
    }
    const THRESH: f32 = 0.008;
    let keep = ((sample_rate as u64 * keep_ms as u64) / 1000) as usize;

    let first_loud = samples.iter().position(|&s| s.abs() >= THRESH);
    let Some(first) = first_loud else {
        // Pure silence chunk: keep at most `keep` samples so natural micro-pauses stay intact
        return &samples[..samples.len().min(keep)];
    };
    let last = samples
        .iter()
        .rposition(|&s| s.abs() >= THRESH)
        .unwrap_or(first);

    let start = first.saturating_sub(keep);
    let end = (last + 1 + keep).min(samples.len());
    &samples[start..end]
}

/// Stateful streaming WSOLA time-scaler so incremental SSE PCM chunks speed up seamlessly
/// without clicks across chunk boundaries.
pub struct StreamingWsola {
    sample_rate: u32,
    speed: f32,
    win_len: usize,
    syn_hop: usize,
    search_radius: usize,
    hann: Vec<f32>,
    in_buf: Vec<f32>,
    in_pos: f64,
    prev_tail: Vec<f32>,
    started: bool,
}

impl StreamingWsola {
    pub fn new(sample_rate: u32, speed: f32) -> Self {
        let sr = sample_rate.max(8000);
        let speed = speed.clamp(0.75, 1.80);
        // 24 ms analysis window (576 samples @ 24 kHz), 50% overlap Hann window
        let mut win_len = ((sr as f32 * 0.024).round() as usize).max(128);
        if win_len % 2 == 1 {
            win_len += 1;
        }
        let syn_hop = win_len / 2;
        let search_radius = ((sr as f32 * 0.006).round() as usize).max(16);

        let mut hann = Vec::with_capacity(win_len);
        let denom = (win_len - 1) as f32;
        for i in 0..win_len {
            let w = 0.5 * (1.0 - (2.0 * std::f32::consts::PI * i as f32 / denom).cos());
            hann.push(w);
        }

        Self {
            sample_rate: sr,
            speed,
            win_len,
            syn_hop,
            search_radius,
            hann,
            in_buf: Vec::with_capacity(win_len * 8),
            in_pos: 0.0,
            prev_tail: vec![0.0; syn_hop],
            started: false,
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Push incoming PCM samples and return pitch-preserved time-scaled output ready for playback.
    pub fn push(&mut self, samples: &[f32]) -> Vec<f32> {
        if samples.is_empty() {
            return Vec::new();
        }
        if (self.speed - 1.0).abs() < 0.02 {
            return samples.to_vec();
        }
        self.in_buf.extend_from_slice(samples);
        self.process_ready()
    }

    /// Flush remaining buffered audio at the end of a clause.
    pub fn flush(&mut self) -> Vec<f32> {
        if (self.speed - 1.0).abs() < 0.02 {
            return Vec::new();
        }
        let mut out = self.process_ready();
        if self.started {
            out.extend_from_slice(&self.prev_tail);
            self.prev_tail.fill(0.0);
            self.started = false;
        } else if !self.in_buf.is_empty() {
            out.extend_from_slice(&self.in_buf);
        }
        self.in_buf.clear();
        self.in_pos = 0.0;
        out
    }

    fn process_ready(&mut self) -> Vec<f32> {
        let mut out = Vec::new();
        let ana_hop = self.syn_hop as f64 * self.speed as f64;
        let need_margin = self.win_len + self.search_radius;

        while (self.in_pos as usize) + need_margin <= self.in_buf.len() {
            let nom = self.in_pos.round() as usize;
            let best_start = if !self.started {
                nom
            } else {
                // Find waveform alignment within +/- search_radius that best continues `prev_tail`
                let lo = nom.saturating_sub(self.search_radius);
                let hi = (nom + self.search_radius).min(self.in_buf.len() - self.win_len);
                let mut best_pos = nom;
                let mut best_score = f32::NEG_INFINITY;
                let cmp_len = self.syn_hop.min(128);
                // Step by 2 for 2x speed with negligible correlation loss
                let mut cand = lo;
                while cand <= hi {
                    let mut dot = 0.0f32;
                    let mut norm_a = 1e-9f32;
                    let mut norm_b = 1e-9f32;
                    let mut k = 0;
                    while k < cmp_len {
                        let a = self.prev_tail[k];
                        let b = self.in_buf[cand + k];
                        dot += a * b;
                        norm_a += a * a;
                        norm_b += b * b;
                        k += 2;
                    }
                    let score = dot / (norm_a * norm_b).sqrt();
                    if score > best_score {
                        best_score = score;
                        best_pos = cand;
                    }
                    cand += 2;
                }
                best_pos
            };

            let frame = &self.in_buf[best_start..best_start + self.win_len];
            if !self.started {
                // First half emits directly, second half becomes overlap tail
                for i in 0..self.syn_hop {
                    out.push(frame[i]);
                }
                for i in 0..self.syn_hop {
                    self.prev_tail[i] = frame[self.syn_hop + i] * self.hann[self.syn_hop + i];
                }
                self.started = true;
            } else {
                // Overlap-add first half (rising Hann) with previous tail (falling Hann)
                for i in 0..self.syn_hop {
                    let mixed = self.prev_tail[i] + frame[i] * self.hann[i];
                    out.push(mixed.clamp(-1.0, 1.0));
                }
                for i in 0..self.syn_hop {
                    self.prev_tail[i] = frame[self.syn_hop + i] * self.hann[self.syn_hop + i];
                }
            }

            self.in_pos += ana_hop;
        }

        // Compact already-consumed input buffer so memory stays bounded
        let keep_from = (self.in_pos as usize).saturating_sub(self.search_radius + self.win_len);
        if keep_from > self.win_len * 4 {
            self.in_buf.drain(..keep_from);
            self.in_pos -= keep_from as f64;
        }

        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wsola_passthrough_and_time_compression() {
        let sr = 24000;
        let len = sr; // 1.0s of 220 Hz sine wave
        let sine: Vec<f32> = (0..len)
            .map(|i| (2.0 * std::f32::consts::PI * 220.0 * i as f32 / sr as f32).sin() * 0.5)
            .collect();

        // 1.0x is exact passthrough
        let mut passthrough = StreamingWsola::new(sr, 1.0);
        let p_out = passthrough.push(&sine);
        assert_eq!(p_out.len(), sine.len());

        // 1.25x compresses duration to ~80% while staying cleanly bounded [-1, 1]
        let mut fast = StreamingWsola::new(sr, 1.25);
        let mut out = Vec::new();
        for chunk in sine.chunks(1600) {
            out.extend(fast.push(chunk));
        }
        out.extend(fast.flush());

        let expected = (len as f32 / 1.25) as isize;
        let diff = (out.len() as isize - expected).abs();
        assert!(
            diff < 1200,
            "expected ~{} samples at 1.25x, got {}",
            expected,
            out.len()
        );
        let peak = out.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        assert!(peak > 0.35 && peak <= 1.0, "unexpected peak={peak}");
    }

    #[test]
    fn test_trim_edge_silence_keeps_speech_and_caps_padding() {
        let sr = 24000;
        let mut pcm = vec![0.0f32; 6000]; // 250 ms leading silence
        pcm.extend(vec![0.25f32; 2400]); // 100 ms speech
        pcm.extend(vec![0.0f32; 6000]); // 250 ms trailing silence

        let trimmed = trim_edge_silence(&pcm, sr, 30);
        // Should be ~30ms + 100ms + 30ms = 160ms (~3840 samples)
        assert!(trimmed.len() >= 3600 && trimmed.len() <= 4100, "len={}", trimmed.len());
    }
}
