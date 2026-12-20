use anyhow::{anyhow, Context, Result};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, ORIGIN, REFERER, USER_AGENT};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;
use tracing::{info, warn};
use uuid::Uuid;

use crate::config::AppConfig;

const NODE_HELPER: &str = r#"
import fs from 'node:fs';
import path from 'node:path';
const base = process.env.WORKBUDDY_CONNECT_LIB
  || path.join(process.env.USERPROFILE || '', '.dsh', 'profiles', 'desktop', 'node_modules', 'dsh-workbuddy-connect', 'lib');
const mod = await import('file:///' + path.join(base, 'index.js').replace(/\\/g, '/'));
const { WorkBuddyCredentialStore, CN_VARIANT, AI_VARIANT, resolveChatIdentity, chatUserAgent } = mod;
const region = process.argv[4] || 'cn';
const variant = region === 'global' ? AI_VARIANT : CN_VARIANT;
const store = new WorkBuddyCredentialStore({ variant });
const cred = await store.current();
let identity;
try {
  identity = await resolveChatIdentity(variant, region);
} catch {
  identity = { clientVersion: '5.5.6' };
}
const ua = chatUserAgent(identity, region);
fs.writeFileSync(process.argv[2], JSON.stringify({
  accessToken: cred.accessToken,
  domain: cred.domain,
  uid: cred.uid,
  expiresAtMs: cred.expiresAtMs,
  region,
}, null, 1), 'utf8');
fs.writeFileSync(process.argv[3], ua, 'utf8');
console.log('ok');
"#;

fn resolve_node_bin() -> PathBuf {
    if let Ok(p) = std::env::var("WORKBUDDY_NODE_BIN") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let candidate = PathBuf::from(profile)
            .join(r".dsh\dsh-runtimes\dsh-primary-runtime\dependencies\node\bin\node.exe");
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from("node")
}

