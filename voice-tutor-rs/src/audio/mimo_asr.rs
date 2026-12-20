use anyhow::{anyhow, Result};
use base64::Engine;
use serde_json::{json, Value};
use std::io::Cursor;
use std::time::Duration;

use crate::config::AppConfig;

/// Xiaomi MiMo ASR client (`mimo-v2.5-asr` via OpenAI-compatible `/v1/chat/completions` + `input_audio`).
#[derive(Clone)]
pub struct MiMoAsrClient {
    http: reqwest::Client,
    api_key: String,
    base_url: String,
    model: String,
    language: String,
}

impl MiMoAsrClient {
    pub fn new(cfg: &AppConfig) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(25))
            .pool_idle_timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let lang = match cfg.stt_language.to_lowercase().as_str() {
            "zh" | "zh-cn" => "zh",
            "en" => "en",
            _ => "auto",
        };
        Self {
            http,
            api_key: cfg.mimo_api_key.clone(),
            base_url: cfg.mimo_base_url.trim_end_matches('/').to_string(),
            model: cfg.mimo_asr_model.clone(),
            language: lang.to_string(),
        }
    }

    pub fn is_configured(&self) -> bool {
        !self.api_key.is_empty()
    }

    /// Encode 16 kHz mono f32 PCM [-1, 1] into an in-memory 16-bit WAV and transcribe via `mimo-v2.5-asr`.
    pub async fn transcribe(&self, pcm_16k: &[f32]) -> Result<String> {
        if self.api_key.is_empty() {
            return Err(anyhow!("未配置 MIMO_API_KEY"));
        }
        if pcm_16k.len() < 400 {
            return Ok(String::new());
        }

        let wav_bytes = encode_pcm16_wav(pcm_16k, 16000)?;
        let data_url = format!(
            "data:audio/wav;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&wav_bytes)
        );

        let url = format!("{}/chat/completions", self.base_url);
        let body = json!({
            "model": self.model,
            "messages": [{
                "role": "user",
                "content": [{
                    "type": "input_audio",
                    "input_audio": {
                        "data": data_url,
                        "format": "wav"
                    }
                }]
            }],
            "asr_options": {
                "language": self.language,
                "stream": false
            }
        });

        let resp = self
            .http
            .post(&url)
            .bearer_auth(&self.api_key)
            .header("api-key", &self.api_key)
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let st = resp.status();
            let txt = resp.text().await.unwrap_or_default();
            return Err(anyhow!(
                "MiMo ASR HTTP {}: {}",
                st.as_u16(),
                txt.chars().take(200).collect::<String>()
            ));
        }

        let v: Value = resp.json().await?;
        Ok(crate::audio::optics_fix::normalize_optics_transcript(&extract_transcript(&v)))
    }
}

pub fn encode_pcm16_wav(pcm: &[f32], sample_rate: u32) -> Result<Vec<u8>> {
    let mut cursor = Cursor::new(Vec::<u8>::with_capacity(pcm.len() * 2 + 44));
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    {
        let mut writer = hound::WavWriter::new(&mut cursor, spec)?;
        for &s in pcm {
            let q = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            writer.write_sample(q)?;
        }
        writer.finalize()?;
    }
    Ok(cursor.into_inner())
}

fn extract_transcript(v: &Value) -> String {
    v["choices"][0]["message"]["content"]
        .as_str()
        .or_else(|| v["text"].as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_encode_pcm16_wav_roundtrip() {
        let pcm: Vec<f32> = (0..1600).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let wav = encode_pcm16_wav(&pcm, 16000).unwrap();
        assert!(wav.starts_with(b"RIFF"));
        assert_eq!(wav.len(), 44 + 1600 * 2);

        let fake_resp = json!({
            "choices": [{ "message": { "content": "  把R2半径改成63.7  " } }]
        });
        assert_eq!(extract_transcript(&fake_resp), "把R2半径改成63.7");
    }
}
