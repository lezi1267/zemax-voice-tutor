use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc;

use crate::config::AppConfig;
use crate::tts::{decode_mp3_bytes, PcmChunk};

#[derive(Clone)]
pub struct MiniMaxTts {
    http: reqwest::Client,
    api_key: String,
    base_url: String,
    model: String,
    voice: String,
    speed: f32,
    group_id: String,
}

impl MiniMaxTts {
    pub fn new(cfg: &AppConfig) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .pool_idle_timeout(Duration::from_secs(60))
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            api_key: cfg.minimax_api_key.clone(),
            base_url: cfg.minimax_base_url.clone(),
            model: cfg.minimax_model.clone(),
            voice: cfg.minimax_voice.clone(),
            speed: cfg.minimax_speed,
            group_id: cfg.minimax_group_id.clone(),
        }
    }

    /// Stream MiniMax t2a_v2 audio using `stream: true` + raw PCM output (zero MP3 header wait!),
    /// falling back gracefully if MP3 is returned.
    pub async fn synthesize_stream(&self, text: &str, tx: mpsc::Sender<PcmChunk>) -> Result<()> {
        if self.api_key.is_empty() {
            return Err(anyhow!("未配置 MINIMAX_API_KEY"));
        }

        let url = if self.group_id.is_empty() {
            self.base_url.clone()
        } else {
            format!("{}?GroupId={}", self.base_url, self.group_id)
        };

        // Request streaming PCM (24 kHz mono s16le) so the very first SSE chunk plays in <1ms!
        let sample_rate = 24000_u32;
        let body = json!({
            "model": self.model,
            "text": text,
            "stream": true,
            "language_boost": "Chinese",
            "voice_setting": {
                "voice_id": self.voice,
                "speed": self.speed,
                "vol": 1.0,
                "pitch": 0
            },
            "audio_setting": {
                "sample_rate": sample_rate,
                "bitrate": 128000,
                "format": "pcm",
                "channel": 1
            }
        });

        let resp = self
            .http
            .post(&url)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let st = resp.status();
            let txt = resp.text().await.unwrap_or_default();
            return Err(anyhow!(
                "MiniMax TTS HTTP {}: {}",
                st.as_u16(),
                txt.chars().take(200).collect::<String>()
            ));
        }

        let is_sse = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|ct| ct.contains("event-stream"))
            .unwrap_or(true);

        if !is_sse {
            let v: Value = resp.json().await?;
            check_minimax_status(&v)?;
            if let Some(hex_audio) = v["data"]["audio"].as_str() {
                emit_hex_audio(hex_audio, sample_rate, &tx).await?;
            }
            return Ok(());
        }

        let mut stream = resp.bytes_stream();
        let mut line_buf = Vec::<u8>::with_capacity(8192);
        let mut leftover_byte: Option<u8> = None;

        while let Some(chunk_res) =
            tokio::time::timeout(Duration::from_secs(25), stream.next())
                .await
                .map_err(|_| anyhow!("MiniMax TTS 流式读取超时"))?
        {
            let chunk = chunk_res?;
            line_buf.extend_from_slice(&chunk);

            while let Some(pos) = line_buf.iter().position(|&b| b == b'\n') {
                let raw_line: Vec<u8> = line_buf.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&raw_line).trim().to_string();
                if line.is_empty() {
                    continue;
                }
                let payload = if let Some(rest) = line.strip_prefix("data:") {
                    rest.trim()
                } else if line.starts_with('{') {
                    line.as_str()
                } else {
                    continue;
                };
                if payload == "[DONE]" {
                    return Ok(());
                }
                let obj: Value = match serde_json::from_str(payload) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                check_minimax_status(&obj)?;

                // MiniMax SSE sends incremental chunks with status=1 and a final summary chunk
                // containing `extra_info` or status=2 (aggregated full audio) — skip it to avoid replay.
                let status_val = obj["data"]["status"].as_i64().unwrap_or(1);
                if status_val == 2 || obj.get("extra_info").is_some() {
                    continue;
                }

                if let Some(hex_audio) = obj["data"]["audio"].as_str() {
                    if hex_audio.is_empty() {
                        continue;
                    }
                    let mut raw = hex::decode(hex_audio)?;
                    if let Some(prev) = leftover_byte.take() {
                        raw.insert(0, prev);
                    }
                    if raw.len() % 2 == 1 {
                        leftover_byte = raw.pop();
                    }
                    if raw.is_empty() {
                        continue;
                    }
                    let samples = s16le_to_f32(&raw);
                    if tx
                        .send(PcmChunk {
                            samples,
                            sample_rate,
                        })
                        .await
                        .is_err()
                    {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }
}

fn check_minimax_status(v: &Value) -> Result<()> {
    if let Some(code) = v["base_resp"]["status_code"].as_i64() {
        if code != 0 {
            let msg = v["base_resp"]["status_msg"]
                .as_str()
                .unwrap_or("unknown error");
            return Err(anyhow!("MiniMax API 错误 {code}: {msg}"));
        }
    }
    Ok(())
}

async fn emit_hex_audio(hex_audio: &str, sample_rate: u32, tx: &mpsc::Sender<PcmChunk>) -> Result<()> {
    if hex_audio.is_empty() {
        return Ok(());
    }
    let bytes = hex::decode(hex_audio)?;
    // Detect if MP3 header (ID3 or 0xFF 0xFB/0xF3/0xF2) vs raw PCM s16le
    let looks_mp3 = bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0);
    let chunk = if looks_mp3 {
        decode_mp3_bytes(&bytes)?
    } else {
        PcmChunk {
            samples: s16le_to_f32(&bytes),
            sample_rate,
        }
    };
    let _ = tx.send(chunk).await;
    Ok(())
}

fn s16le_to_f32(raw: &[u8]) -> Vec<f32> {
    let mut out = Vec::with_capacity(raw.len() / 2);
    for pair in raw.chunks_exact(2) {
        let v = i16::from_le_bytes([pair[0], pair[1]]);
        out.push(v as f32 / 32768.0);
    }
    out
}
