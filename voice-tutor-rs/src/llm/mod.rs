pub mod vision;
pub mod workbuddy;

use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::sync::mpsc;
use tracing::warn;
use uuid::Uuid;

use crate::config::{AppConfig, LlmBackend, SYSTEM_PROMPT};
use crate::llm::workbuddy::WorkBuddyAuth;

const GLM_CHAT_URL: &str = "https://open.bigmodel.cn/api/paas/v4/chat/completions";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone)]
pub enum StreamDelta {
    Text(String),
}

#[derive(Debug, Clone)]
pub struct TurnOutput {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
}

/// Conversation context with smart compaction so long 1-hour tutoring sessions stay low-latency.
pub struct ConversationContext {
    messages: Vec<Value>,
}

impl ConversationContext {
    pub fn new() -> Self {
        Self {
            messages: vec![json!({
                "role": "system",
                "content": SYSTEM_PROMPT
            })],
        }
    }

    /// Ensure valid OpenAI/DeepSeek message role alternation before appending a new user message.
    /// When voice barge-in aborts a turn mid-tool-call or mid-speech after tool execution,
    /// dangling `assistant(tool_calls)` or `tool` messages would otherwise trigger HTTP 400.
    pub fn sanitize_before_user_turn(&mut self) {
        let Some(last) = self.messages.last().cloned() else {
            return;
        };
        let role = last["role"].as_str().unwrap_or("");
        if role == "assistant" {
            if let Some(tcs) = last["tool_calls"].as_array() {
                if !tcs.is_empty() {
                    for tc in tcs {
                        if let Some(id) = tc["id"].as_str() {
                            self.messages.push(json!({
                                "role": "tool",
                                "tool_call_id": id,
                                "content": "{\"interrupted\":true,\"reason\":\"用户已语音打断\"}"
                            }));
                        }
                    }
                    self.messages.push(json!({
                        "role": "assistant",
                        "content": "(上一轮回答已被语音打断)"
                    }));
                }
            }
        } else if role == "tool" {
            // Interrupted while speaking after tool results were pushed
            self.messages.push(json!({
                "role": "assistant",
                "content": "(上一轮回答已被语音打断)"
            }));
        }
    }

    pub fn push_user_text(&mut self, text: &str) {
        self.sanitize_before_user_turn();
        self.messages.push(json!({
            "role": "user",
            "content": text
        }));
    }

    pub fn push_raw_message(&mut self, msg: Value) {
        self.messages.push(msg);
    }

    pub fn push_assistant(&mut self, text: &str, tool_calls: &[ToolCall]) {
        if tool_calls.is_empty() {
            self.messages.push(json!({
                "role": "assistant",
                "content": text
            }));
        } else {
            let tc_json: Vec<Value> = tool_calls
                .iter()
                .map(|tc| {
                    json!({
                        "id": tc.id,
                        "type": "function",
                        "function": {
                            "name": tc.name,
                            "arguments": tc.arguments
                        }
                    })
                })
                .collect();
            let content = if text.is_empty() {
                Value::Null
            } else {
                Value::String(text.to_string())
            };
            self.messages.push(json!({
                "role": "assistant",
                "content": content,
                "tool_calls": tc_json
            }));
        }
    }

    pub fn push_tool_result(&mut self, tool_call_id: &str, result: &Value) {
        let content = serde_json::to_string(result).unwrap_or_else(|_| "{}".to_string());
        self.messages.push(json!({
            "role": "tool",
            "tool_call_id": tool_call_id,
            "content": content
        }));
    }

