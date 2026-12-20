pub mod edge;
pub mod local;
pub mod mimo;
pub mod minimax;

use anyhow::{anyhow, Result};
use std::io::Cursor;
use std::sync::Arc;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use tokio::sync::mpsc;
use tracing::warn;

use crate::audio::playback::AudioPlayer;
use crate::audio::speed::StreamingWsola;
use crate::audio::AudioState;
use crate::config::{AppConfig, TtsEngine};
use crate::latency::LatencyTracker;
use crate::text_clean::plain_for_tts;

#[derive(Debug, Clone)]
pub struct PcmChunk {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

#[derive(Clone)]
pub struct TtsRouter {
    engine: TtsEngine,
    minimax: minimax::MiniMaxTts,
    mimo: mimo::MiMoTts,
    edge: edge::EdgeTts,
    voice_speed: f32,
}

impl TtsRouter {
    pub fn new(cfg: &AppConfig) -> Self {
        Self {
            engine: cfg.tts_engine.clone(),
            minimax: minimax::MiniMaxTts::new(cfg),
            mimo: mimo::MiMoTts::new(cfg),
            edge: edge::EdgeTts::new(&cfg.edge_voice, cfg.voice_speed),
            voice_speed: cfg.voice_speed,
        }
    }

    /// Synthesize one clause/sentence into incremental PCM chunks over `tx` (true streaming!).
    /// Automatically falls back to local Windows SpeechSynthesizer if cloud TTS fails.
    pub async fn synthesize_stream(
        &self,
        raw_text: &str,
        tx: mpsc::Sender<PcmChunk>,
    ) -> Result<()> {
        let text = plain_for_tts(raw_text);
        let text = text.trim();
        if text.is_empty() {
            return Ok(());
        }

        let res = match self.engine {
            TtsEngine::MiniMax => self.minimax.synthesize_stream(text, tx.clone()).await,
            TtsEngine::MiMo => self.mimo.synthesize_stream(text, tx.clone()).await,
            TtsEngine::Edge => self.edge.synthesize_stream(text, tx.clone()).await,
            TtsEngine::Local => local::synthesize_local(text, self.voice_speed, tx.clone()).await,
        };

        if let Err(e) = res {
            if self.engine != TtsEngine::Local {
                warn!("云端 TTS ({:?}) 失败: {} — 自动降级到本地 Windows 语音", self.engine, e);
                return local::synthesize_local(text, self.voice_speed, tx).await;
            }
            return Err(e);
        }
        Ok(())
    }

