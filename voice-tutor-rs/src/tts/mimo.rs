use anyhow::{anyhow, Result};
use base64::Engine;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::io::Cursor;
use std::time::Duration;
use tokio::sync::mpsc;

use crate::config::AppConfig;
use crate::tts::{decode_mp3_bytes, PcmChunk};

/// Xiaomi MiMo Open Platform TTS client (`mimo-v2.5-tts`, currently limited-time free!).
///
/// Protocol (`https://api.xiaomimimo.com/v1/chat/completions`):
/// - `user` message carries natural-language style / tone instruction (`MIMO_TTS_STYLE`).
/// - `assistant` message carries the exact text to speak.
/// - `audio`: `{ "format": "pcm16", "voice": "<voice>" }` with `stream: true` emits SSE deltas
///   containing `choices[0].delta.audio.data` (Base64 24 kHz mono s16le PCM), and gracefully
///   handles WAV/MP3 payloads when non-streaming or WAV headers are returned.
#[derive(Clone)]
pub struct MiMoTts {
    http: reqwest::Client,
    api_key: String,
    base_url: String,
    model: String,
    voice: String,
    style: String,
}

impl MiMoTts {
    pub fn new(cfg: &AppConfig) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .pool_idle_timeout(Duration::from_secs(60))
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            api_key: cfg.mimo_api_key.clone(),
            base_url: cfg.mimo_base_url.trim_end_matches('/').to_string(),
            model: cfg.mimo_tts_model.clone(),
            voice: cfg.mimo_tts_voice.clone(),
            style: cfg.mimo_tts_style.clone(),
        }
    }

    pub async fn synthesize_stream(&self, text: &str, tx: mpsc::Sender<PcmChunk>) -> Result<()> {
        if self.api_key.is_empty() {
            return Err(anyhow!("未配置 MIMO_API_KEY"));
        }

        let url = format!("{}/chat/completions", self.base_url);
        let mut messages = Vec::new();
        if !self.style.trim().is_empty() {
            messages.push(json!({
                "role": "user",
                "content": self.style
            }));
        }
        messages.push(json!({
            "role": "assistant",
            "content": text
        }));

        let body = json!({
            "model": self.model,
            "messages": messages,
            "stream": true,
            "audio": {
                "format": "pcm16",
                "voice": self.voice
            }
        });

        let resp = tokio::time::timeout(
            Duration::from_secs(15),
            self.http
                .post(&url)
                .bearer_auth(&self.api_key)
                .header("api-key", &self.api_key)
                .json(&body)
                .send(),
        )
        .await
        .map_err(|_| anyhow!("MiMo TTS 请求响应头超时(15s)"))??;

        if !resp.status().is_success() {
            let st = resp.status();
            let err = resp.text().await.unwrap_or_default();
            return Err(anyhow!(
                "MiMo TTS HTTP {}: {}",
                st.as_u16(),
                err.chars().take(240).collect::<String>()
            ));
        }

        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();

        if !content_type.contains("event-stream") {
            let v: Value = resp.json().await?;
            let b64 = extract_audio_b64(&v)
                .ok_or_else(|| anyhow!("MiMo TTS 非流式响应未包含 audio.data"))?;
            let bytes = base64::engine::general_purpose::STANDARD.decode(b64.trim())?;
            let chunk = decode_auto_audio(&bytes, 24000)?;
            let _ = tx.send(chunk).await;
            return Ok(());
        }

        let mut stream = resp.bytes_stream();
        let mut line_buf = Vec::<u8>::with_capacity(8192);
        let mut leftover_byte: Option<u8> = None;
        let mut first_chunk = true;
        let mut sample_rate = 24000_u32;

        while let Some(chunk_res) =
            tokio::time::timeout(Duration::from_secs(25), stream.next())
                .await
                .map_err(|_| anyhow!("MiMo TTS 流式读取超时"))?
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
                let Ok(obj) = serde_json::from_str::<Value>(payload) else {
                    continue;
                };
                let Some(b64) = extract_audio_b64(&obj) else {
                    continue;
                };
                if b64.is_empty() {
                    continue;
                }
                let Ok(mut raw) = base64::engine::general_purpose::STANDARD.decode(b64.trim())
                else {
                    continue;
                };

                // If first chunk carries a RIFF/WAV header, parse its sample rate & strip 44-byte header
                if first_chunk {
                    first_chunk = false;
                    if raw.len() >= 44 && &raw[0..4] == b"RIFF" && &raw[8..12] == b"WAVE" {
                        if let Some((sr, data_off)) = parse_wav_header(&raw) {
                            sample_rate = sr;
                            raw.drain(..data_off);
                        }
                    } else if raw.starts_with(b"ID3")
                        || (raw.len() >= 2 && raw[0] == 0xFF && (raw[1] & 0xE0) == 0xE0)
                    {
                        if let Ok(decoded) = decode_mp3_bytes(&raw) {
                            let _ = tx.send(decoded).await;
                        }
                        continue;
                    }
                }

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
        Ok(())
    }
}