    /// Compact bulky old tool results (outside the last 10 messages) and cap history length
    /// while preserving system prompt & clean tool-call pairing.
    pub fn compact_if_needed(&mut self) {
        let len = self.messages.len();
        if len > 14 {
            let cutoff = len - 10;
            for msg in &mut self.messages[1..cutoff] {
                if msg["role"].as_str() == Some("tool") {
                    if let Some(s) = msg["content"].as_str() {
                        if s.len() > 900 {
                            let preview: String = s.chars().take(260).collect();
                            msg["content"] = Value::String(format!(
                                "{preview}…(早期工具输出已折叠,如需实时值请重调工具)"
                            ));
                        }
                    }
                }
            }
        }
        // Keep max ~48 messages, always cutting cleanly at a `user` boundary
        if self.messages.len() > 54 {
            let target_drop = self.messages.len() - 42;
            let mut cut_idx = None;
            for i in target_drop..self.messages.len().saturating_sub(6) {
                if self.messages[i]["role"].as_str() == Some("user") {
                    cut_idx = Some(i);
                    break;
                }
            }
            if let Some(idx) = cut_idx {
                self.messages.drain(1..idx);
            }
        }
    }

    pub fn messages(&self) -> &[Value] {
        &self.messages
    }
}

#[derive(Clone)]
pub struct LlmClient {
    http: reqwest::Client,
    backend: LlmBackend,
    glm_api_key: String,
    glm_model: String,
    mimo_api_key: String,
    mimo_base_url: String,
    mimo_model: String,
    workbuddy_model: String,
    workbuddy_auth: Option<WorkBuddyAuth>,
    read_timeout: Duration,
}

impl LlmClient {
    pub fn new(cfg: &AppConfig) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs_f64(cfg.llm_connect_timeout_secs))
            .pool_idle_timeout(Duration::from_secs(60))
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let workbuddy_auth = if cfg.llm_backend == LlmBackend::WorkBuddy {
            Some(WorkBuddyAuth::new(cfg))
        } else {
            None
        };

        Self {
            http,
            backend: cfg.llm_backend.clone(),
            glm_api_key: cfg.glm_api_key.clone(),
            glm_model: cfg.glm_model.clone(),
            mimo_api_key: cfg.mimo_api_key.clone(),
            mimo_base_url: cfg.mimo_base_url.trim_end_matches('/').to_string(),
            mimo_model: cfg.mimo_model.clone(),
            workbuddy_model: cfg.workbuddy_model.clone(),
            workbuddy_auth,
            read_timeout: Duration::from_secs_f64(cfg.llm_read_timeout_secs),
        }
    }

    /// Stream one completion turn, pushing incremental text deltas to `delta_tx` immediately.
    /// Never silently retries after data starts arriving; for WorkBuddy 401/403 before stream starts,
    /// refreshes credentials once via singleflight lock and retries cleanly.
    pub async fn stream_completion(
        &self,
        messages: &[Value],
        tools: &[Value],
        delta_tx: Option<&mpsc::Sender<StreamDelta>>,
    ) -> Result<TurnOutput> {
        match self.backend {
            LlmBackend::WorkBuddy => self.stream_workbuddy(messages, tools, delta_tx).await,
            LlmBackend::Glm => self.stream_glm(messages, tools, delta_tx).await,
            LlmBackend::MiMo => self.stream_mimo(messages, tools, delta_tx).await,
        }
    }

    async fn stream_mimo(
        &self,
        messages: &[Value],
        tools: &[Value],
        delta_tx: Option<&mpsc::Sender<StreamDelta>>,
    ) -> Result<TurnOutput> {
        if self.mimo_api_key.is_empty() {
            return Err(anyhow!(".env 里未配置 MIMO_API_KEY"));
        }
        let url = format!("{}/chat/completions", self.mimo_base_url);
        let mut body = json!({
            "model": self.mimo_model,
            "messages": messages,
            "stream": true,
            "thinking": { "type": "disabled" },
        });
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools.to_vec());
        }

        let resp = self
            .http
            .post(&url)
            .bearer_auth(&self.mimo_api_key)
            .header("api-key", &self.mimo_api_key)
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let err = resp.text().await.unwrap_or_default();
            return Err(anyhow!(
                "MiMo HTTP {}: {}",
                status.as_u16(),
                err.chars().take(300).collect::<String>()
            ));
        }
        parse_sse_stream(resp, self.read_timeout, delta_tx).await
    }

    async fn stream_glm(
        &self,
        messages: &[Value],
        tools: &[Value],
        delta_tx: Option<&mpsc::Sender<StreamDelta>>,
    ) -> Result<TurnOutput> {
        if self.glm_api_key.is_empty() {
            return Err(anyhow!(".env 里未配置 GLM_API_KEY"));
        }
        let mut body = json!({
            "model": self.glm_model,
            "messages": messages,
            "stream": true,
            "thinking": { "type": "disabled" },
        });
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools.to_vec());
        }

        let resp = self
            .http
            .post(GLM_CHAT_URL)
            .bearer_auth(&self.glm_api_key)
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let err = resp.text().await.unwrap_or_default();
            return Err(anyhow!(
                "GLM HTTP {}: {}",
                status.as_u16(),
                err.chars().take(300).collect::<String>()
            ));
        }
        parse_sse_stream(resp, self.read_timeout, delta_tx).await
    }

    async fn stream_workbuddy(
        &self,
        messages: &[Value],
        tools: &[Value],
        delta_tx: Option<&mpsc::Sender<StreamDelta>>,
    ) -> Result<TurnOutput> {
        let auth = self
            .workbuddy_auth
            .as_ref()
            .ok_or_else(|| anyhow!("WorkBuddyAuth 未初始化"))?;

        let mut cred = auth.get_cred().await?;

        for attempt in 0..2 {
            let url = format!("https://{}/v2/chat/completions", cred.domain);
            let headers = WorkBuddyAuth::build_headers(&cred)?;

            let mut body = json!({
                "model": self.workbuddy_model,
                "messages": messages,
                "stream": true,
            });
            if !tools.is_empty() {
                body["tools"] = Value::Array(tools.to_vec());
            }

            let resp = match self
                .http
                .post(&url)
                .headers(headers)
                .json(&body)
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) if attempt == 0 => {
                    warn!("WorkBuddy 请求连接抖动({e}), 250ms 后自动重试一次…");
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    continue;
                }
                Err(e) => return Err(e.into()),
            };

            let status = resp.status();
            if (status.as_u16() == 401 || status.as_u16() == 403) && attempt == 0 {
                cred = auth.refresh_if_matches(&cred.token).await?;
                continue;
            }
            if !status.is_success() {
                let err = resp.text().await.unwrap_or_default();
                return Err(anyhow!(
                    "WorkBuddy HTTP {}: {}",
                    status.as_u16(),
                    err.chars().take(300).collect::<String>()
                ));
            }
            return parse_sse_stream(resp, self.read_timeout, delta_tx).await;
        }
        Err(anyhow!("WorkBuddy 鉴权重试失败"))
    }
}