    /// Play a stream of clauses with **lookahead prefetching**:
    /// Synthesizes clause N+1 concurrently while playing clause N, eliminating inter-sentence gaps!
    /// Immediately stops & cancels in-flight synthesis if `audio_state.current_gen() != gen`.
    pub async fn speak_clauses(
        self: &Arc<Self>,
        mut text_rx: mpsc::Receiver<String>,
        player: &AudioPlayer,
        audio_state: &AudioState,
        latency: &LatencyTracker,
        gen: u64,
        on_spoken: impl Fn(&str) + Send + Sync + 'static,
    ) {
        let on_spoken = Arc::new(on_spoken);
        // Ordered queue of prefetched synthesis streams (capacity 2: play current + prefetch next!)
        let (pref_tx, mut pref_rx) =
            mpsc::channel::<(String, mpsc::Receiver<PcmChunk>, tokio::task::JoinHandle<()>)>(2);

        let router = self.clone();
        let state_prod = audio_state.clone();
        let producer = tokio::spawn(async move {
            while let Some(clause) = text_rx.recv().await {
                if state_prod.current_gen() != gen {
                    break;
                }
                let cleaned = plain_for_tts(&clause);
                let trimmed = cleaned.trim().to_string();
                if trimmed.is_empty() {
                    continue;
                }
                let (pcm_tx, pcm_rx) = mpsc::channel::<PcmChunk>(16);
                let r = router.clone();
                let t = trimmed.clone();
                let handle = tokio::spawn(async move {
                    if let Err(e) = r.synthesize_stream(&t, pcm_tx).await {
                        warn!("TTS 合成失败: {}", e);
                    }
                });
                if pref_tx.send((trimmed, pcm_rx, handle)).await.is_err() {
                    break;
                }
            }
        });

        let mut marked_audio = false;
        while let Some((spoken_text, mut pcm_rx, handle)) = pref_rx.recv().await {
            if audio_state.current_gen() != gen {
                handle.abort();
                break;
            }
            on_spoken(&spoken_text);

            // Live speed from AudioState (user can toggle 1.0x / 1.15x / 1.25x / 1.4x on the fly!)
            let speed = audio_state.tts_speed();
            let mut scaler: Option<StreamingWsola> = None;
            let mut last_sr = 24000_u32;

            // Adaptive streaming jitter pre-buffer (~700ms scaled with playback speed):
            // MiMo TTS SSE chunks can have 350~700ms inter-chunk jitter spikes; buffering a brief
            // runway before starting playback prevents mid-sentence underruns and button flicker,
            // while short clauses flush immediately on stream EOF.
            let prebuf_secs = (0.70 * speed).clamp(0.55, 1.10);
            let mut prebuf: Vec<f32> = Vec::new();
            let mut started_clause = false;
            let mut trimmed_lead = false;

            while let Some(chunk) = pcm_rx.recv().await {
                if audio_state.current_gen() != gen {
                    handle.abort();
                    break;
                }
                if chunk.samples.is_empty() {
                    continue;
                }
                last_sr = chunk.sample_rate;

                // Only trim excessive leading silence on the very first audible portion of a clause;
                // NEVER chop mid-stream chunks (which causes choppy consonants and clicks).
                let slice: &[f32] = if !trimmed_lead {
                    const THRESH: f32 = 0.008;
                    if let Some(first_loud) = chunk.samples.iter().position(|&s| s.abs() >= THRESH) {
                        trimmed_lead = true;
                        let keep = (chunk.sample_rate as usize * 35) / 1000;
                        &chunk.samples[first_loud.saturating_sub(keep)..]
                    } else {
                        continue;
                    }
                } else {
                    &chunk.samples
                };

                let processed = if (speed - 1.0).abs() >= 0.02 {
                    let s = scaler.get_or_insert_with(|| StreamingWsola::new(chunk.sample_rate, speed));
                    if s.sample_rate() != chunk.sample_rate {
                        *s = StreamingWsola::new(chunk.sample_rate, speed);
                    }
                    s.push(slice)
                } else {
                    slice.to_vec()
                };

                if processed.is_empty() {
                    continue;
                }

                if !started_clause {
                    prebuf.extend_from_slice(&processed);
                    let target_samples = (chunk.sample_rate as f32 * prebuf_secs) as usize;
                    if prebuf.len() < target_samples {
                        continue;
                    }
                    started_clause = true;
                    if !marked_audio {
                        marked_audio = true;
                        latency.mark("first_audio");
                    }
                    let batch = std::mem::take(&mut prebuf);
                    let ok = player.push_pcm(&batch, chunk.sample_rate, gen).await;
                    if !ok {
                        handle.abort();
                        break;
                    }
                    latency.mark("playback_started");
                } else {
                    let ok = player.push_pcm(&processed, chunk.sample_rate, gen).await;
                    if !ok {
                        handle.abort();
                        break;
                    }
                }
            }

            // Flush any buffered short clause + remaining WSOLA overlap tail at clause EOF
            if audio_state.current_gen() == gen {
                if let Some(mut s) = scaler {
                    let tail = s.flush();
                    if !tail.is_empty() {
                        prebuf.extend_from_slice(&tail);
                    }
                }
                if !prebuf.is_empty() {
                    if !marked_audio {
                        marked_audio = true;
                        latency.mark("first_audio");
                    }
                    let _ = player.push_pcm(&prebuf, last_sr, gen).await;
                    latency.mark("playback_started");
                }
            } else {
                handle.abort();
                break;
            }
        }
        producer.abort();
    }
}

/// Pure-Rust MP3 bytes -> mono f32 PCM decoder using `symphonia`.
pub fn decode_mp3_bytes(mp3_bytes: &[u8]) -> Result<PcmChunk> {
    if mp3_bytes.is_empty() {
        return Ok(PcmChunk {
            samples: Vec::new(),
            sample_rate: 24000,
        });
    }
    let cursor = Cursor::new(mp3_bytes.to_vec());
    let mss = MediaSourceStream::new(Box::new(cursor), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp3");

    let probed = symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    )?;

    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| anyhow!("MP3 流中未找到音频轨"))?;
    let sample_rate = track.codec_params.sample_rate.unwrap_or(24000);
    let track_id = track.id;

    let mut decoder =
        symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())?;

    let mut pcm_mono = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(symphonia::core::errors::Error::IoError(e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(_) => break,
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(_) => continue,
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let mut sbuf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        sbuf.copy_interleaved_ref(decoded);
        let interleaved = sbuf.samples();
        if channels == 1 {
            pcm_mono.extend_from_slice(interleaved);
        } else {
            for frame in interleaved.chunks_exact(channels) {
                let sum: f32 = frame.iter().copied().sum();
                pcm_mono.push(sum / channels as f32);
            }
        }
    }

    Ok(PcmChunk {
        samples: pcm_mono,
        sample_rate,
    })
}
