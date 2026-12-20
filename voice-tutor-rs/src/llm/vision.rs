use anyhow::{anyhow, Result};
use base64::Engine;
use image::DynamicImage;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::config::AppConfig;

const GLM_URL: &str = "https://open.bigmodel.cn/api/paas/v4/chat/completions";
const MAX_SIDE: u32 = 1280;

#[derive(Clone)]
pub struct VisionClient {
    http: reqwest::Client,
    api_key: String,
    models: Vec<String>,
    pub main_vision: bool,
    pending: Arc<Mutex<Vec<(Instant, String)>>>,
}

impl VisionClient {
    pub fn new(cfg: &AppConfig) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(90))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            api_key: cfg.glm_api_key.clone(),
            models: cfg.glm_vision_models.clone(),
            main_vision: cfg.main_vision,
            pending: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn encode_jpeg_b64(img: &DynamicImage) -> Result<String> {
        let resized = if img.width() > MAX_SIDE || img.height() > MAX_SIDE {
            img.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Lanczos3)
        } else {
            img.clone()
        };
        let rgb = resized.to_rgb8();
        let mut buf = Cursor::new(Vec::new());
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 88);
        enc.encode_image(&rgb)?;
        Ok(base64::engine::general_purpose::STANDARD.encode(buf.into_inner()))
    }

    pub fn queue_for_main_vision(&self, img: &DynamicImage) {
        if !self.main_vision {
            return;
        }
        let mut g = self.pending.lock();
        if g.len() < 2 {
            if let Ok(b64) = Self::encode_jpeg_b64(img) {
                g.push((Instant::now(), b64));
            }
        }
    }

    pub fn take_pending_messages(&self) -> Vec<Value> {
        let mut g = self.pending.lock();
        let now = Instant::now();
        let mut msgs = Vec::new();
        for (ts, b64) in g.drain(..) {
            if now.duration_since(ts) <= Duration::from_secs(60) {
                msgs.push(json!({
                    "role": "user",
                    "content": [
                        { "type": "image_url", "image_url": { "url": b64 } },
                        { "type": "text", "text": "这是学生屏幕的截图,直接看它。" }
                    ]
                }));
            }
        }
        msgs
    }

    pub async fn ask_image(&self, img: &DynamicImage, question: &str) -> Result<String> {
        if self.api_key.is_empty() {
            return Err(anyhow!(".env 里没配 GLM_API_KEY"));
        }
        let b64 = Self::encode_jpeg_b64(img)?;
        let mut last_err = String::new();
        let models = if self.models.is_empty() {
            vec!["glm-4.6v-flash".to_string(), "glm-4v-flash".to_string()]
        } else {
            self.models.clone()
        };

        for model in &models {
            let body = json!({
                "model": model,
                "max_tokens": 800,
                "thinking": { "type": "disabled" },
                "messages": [{
                    "role": "user",
                    "content": [
                        { "type": "image_url", "image_url": { "url": b64 } },
                        { "type": "text", "text": question }
                    ]
                }]
            });
            let resp = self
                .http
                .post(GLM_URL)
                .bearer_auth(&self.api_key)
                .json(&body)
                .send()
                .await?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if status.is_success() {
                let v: Value = serde_json::from_str(&text)?;
                let ans = v["choices"][0]["message"]["content"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                return Ok(ans);
            }
            last_err = format!(
                "{} {}: {}",
                model,
                status.as_u16(),
                text.chars().take(160).collect::<String>()
            );
            if status.as_u16() != 429 {
                break;
            }
        }
        Err(anyhow!("视觉模型失败 {last_err}"))
    }

    pub async fn ask_file(&self, path: &Path, question: &str) -> Result<String> {
        let img = image::open(path)?;
        self.ask_image(&img, question).await
    }
}