fn resolve_electron_bin(region: &str) -> PathBuf {
    let env_key = if region == "global" {
        "WORKBUDDY_AI_ELECTRON_BIN"
    } else {
        "WORKBUDDY_ELECTRON_BIN"
    };
    if let Ok(p) = std::env::var(env_key) {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    let local_app = std::env::var("LOCALAPPDATA").unwrap_or_default();
    if region == "global" {
        PathBuf::from(local_app).join(r"Programs\WorkBuddyAI-Intl\WorkBuddyAI.exe")
    } else {
        PathBuf::from(local_app).join(r"Programs\WorkBuddyCN\WorkBuddy.exe")
    }
}

#[derive(Debug, Clone, Deserialize)]
struct CredJson {
    #[serde(rename = "accessToken")]
    access_token: String,
    #[serde(default)]
    domain: String,
    #[serde(default)]
    uid: String,
}

#[derive(Debug, Clone)]
pub struct WorkBuddyCred {
    pub token: String,
    pub domain: String,
    pub uid: String,
    pub ua: String,
}

#[derive(Clone)]
pub struct WorkBuddyAuth {
    region: String,
    shared_dir: PathBuf,
    cred_path: PathBuf,
    ua_path: PathBuf,
    inner: Arc<Mutex<Option<WorkBuddyCred>>>,
}

impl WorkBuddyAuth {
    pub fn new(cfg: &AppConfig) -> Self {
        let (cred_path, ua_path) = cfg.workbuddy_cred_paths();
        Self {
            region: cfg.workbuddy_region.clone(),
            shared_dir: cfg.shared_dir.clone(),
            cred_path,
            ua_path,
            inner: Arc::new(Mutex::new(None)),
        }
    }

    pub async fn get_cred(&self) -> Result<WorkBuddyCred> {
        let mut guard = self.inner.lock().await;
        if let Some(c) = guard.as_ref() {
            return Ok(c.clone());
        }
        let loaded = match self.read_disk() {
            Ok(c) => c,
            Err(_) => {
                self.refresh_disk().await?;
                self.read_disk()?
            }
        };
        info!(
            "WorkBuddy 凭据就绪: region={} domain={}",
            self.region, loaded.domain
        );
        *guard = Some(loaded.clone());
        Ok(loaded)
    }

    /// Singleflight credential refresh on 401/403.
    pub async fn refresh_if_matches(&self, expired_token: &str) -> Result<WorkBuddyCred> {
        let mut guard = self.inner.lock().await;
        if let Some(cur) = guard.as_ref() {
            if cur.token != expired_token {
                return Ok(cur.clone());
            }
        }
        warn!("WorkBuddy token 失效,正在刷新桌面 App 凭据…");
        self.refresh_disk().await?;
        let fresh = self.read_disk()?;
        *guard = Some(fresh.clone());
        Ok(fresh)
    }

    fn read_disk(&self) -> Result<WorkBuddyCred> {
        let raw = std::fs::read_to_string(&self.cred_path)
            .with_context(|| format!("读取 WorkBuddy 凭据失败: {}", self.cred_path.display()))?;
        let parsed: CredJson = serde_json::from_str(&raw)?;
        let ua = std::fs::read_to_string(&self.ua_path)
            .unwrap_or_else(|_| "WorkBuddy/5.5.6".to_string())
            .trim()
            .to_string();
        let domain = if parsed.domain.is_empty() {
            if self.region == "global" {
                "www.workbuddy.ai".to_string()
            } else {
                "www.workbuddy.cn".to_string()
            }
        } else {
            parsed.domain
        };
        Ok(WorkBuddyCred {
            token: parsed.access_token,
            domain,
            uid: parsed.uid,
            ua,
        })
    }

    async fn refresh_disk(&self) -> Result<()> {
        let script_path = self
            .shared_dir
            .join(format!(".wb_decrypt_{}.mjs", self.region));
        std::fs::write(&script_path, NODE_HELPER)?;

        let env_key = if self.region == "global" {
            "WORKBUDDY_AI_ELECTRON_BIN"
        } else {
            "WORKBUDDY_ELECTRON_BIN"
        };
        let node_bin = resolve_node_bin();
        let electron_bin = resolve_electron_bin(&self.region);

        let mut cmd = tokio::process::Command::new(&node_bin);
        cmd.arg(&script_path)
            .arg(&self.cred_path)
            .arg(&self.ua_path)
            .arg(&self.region)
            .env(env_key, &electron_bin);

        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let output = tokio::time::timeout(std::time::Duration::from_secs(120), cmd.output())
            .await
            .map_err(|_| anyhow!("刷新 WorkBuddy 凭据超时"))??;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(anyhow!(
                "解密 WorkBuddy({}) 凭据失败,确认对应桌面 App 已登录: {}",
                self.region,
                err.chars().take(300).collect::<String>()
            ));
        }
        Ok(())
    }

    pub fn build_headers(cred: &WorkBuddyCred) -> Result<HeaderMap> {
        let base = format!("https://{}", cred.domain);
        let mut h = HeaderMap::new();
        h.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", cred.token))?,
        );
        h.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/plain, */*"),
        );
        h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        h.insert(USER_AGENT, HeaderValue::from_str(&cred.ua)?);
        h.insert(
            HeaderName::from_static("x-requested-with"),
            HeaderValue::from_static("XMLHttpRequest"),
        );
        h.insert(ORIGIN, HeaderValue::from_str(&base)?);
        h.insert(REFERER, HeaderValue::from_str(&format!("{base}/"))?);
        h.insert(
            HeaderName::from_static("x-ide-type"),
            HeaderValue::from_static("WorkBuddy"),
        );
        h.insert(
            HeaderName::from_static("x-ide-name"),
            HeaderValue::from_static("WorkBuddy"),
        );
        h.insert(
            HeaderName::from_static("x-ide-version"),
            HeaderValue::from_static("5.5.6"),
        );
        h.insert(
            HeaderName::from_static("x-product"),
            HeaderValue::from_static("SaaS"),
        );
        h.insert(
            HeaderName::from_static("x-no-enterprise-id"),
            HeaderValue::from_static("1"),
        );
        h.insert(
            HeaderName::from_static("x-domain"),
            HeaderValue::from_str(&cred.domain)?,
        );
        if !cred.uid.is_empty() {
            h.insert(
                HeaderName::from_static("x-user-id"),
                HeaderValue::from_str(&cred.uid)?,
            );
        } else {
            h.insert(
                HeaderName::from_static("x-no-user-id"),
                HeaderValue::from_static("1"),
            );
        }
        // Per-request fresh conversation trio required by WorkBuddy international gateway
        h.insert(
            HeaderName::from_static("x-conversation-id"),
            HeaderValue::from_str(&Uuid::new_v4().to_string())?,
        );
        h.insert(
            HeaderName::from_static("x-conversation-request-id"),
            HeaderValue::from_str(&Uuid::new_v4().to_string())?,
        );
        h.insert(
            HeaderName::from_static("x-conversation-message-id"),
            HeaderValue::from_str(&Uuid::new_v4().to_string())?,
        );
        Ok(h)
    }
}