async fn parse_sse_stream(
    resp: reqwest::Response,
    inactivity_timeout: Duration,
    delta_tx: Option<&mpsc::Sender<StreamDelta>>,
) -> Result<TurnOutput> {
    let mut byte_stream = resp.bytes_stream();
    let mut line_buf = Vec::<u8>::with_capacity(4096);
    let mut full_text = String::new();

    // Index -> (id, name, arguments)
    let mut tc_map: BTreeMap<usize, (String, String, String)> = BTreeMap::new();

    'outer: loop {
        let next = tokio::time::timeout(inactivity_timeout, byte_stream.next())
            .await
            .map_err(|_| anyhow!("LLM 流式响应超时({}s 无数据)", inactivity_timeout.as_secs()))?;

        let Some(chunk_res) = next else {
            break 'outer;
        };
        let chunk = chunk_res?;
        line_buf.extend_from_slice(&chunk);

        while let Some(pos) = line_buf.iter().position(|&b| b == b'\n') {
            let raw_line: Vec<u8> = line_buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&raw_line).trim().to_string();
            if line.is_empty() || !line.starts_with("data:") {
                continue;
            }
            let payload = line["data:".len()..].trim();
            if payload == "[DONE]" {
                break 'outer;
            }
            let obj: Value = match serde_json::from_str(payload) {
                Ok(v) => v,
                Err(_) => continue,
            };

            if let Some(choices) = obj["choices"].as_array() {
                for ch in choices {
                    let delta = &ch["delta"];
                    if let Some(piece) = delta["content"].as_str() {
                        if !piece.is_empty() {
                            full_text.push_str(piece);
                            if let Some(tx) = delta_tx {
                                let _ = tx.send(StreamDelta::Text(piece.to_string())).await;
                            }
                        }
                    }
                    if let Some(tcs) = delta["tool_calls"].as_array() {
                        for tc in tcs {
                            let idx = tc["index"].as_u64().unwrap_or(0) as usize;
                            let entry = tc_map
                                .entry(idx)
                                .or_insert_with(|| (String::new(), String::new(), String::new()));
                            if let Some(id) = tc["id"].as_str() {
                                if !id.is_empty() {
                                    entry.0 = id.to_string();
                                }
                            }
                            if let Some(name) = tc["function"]["name"].as_str() {
                                if !name.is_empty() {
                                    entry.1.push_str(name);
                                }
                            }
                            if let Some(args) = tc["function"]["arguments"].as_str() {
                                entry.2.push_str(args);
                            }
                        }
                    }
                }
            }
        }
    }

    let tool_calls: Vec<ToolCall> = tc_map
        .into_iter()
        .filter(|(_, (_, name, _))| !name.is_empty())
        .map(|(i, (id, name, arguments))| ToolCall {
            id: if id.is_empty() {
                format!("call_{i}_{}", Uuid::new_v4().simple())
            } else {
                id
            },
            name,
            arguments: if arguments.trim().is_empty() {
                "{}".to_string()
            } else {
                arguments
            },
        })
        .collect();

    if full_text.is_empty() && tool_calls.is_empty() {
        warn!("LLM 返回空响应(无正文也无工具调用)");
    }

    Ok(TurnOutput {
        text: full_text,
        tool_calls,
    })
}

