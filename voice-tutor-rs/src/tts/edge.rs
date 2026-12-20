use anyhow::{anyhow, Result};
use futures_util::{SinkExt, StreamExt};
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

use crate::tts::{decode_mp3_bytes, PcmChunk};

const TRUSTED_CLIENT_TOKEN: &str = "6A5AA1D4EAFF4E9FB37E23D68491D6F4";
const CHROMIUM_FULL_VER: &str = "130.0.2849.68";
const SEC_MS_GEC_VERSION: &str = "1-130.0.2849.68";

#[derive(Clone)]
pub struct EdgeTts {
    voice: String,
    rate_str: String,
}

impl EdgeTts {
    pub fn new(voice: &str, voice_speed: f32) -> Self {
        let pct = ((1.0 - voice_speed) * 100.0).round() as i32;
        let rate_str = format!("{pct:+}%");
        Self {
            voice: voice.to_string(),
            rate_str,
        }
    }

    pub async fn synthesize_stream(&self, text: &str, tx: mpsc::Sender<PcmChunk>) -> Result<()> {
        let conn_id = Uuid::new_v4().simple().to_string();
        let gec = generate_sec_ms_gec();
        let url = format!(
            "wss://speech.platform.bing.com/consumer/speech/synthesize/readaloud/edge/v1?TrustedClientToken={TRUSTED_CLIENT_TOKEN}&Sec-MS-GEC={gec}&Sec-MS-GEC-Version={SEC_MS_GEC_VERSION}&ConnectionId={conn_id}"
        );

        let mut req = url.into_client_request()?;
        let headers = req.headers_mut();
        headers.insert(
            "User-Agent",
            HeaderValue::from_str(&format!(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{CHROMIUM_FULL_VER} Safari/537.36 Edg/{CHROMIUM_FULL_VER}"
            ))?,
        );
        headers.insert(
            "Origin",
            HeaderValue::from_static("chrome-extension://jdiccldimpdaibmpdkjnbmckianbfold"),
        );

        let (mut ws, _) = tokio::time::timeout(
            Duration::from_secs(10),
            tokio_tungstenite::connect_async(req),
        )
        .await
        .map_err(|_| anyhow!("Edge TTS WebSocket 连接超时"))??;

        let ts = chrono::Utc::now().format("%a %b %d %Y %H:%M:%S GMT+0000 (Coordinated Universal Time)");
        let cfg_msg = format!(
            "X-Timestamp:{ts}\r\nContent-Type:application/json; charset=utf-8\r\nPath:speech.config\r\n\r\n{{\"context\":{{\"synthesis\":{{\"audio\":{{\"metadataoptions\":{{\"sentenceBoundaryEnabled\":\"false\",\"wordBoundaryEnabled\":\"false\"}},\"outputFormat\":\"audio-24khz-48kbitrate-mono-mp3\"}}}}}}}}"
        );
        ws.send(Message::Text(cfg_msg.into())).await?;

        let escaped = escape_xml(text);
        let req_id = Uuid::new_v4().simple().to_string();
        let ssml = format!(
            "X-RequestId:{req_id}\r\nContent-Type:application/ssml+xml\r\nX-Timestamp:{ts}Z\r\nPath:ssml\r\n\r\n<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='zh-CN'><voice name='{}'><prosody pitch='+0Hz' rate='{}' volume='+0%'>{}</prosody></voice></speak>",
            self.voice, self.rate_str, escaped
        );
        ws.send(Message::Text(ssml.into())).await?;

        let mut mp3_buf = Vec::<u8>::with_capacity(32768);
        while let Some(msg_res) = tokio::time::timeout(Duration::from_secs(20), ws.next())
            .await
            .map_err(|_| anyhow!("Edge TTS 音频流停滞超时"))?
        {
            match msg_res? {
                Message::Binary(bin) => {
                    if bin.len() >= 2 {
                        let hdr_len = u16::from_be_bytes([bin[0], bin[1]]) as usize;
                        if bin.len() > 2 + hdr_len {
                            let hdr = String::from_utf8_lossy(&bin[2..2 + hdr_len]);
                            if hdr.contains("Path:audio") {
                                mp3_buf.extend_from_slice(&bin[2 + hdr_len..]);
                            }
                        }
                    }
                }
                Message::Text(txt) => {
                    if txt.contains("Path:turn.end") {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = ws.close(None).await;

        if mp3_buf.is_empty() {
            return Err(anyhow!("Edge TTS 未返回音频数据"));
        }
        let pcm = decode_mp3_bytes(&mp3_buf)?;
        let _ = tx.send(pcm).await;
        Ok(())
    }
}

fn generate_sec_ms_gec() -> String {
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    // Windows file time epoch offset + round down to 5-minute boundary
    let mut ticks = unix_secs + 11_644_473_600.0;
    ticks -= ticks % 300.0;
    let ticks_100ns = (ticks * 1e7) as u64;
    let input = format!("{ticks_100ns}{TRUSTED_CLIENT_TOKEN}");
    let digest = Sha256::digest(input.as_bytes());
    hex::encode_upper(digest)
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