fn extract_audio_b64(v: &Value) -> Option<&str> {
    v["choices"][0]["delta"]["audio"]["data"]
        .as_str()
        .or_else(|| v["choices"][0]["message"]["audio"]["data"].as_str())
        .or_else(|| v["audio"]["data"].as_str())
}

fn parse_wav_header(buf: &[u8]) -> Option<(u32, usize)> {
    if buf.len() < 44 || &buf[0..4] != b"RIFF" || &buf[8..12] != b"WAVE" {
        return None;
    }
    let sr = u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]);
    // Walk subchunks to locate "data"
    let mut pos = 12usize;
    while pos + 8 <= buf.len() {
        let id = &buf[pos..pos + 4];
        let sz = u32::from_le_bytes([buf[pos + 4], buf[pos + 5], buf[pos + 6], buf[pos + 7]])
            as usize;
        if id == b"data" {
            return Some((if sr > 0 { sr } else { 24000 }, pos + 8));
        }
        pos = pos.saturating_add(8).saturating_add(sz);
    }
    Some((if sr > 0 { sr } else { 24000 }, 44))
}

fn decode_auto_audio(bytes: &[u8], default_sr: u32) -> Result<PcmChunk> {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        let mut reader = hound::WavReader::new(Cursor::new(bytes))?;
        let spec = reader.spec();
        let samples_raw: Vec<f32> = match spec.sample_format {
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
        let ch = spec.channels.max(1) as usize;
        let mono = if ch == 1 {
            samples_raw
        } else {
            samples_raw
                .chunks_exact(ch)
                .map(|c| c.iter().sum::<f32>() / ch as f32)
                .collect()
        };
        return Ok(PcmChunk {
            samples: mono,
            sample_rate: spec.sample_rate,
        });
    }
    if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0)
    {
        return decode_mp3_bytes(bytes);
    }
    Ok(PcmChunk {
        samples: s16le_to_f32(bytes),
        sample_rate: default_sr,
    })
}

fn s16le_to_f32(raw: &[u8]) -> Vec<f32> {
    let mut out = Vec::with_capacity(raw.len() / 2);
    for pair in raw.chunks_exact(2) {
        out.push(i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mimo_tts_extract_and_decode_wav() {
        let mut wav_buf = Cursor::new(Vec::<u8>::new());
        {
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: 24000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut w = hound::WavWriter::new(&mut wav_buf, spec).unwrap();
            for i in 0..240 {
                w.write_sample(((i as f32 * 0.1).sin() * 12000.0) as i16)
                    .unwrap();
            }
            w.finalize().unwrap();
        }
        let raw = wav_buf.into_inner();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
        let sse = json!({
            "choices": [{ "delta": { "audio": { "data": b64 } } }]
        });
        assert_eq!(extract_audio_b64(&sse), Some(b64.as_str()));
        let decoded = decode_auto_audio(&raw, 24000).unwrap();
        assert_eq!(decoded.sample_rate, 24000);
        assert_eq!(decoded.samples.len(), 240);
        let (sr, off) = parse_wav_header(&raw).unwrap();
        assert_eq!(sr, 24000);
        assert_eq!(off, 44);
    }
}