/// Build an OpenAI function tool schema cleanly.
pub fn tool_schema(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": {
                "type": "object",
                "properties": properties,
                "required": required,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_context_compaction_shrinks_old_bulky_tool_outputs() {
        let mut ctx = ConversationContext::new();
        for i in 0..8 {
            ctx.push_user_text(&format!("第{i}轮提问"));
            ctx.push_tool_result(&format!("c_{i}"), &json!({ "big": "光学".repeat(600) }));
            ctx.push_assistant(&format!("第{i}轮回答"), &[]);
        }
        ctx.compact_if_needed();
        // Early bulky tool output should be compacted, while recent one remains full
        let early = ctx.messages()[2]["content"].as_str().unwrap();
        assert!(early.contains("早期工具输出已折叠"));
        let recent = ctx.messages()[ctx.messages().len() - 2]["content"].as_str().unwrap();
        assert!(!recent.contains("早期工具输出已折叠"));
    }

    #[test]
    fn test_sanitize_repairs_interrupted_tool_history() {
        // Case 1: Interrupted mid-tool-execution (dangling assistant tool_calls)
        let mut ctx = ConversationContext::new();
        ctx.push_user_text("学第1课");
        ctx.push_assistant(
            "",
            &[ToolCall {
                id: "call_abc".to_string(),
                name: "read_lesson".to_string(),
                arguments: r#"{"lesson":1}"#.to_string(),
            }],
        );
        ctx.push_user_text("文件菜单在哪？");
        let roles: Vec<&str> = ctx
            .messages()
            .iter()
            .filter_map(|m| m["role"].as_str())
            .collect();
        assert_eq!(roles, vec!["system", "user", "assistant", "tool", "assistant", "user"]);

        // Case 2: Interrupted while speaking right after tool result
        let mut ctx2 = ConversationContext::new();
        ctx2.push_user_text("学第1课");
        ctx2.push_assistant(
            "",
            &[ToolCall {
                id: "call_xyz".to_string(),
                name: "read_lesson".to_string(),
                arguments: r#"{"lesson":1}"#.to_string(),
            }],
        );
        ctx2.push_tool_result("call_xyz", &json!({"ok": true}));
        ctx2.push_user_text("文件菜单在哪？");
        let roles2: Vec<&str> = ctx2
            .messages()
            .iter()
            .filter_map(|m| m["role"].as_str())
            .collect();
        assert_eq!(roles2, vec!["system", "user", "assistant", "tool", "assistant", "user"]);
    }
}
