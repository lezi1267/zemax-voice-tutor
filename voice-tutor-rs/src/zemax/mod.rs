pub mod ghost;
pub mod ocr;
pub mod parsers;
pub mod screen;
pub mod uia;
pub mod win32_fix;

use anyhow::{anyhow, Result};
use chrono::Local;
use parking_lot::Mutex as SyncMutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tracing::info;
use uuid::Uuid;

use crate::config::AppConfig;
use crate::llm::tool_schema;
use crate::llm::vision::VisionClient;

const READ_TOOLS: &[&str] = &[
    "read_lde",
    "read_analysis",
    "read_mtf",
    "read_color",
    "read_aberration",
    "read_merit",
    "run_analysis",
    "read_screen",
    "look_screen",
];

struct BridgeProc {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

#[allow(dead_code)]
#[derive(Clone)]
pub struct ZemaxManager {
    bridge_exe: PathBuf,
    backups_dir: PathBuf,
    backup_keep: usize,
    pub enabled: bool,
    vision: VisionClient,
    bridge: Arc<Mutex<Option<BridgeProc>>>,
    connected: Arc<AtomicBool>,
    analyses_cache: Arc<SyncMutex<Option<Vec<String>>>>,
    read_cache: Arc<SyncMutex<HashMap<String, (Instant, Value)>>>,
    last_point: Arc<SyncMutex<(String, Instant)>>,
}

impl ZemaxManager {
    pub fn new(cfg: &AppConfig, vision: VisionClient) -> Self {
        Self {
            bridge_exe: cfg.bridge_exe.clone(),
            backups_dir: cfg.backups_dir.clone(),
            backup_keep: cfg.backup_keep,
            enabled: cfg.zemax_enabled,
            vision,
            bridge: Arc::new(Mutex::new(None)),
            connected: Arc::new(AtomicBool::new(false)),
            analyses_cache: Arc::new(SyncMutex::new(None)),
            read_cache: Arc::new(SyncMutex::new(HashMap::new())),
            last_point: Arc::new(SyncMutex::new((
                String::new(),
                Instant::now() - Duration::from_secs(600),
            ))),
        }
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    fn spawn_bridge(&self) -> Result<BridgeProc> {
        if !self.bridge_exe.is_file() {
            return Err(anyhow!(
                "找不到 Zemax 桥接程序: {} (请先运行 cargo build 编译)",
                self.bridge_exe.display()
            ));
        }
        let mut cmd = Command::new(&self.bridge_exe);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("stdin pipe missing"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("stdout pipe missing"))?;
        Ok(BridgeProc {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    async fn rpc_raw(&self, cmd: &str, params: Value, timeout: Duration) -> Result<Value> {
        let mut guard = self.bridge.lock().await;
        if guard.is_none() {
            *guard = Some(self.spawn_bridge()?);
        }
        // Cancellation safety: if voice barge-in aborts this future mid-I/O,
        // the bridge pipe would hold an unread stale response. Taking `proc` out of
        // `guard` guarantees a cancelled call drops/kills the desynced sidecar cleanly
        // and only returns it to `guard` upon a complete matched response!
        let mut proc = guard.take().unwrap();

        let id = Uuid::new_v4().simple().to_string();
        let req = json!({
            "id": id,
            "cmd": cmd,
            "params": params,
        });
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');

        let io_fut = async {
            proc.stdin.write_all(line.as_bytes()).await?;
            proc.stdin.flush().await?;
            let mut resp_line = String::new();
            let n = proc.stdout.read_line(&mut resp_line).await?;
            if n == 0 {
                return Err(anyhow!("zemax-bridge 进程意外退出"));
            }
            let v: Value = serde_json::from_str(resp_line.trim())?;
            Ok::<Value, anyhow::Error>(v)
        };

        match tokio::time::timeout(timeout, io_fut).await {
            Ok(Ok(v)) => {
                *guard = Some(proc);
                if v["ok"].as_bool() == Some(true) {
                    Ok(v["data"].clone())
                } else {
                    let err = v["error"].as_str().unwrap_or("Zemax Bridge 未知错误");
                    Err(anyhow!("{err}"))
                }
            }
            Ok(Err(e)) => {
                let _ = proc.child.kill().await;
                self.connected.store(false, Ordering::Relaxed);
                Err(e)
            }
            Err(_) => {
                let _ = proc.child.kill().await;
                self.connected.store(false, Ordering::Relaxed);
                Err(anyhow!(
                    "读取超时({}s):已重启隔离桥接进程。请检查 Zemax 交互扩展小窗;若持续无响应,请重开交互扩展。",
                    timeout.as_secs()
                ))
            }
        }
    }

    /// Ensure connected to OpticStudio Interactive Extension, auto-rearming & unlocking windows!
    async fn ensure_connected(&self, timeout: Duration) -> Result<()> {
        if !win32_fix::is_opticstudio_running() {
            self.connected.store(false, Ordering::Relaxed);
            return Err(anyhow!(
                "Zemax 没在运行:请先打开 OpticStudio,等主界面出来后再试。"
            ));
        }

        let fresh = !self.connected.load(Ordering::Relaxed);
        if fresh {
            match self.rpc_raw("connect", json!({}), timeout).await {
                Ok(_) => {
                    self.connected.store(true, Ordering::Relaxed);
                }
                Err(first_err) => {
                    // Auto-rearm: click 编程 → 交互扩展 via native Rust UIA, wait 2.5s, retry once
                    let rearmed = tokio::task::spawn_blocking(uia::rearm_extension)
                        .await
                        .unwrap_or(false);
                    if !rearmed {
                        return Err(first_err);
                    }
                    tokio::time::sleep(Duration::from_millis(2500)).await;
                    self.rpc_raw("connect", json!({}), timeout).await?;
                    self.connected.store(true, Ordering::Relaxed);
                }
            }
        }
        tokio::task::spawn_blocking(move || {
            win32_fix::fix_extension_windows(fresh);
        })
        .await
        .ok();
        Ok(())
    }

    pub async fn warm_connect(&self) -> Result<()> {
        self.ensure_connected(Duration::from_secs(25)).await?;
        info!("Zemax 已连接(独立隔离桥接,主窗口已解锁)");
        Ok(())
    }

    pub async fn shutdown(&self) {
        let mut guard = self.bridge.lock().await;
        if let Some(mut proc) = guard.take() {
            let _ = proc.stdin.write_all(b"{\"id\":\"bye\",\"cmd\":\"shutdown\"}\n").await;
            let _ = proc.stdin.flush().await;
            let _ = tokio::time::timeout(Duration::from_secs(3), proc.child.wait()).await;
            let _ = proc.child.kill().await;
        }
        self.connected.store(false, Ordering::Relaxed);
    }

    fn drop_read_cache(&self) {
        let mut c = self.read_cache.lock();
        c.retain(|k, _| {
            let prefix = k.split('|').next().unwrap_or("");
            !READ_TOOLS.contains(&prefix)
        });
    }

    fn snapshots_file(&self) -> PathBuf {
        self.backups_dir.join("undo_snapshots.json")
    }

    fn load_snapshots(&self) -> Vec<Value> {
        let p = self.snapshots_file();
        let Ok(raw) = std::fs::read_to_string(&p) else {
            return Vec::new();
        };
        serde_json::from_str::<Vec<Value>>(&raw).unwrap_or_default()
    }

    fn save_snapshots(&self, items: &[Value]) {
        let _ = std::fs::create_dir_all(&self.backups_dir);
        let p = self.snapshots_file();
        let tmp = p.with_extension("tmp");
        if let Ok(text) = serde_json::to_string(items) {
            if std::fs::write(&tmp, text).is_ok() {
                if std::fs::rename(&tmp, &p).is_err() {
                    let _ = std::fs::copy(&tmp, &p);
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }

    /// Record a lossless ZOS-API snapshot into a single JSON file (`undo_snapshots.json`)
    /// instead of calling `SaveAs(*.zmx)` — zero `.zmx` clutter and zero OpticStudio MRU pollution!
    fn push_snapshot(&self, tag: &str, snapshot: Value) -> String {
        let now = Local::now();
        let id = format!(
            "snap_{}_{:03}_{tag}",
            now.format("%Y%m%d_%H%M%S"),
            now.timestamp_subsec_millis()
        );
        let mut items = self.load_snapshots();
        items.push(json!({
            "id": id,
            "time": now.format("%Y-%m-%d %H:%M:%S").to_string(),
            "tag": tag,
            "snapshot": snapshot,
        }));
        if items.len() > self.backup_keep {
            let drain = items.len() - self.backup_keep;
            items.drain(0..drain);
        }
        self.save_snapshots(&items);
        id
    }

    async fn run_analysis_text(
        &self,
        analysis_name: &str,
        keep_open: bool,
        timeout: Duration,
    ) -> Result<String> {
        let data = self
            .rpc_raw(
                "run_analysis_raw",
                json!({ "analysis": analysis_name, "keep_open": keep_open }),
                timeout,
            )
            .await?;
        Ok(data["text"].as_str().unwrap_or("").to_string())
    }

    async fn list_analyses(&self) -> Result<Vec<String>> {
        if let Some(cached) = self.analyses_cache.lock().clone() {
            return Ok(cached);
        }
        let data = self
            .rpc_raw("list_analyses", json!({}), Duration::from_secs(10))
            .await?;
        let names: Vec<String> = data
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        *self.analyses_cache.lock() = Some(names.clone());
        Ok(names)
    }

    // ─────────────────────────── 15 Zemax Tools ───────────────────────────

    pub async fn dispatch_tool(&self, name: &str, args: &Value) -> Value {
        match name {
            "read_lde" => self.tool_read_lde().await,
            "read_analysis" => self.tool_read_analysis().await,
            "read_mtf" => self.tool_read_mtf().await,
            "read_color" => self.tool_read_color().await,
            "read_aberration" => self.tool_read_aberration().await,
            "read_merit" => self.tool_read_merit().await,
            "run_analysis" => self.tool_run_analysis(args).await,
            "open_analysis" => self.tool_open_analysis(args).await,
            "close_analysis" => self.tool_close_analysis(args).await,
            "edit_zemax" => self.tool_edit_zemax(args).await,
            "restore_lens" => self.tool_restore_lens(args).await,
            "run_optimize" => self.tool_run_optimize(args).await,
            "scan_param" => self.tool_scan_param(args).await,
            "quick_focus" => self.tool_quick_focus().await,
            "point_at" => self.tool_point_at(args).await,
            "read_screen" => self.tool_read_screen().await,
            "look_screen" => self.tool_look_screen(args).await,
            _ => json!({ "error": format!("未知 Zemax 工具: {name}") }),
        }
    }

    async fn tool_read_lde(&self) -> Value {
        if let Err(e) = self.ensure_connected(Duration::from_secs(20)).await {
            return json!({ "error": e.to_string() });
        }
        match self.rpc_raw("read_lde", json!({}), Duration::from_secs(20)).await {
            Ok(v) => v,
            Err(e) => {
                self.connected.store(false, Ordering::Relaxed);
                json!({ "error": e.to_string() })
            }
        }
    }

    async fn tool_read_analysis(&self) -> Value {
        if let Err(e) = self.ensure_connected(Duration::from_secs(25)).await {
            return json!({ "error": e.to_string() });
        }
        let mut out = Map::new();
        for (label, aid, parse_fn) in [
            ("点列图", "StandardSpot", parsers::parse_spot as fn(&str) -> Map<String, Value>),
            ("光扇图", "RayFan", parsers::parse_rayfan),
            ("基点", "CardinalPoints", parsers::parse_cardinal),
        ] {
            match self.run_analysis_text(aid, false, Duration::from_secs(25)).await {
                Ok(txt) => {
                    for (k, v) in parse_fn(&txt) {
                        out.insert(k, v);
                    }
                }
                Err(e) => {
                    out.insert(
                        format!("{label}读取失败"),
                        json!(e.to_string().chars().take(120).collect::<String>()),
                    );
                }
            }
        }
        if let Ok(lde) = self.rpc_raw("read_lde", json!({}), Duration::from_secs(20)).await {
            out.insert("当前结构".to_string(), lde);
        }
        if out.contains_key("EFL_error")
            && out.get("RMS光斑半径_um").and_then(|v| v.as_f64()) == Some(0.0)
        {
            out.insert(
                "提醒".to_string(),
                json!("焦距算不出来 + RMS=0:这不是像质好,是系统里没有有效镜头,先看镜头数据"),
            );
        }
        Value::Object(out)
    }

    async fn tool_read_mtf(&self) -> Value {
        if let Err(e) = self.ensure_connected(Duration::from_secs(25)).await {
            return json!({ "error": e.to_string() });
        }
        match self.run_analysis_text("FftMtf", false, Duration::from_secs(30)).await {
            Ok(txt) => Value::Object(parsers::parse_mtf(&txt)),
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    async fn tool_read_color(&self) -> Value {
        if let Err(e) = self.ensure_connected(Duration::from_secs(25)).await {
            return json!({ "error": e.to_string() });
        }
        let mut out = Map::new();
        match self
            .run_analysis_text("LongitudinalAberration", false, Duration::from_secs(25))
            .await
        {
            Ok(txt) => {
                for (k, v) in parsers::parse_longitudinal(&txt) {
                    out.insert(k, v);
                }
            }
            Err(e) => {
                out.insert("轴向像差读取失败".to_string(), json!(e.to_string()));
            }
        }
        match self
            .run_analysis_text("LateralColor", false, Duration::from_secs(25))
            .await
        {
            Ok(txt) => {
                for (k, v) in parsers::parse_lateral_color(&txt) {
                    out.insert(k, v);
                }
            }
            Err(e) => {
                out.insert("垂轴色差读取失败".to_string(), json!(e.to_string()));
            }
        }
        // Check wavelength count & off-axis field from LDE snapshot
        if let Ok(lde) = self.rpc_raw("read_lde", json!({}), Duration::from_secs(15)).await {
            if let Some(wls) = lde["波长"].as_array() {
                if !wls.is_empty() && wls.len() < 2 {
                    out.insert(
                        "波长不够".to_string(),
                        json!(format!(
                            "系统里只有 {} 个波长,色差根本测不出来(现在测到的 0 不算数):至少加两个,比如 0.4861 和 0.6563",
                            wls.len()
                        )),
                    );
                }
            }
            if let Some(flds) = lde["视场"].as_array() {
                let on_axis_only = !flds.is_empty()
                    && flds.iter().all(|f| {
                        f["X"].as_f64().unwrap_or(0.0).abs() < 1e-9
                            && f["Y"].as_f64().unwrap_or(0.0).abs() < 1e-9
                    });
                if on_axis_only {
                    out.insert(
                        "视场不够".to_string(),
                        json!("视场全是 0°,倍率色差必然是 0(不是消掉了):设一个离轴视场,比如 7°"),
                    );
                }
            }
        }
        Value::Object(out)
    }

    async fn tool_read_aberration(&self) -> Value {
        if let Err(e) = self.ensure_connected(Duration::from_secs(25)).await {
            return json!({ "error": e.to_string() });
        }
        let mut out = Map::new();
        match self
            .run_analysis_text("SeidelCoefficients", false, Duration::from_secs(25))
            .await
        {
            Ok(txt) => {
                for (k, v) in parsers::parse_seidel(&txt) {
                    out.insert(k, v);
                }
            }
            Err(e) => {
                out.insert("赛德尔读取失败".to_string(), json!(e.to_string()));
            }
        }
        match self
            .run_analysis_text("FieldCurvatureAndDistortion", false, Duration::from_secs(25))
            .await
        {
            Ok(txt) => {
                for (k, v) in parsers::parse_field_curvature(&txt) {
                    out.insert(k, v);
                }
            }
            Err(e) => {
                out.insert("场曲畸变读取失败".to_string(), json!(e.to_string()));
            }
        }
        Value::Object(out)
    }

    async fn tool_read_merit(&self) -> Value {
        if let Err(e) = self.ensure_connected(Duration::from_secs(25)).await {
            return json!({ "error": e.to_string() });
        }
        match self.rpc_raw("read_merit", json!({}), Duration::from_secs(25)).await {
            Ok(v) => v,
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    async fn tool_run_analysis(&self, args: &Value) -> Value {
        let name = args["name"].as_str().unwrap_or("").trim();
        let keep_open = args["保持打开"]
            .as_bool()
            .or_else(|| args["keep_open"].as_bool())
            .unwrap_or(false);
        if let Err(e) = self.ensure_connected(Duration::from_secs(25)).await {
            return json!({ "error": e.to_string() });
        }
        let names = match self.list_analyses().await {
            Ok(n) => n,
            Err(e) => return json!({ "error": e.to_string() }),
        };
        let (target, cands) = parsers::resolve_analysis_name(name, &names);
        let Some(target) = target else {
            return json!({
                "error": format!("没认出分析名「{name}」"),
                "可选分析": cands.into_iter().take(60).collect::<Vec<_>>()
            });
        };
        match self
            .run_analysis_text(&target, keep_open, Duration::from_secs(60))
            .await
        {
            Ok(text) => {
                let lines: Vec<&str> = text
                    .lines()
                    .map(|l| l.trim_end())
                    .filter(|l| !l.trim().is_empty())
                    .collect();
                if lines.is_empty() {
                    return json!({
                        "分析": target,
                        "窗口保持打开": keep_open,
                        "说明": "这个分析没有文本输出(只有图):改用 look_screen 看图"
                    });
                }
                let shown = lines.iter().take(140).copied().collect::<Vec<_>>().join("\n");
                let extra = if lines.len() <= 140 {
                    String::new()
                } else {
                    format!("(共 {} 行,只给了前 140 行)", lines.len())
                };
                json!({
                    "分析": target,
                    "窗口保持打开": keep_open,
                    "行数": lines.len(),
                    "数据": shown,
                    "说明": format!("原始分析输出文本,自己从里面挑数字,单位看表头{extra}")
                })
            }
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    async fn tool_open_analysis(&self, args: &Value) -> Value {
        let name = args["name"].as_str().unwrap_or("").trim();
        // Always reuse existing same-type analysis window unless explicitly asked via 强制新开=true
        let force_new = args["强制新开"].as_bool().unwrap_or(false);
        if let Err(e) = self.ensure_connected(Duration::from_secs(25)).await {
            return json!({ "error": e.to_string() });
        }
        let names = match self.list_analyses().await {
            Ok(n) => n,
            Err(e) => return json!({ "error": e.to_string() }),
        };
        let (target, cands) = parsers::resolve_analysis_name(name, &names);
        let Some(target) = target else {
            return json!({
                "error": format!("没认出要打开的窗口名「{name}」"),
                "可选分析": cands.into_iter().take(40).collect::<Vec<_>>()
            });
        };
        match self
            .rpc_raw(
                "open_analysis",
                json!({ "analysis": target, "force_new": force_new }),
                Duration::from_secs(60),
            )
            .await
        {
            Ok(v) => {
                let text = v["text"].as_str().unwrap_or("");
                let mut out = Map::new();
                out.insert("ok".to_string(), json!(true));
                out.insert("已打开分析".to_string(), json!(v["analysis"]));
                out.insert("窗口标题".to_string(), json!(v["title"]));
                out.insert("复用已有窗口".to_string(), json!(v["reused"]));
                out.insert("当前已开分析窗总数".to_string(), json!(v["open_count"]));
                out.insert("窗口保持打开".to_string(), json!(true));
                match target.as_str() {
                    "StandardSpot" => {
                        for (k, val) in parsers::parse_spot(text) {
                            out.insert(k, val);
                        }
                    }
                    "FftMtf" | "HuygensMtf" | "GeometricMtf" => {
                        for (k, val) in parsers::parse_mtf(text) {
                            out.insert(k, val);
                        }
                    }
                    "RayFan" => {
                        for (k, val) in parsers::parse_rayfan(text) {
                            out.insert(k, val);
                        }
                    }
                    "LongitudinalAberration" => {
                        for (k, val) in parsers::parse_longitudinal(text) {
                            out.insert(k, val);
                        }
                    }
                    "LateralColor" => {
                        for (k, val) in parsers::parse_lateral_color(text) {
                            out.insert(k, val);
                        }
                    }
                    "FieldCurvatureAndDistortion" => {
                        for (k, val) in parsers::parse_field_curvature(text) {
                            out.insert(k, val);
                        }
                    }
                    "SeidelCoefficients" => {
                        for (k, val) in parsers::parse_seidel(text) {
                            out.insert(k, val);
                        }
                    }
                    _ => {
                        let lines: Vec<&str> = text
                            .lines()
                            .map(|l| l.trim_end())
                            .filter(|l| !l.trim().is_empty())
                            .take(40)
                            .collect();
                        if !lines.is_empty() {
                            out.insert("摘要数据".to_string(), json!(lines.join("\n")));
                        }
                    }
                }
                let reused = v["reused"].as_bool().unwrap_or(false);
                out.insert(
                    "说明".to_string(),
                    json!(if reused {
                        "已直接复用并刷新屏幕上现有的同类分析窗口(未重复新开)"
                    } else {
                        "窗口已在 OpticStudio 中打开并保持常驻,不会被自动关闭"
                    }),
                );
                Value::Object(out)
            }
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    async fn tool_close_analysis(&self, args: &Value) -> Value {
        let raw_name = args["name"].as_str().unwrap_or("").trim();
        if let Err(e) = self.ensure_connected(Duration::from_secs(25)).await {
            return json!({ "error": e.to_string() });
        }
        let low = raw_name.to_lowercase();
        let is_all = raw_name.is_empty()
            || matches!(
                low.as_str(),
                "all" | "*" | "全部" | "所有" | "全部窗口" | "所有窗口" | "所有分析" | "所有分析窗口" | "全部关闭" | "全关"
            );

        let params = if is_all {
            json!({ "analysis": "", "close_all": true })
        } else {
            let names = match self.list_analyses().await {
                Ok(n) => n,
                Err(e) => return json!({ "error": e.to_string() }),
            };
            let (target, cands) = parsers::resolve_analysis_name(raw_name, &names);
            let Some(target) = target else {
                return json!({
                    "error": format!("没认出要关闭的分析窗口名「{raw_name}」,想全关请填 全部"),
                    "可选分析": cands.into_iter().take(30).collect::<Vec<_>>()
                });
            };
            json!({ "analysis": target, "close_all": false })
        };

        match self
            .rpc_raw("close_analysis", params, Duration::from_secs(25))
            .await
        {
            Ok(v) => {
                let closed_count = v["closed_count"].as_u64().unwrap_or(0);
                json!({
                    "ok": true,
                    "已关闭数量": closed_count,
                    "已关闭窗口": v["closed"],
                    "剩余打开数量": v["remaining_count"],
                    "剩余窗口": v["remaining_windows"],
                    "说明": if closed_count > 0 {
                        format!("已关闭 {closed_count} 个 OpticStudio 分析窗口")
                    } else {
                        "当前没有匹配的可关闭分析窗口".to_string()
                    }
                })
            }
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    async fn tool_edit_zemax(&self, args: &Value) -> Value {
        if let Err(e) = self.ensure_connected(Duration::from_secs(25)).await {
            return json!({ "error": e.to_string() });
        }
        let params = json!({
            "capture_snapshot": true,
            "insert": args.get("插入面").cloned().unwrap_or(json!([])),
            "remove": args.get("删除面").cloned().unwrap_or(json!([])),
            "surfaces": args.get("面改动").cloned().unwrap_or(json!([])),
            "aperture_type": args.get("孔径类型").cloned().unwrap_or(Value::Null),
            "aperture": args.get("孔径值").cloned().unwrap_or(Value::Null),
            "field_type": args.get("视场类型").cloned().unwrap_or(Value::Null),
            "add_wavelengths": args.get("加波长").cloned().unwrap_or(json!([])),
            "add_fields": args.get("加视场").cloned().unwrap_or(json!([])),
            "add_merit_operands": args.get("评价函数操作数").cloned().unwrap_or(json!([])),
        });
        match self
            .rpc_raw("edit_zemax", params, Duration::from_secs(40))
            .await
        {
            Ok(mut v) => {
                self.drop_read_cache();
                if let Some(obj) = v.as_object_mut() {
                    if let Some(snap) = obj.remove("pre_snapshot") {
                        let snap_id = self.push_snapshot("edit", snap);
                        obj.insert("已备份快照".to_string(), json!(snap_id));
                    }
                }
                v
            }
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    async fn tool_restore_lens(&self, args: &Value) -> Value {
        if let Err(e) = self.ensure_connected(Duration::from_secs(25)).await {
            return json!({ "error": e.to_string() });
        }
        let want = args["备份"].as_str().unwrap_or("").trim();

        // Explicit legacy .zmx fallback only if user specifically asks for a .zmx filename
        if want.ends_with(".zmx") {
            let target = self.backups_dir.join(want);
            if !target.is_file() {
                return json!({ "error": format!("找不到备份文件 {want}") });
            }
            return match self
                .rpc_raw(
                    "load",
                    json!({ "path": target.display().to_string() }),
                    Duration::from_secs(40),
                )
                .await
            {
                Ok(v) => {
                    self.drop_read_cache();
                    json!({ "已恢复": want, "现在": v["现在"] })
                }
                Err(e) => json!({ "error": e.to_string() }),
            };
        }

        // Default: restore from zero-MRU-pollution JSON snapshot stack!
        let mut items = self.load_snapshots();
        if items.is_empty() {
            return json!({ "error": "没有可回滚的内存快照(还没做过自动修改)" });
        }

        let target_idx = if want.is_empty() {
            items.len() - 1
        } else if let Some(pos) = items.iter().position(|it| it["id"].as_str() == Some(want)) {
            pos
        } else {
            let recent: Vec<String> = items
                .iter()
                .rev()
                .take(5)
                .rev()
                .filter_map(|it| it["id"].as_str().map(|s| s.to_string()))
                .collect();
            return json!({
                "error": format!("找不到快照 {want};最近的有: {}", recent.join(", "))
            });
        };

        let chosen = items[target_idx].clone();
        let chosen_id = chosen["id"].as_str().unwrap_or("snapshot").to_string();
        match self
            .rpc_raw(
                "restore_snapshot",
                json!({ "snapshot": chosen["snapshot"] }),
                Duration::from_secs(40),
            )
            .await
        {
            Ok(v) => {
                // Pop restored & newer snapshots so repeating "撤销" naturally steps further back!
                items.truncate(target_idx);
                self.save_snapshots(&items);
                self.drop_read_cache();
                let remaining: Vec<String> = items
                    .iter()
                    .rev()
                    .take(5)
                    .rev()
                    .filter_map(|it| it["id"].as_str().map(|s| s.to_string()))
                    .collect();
                json!({
                    "已恢复": chosen_id,
                    "现在": v["现在"],
                    "还有这些备份": remaining,
                })
            }
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    async fn tool_run_optimize(&self, args: &Value) -> Value {
        if let Err(e) = self.ensure_connected(Duration::from_secs(25)).await {
            return json!({ "error": e.to_string() });
        }
        let params = json!({
            "capture_snapshot": true,
            "variables": args.get("变量").cloned().unwrap_or(json!([])),
        });
        match self
            .rpc_raw("run_optimize", params, Duration::from_secs(120))
            .await
        {
            Ok(mut v) => {
                self.drop_read_cache();
                if let Some(obj) = v.as_object_mut() {
                    if let Some(snap) = obj.remove("pre_snapshot") {
                        let snap_id = self.push_snapshot("opt", snap);
                        obj.insert("已备份快照".to_string(), json!(snap_id));
                    }
                }
                v
            }
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    async fn tool_scan_param(&self, args: &Value) -> Value {
        if let Err(e) = self.ensure_connected(Duration::from_secs(25)).await {
            return json!({ "error": e.to_string() });
        }
        let surf = args["面"].as_i64().unwrap_or(2);
        let item_zh = args["项"].as_str().unwrap_or("半径");
        let attr = match item_zh {
            "厚度" => "Thickness",
            "半口径" => "SemiDiameter",
            "圆锥" | "圆锥系数" => "Conic",
            _ => "Radius",
        };
        let params = json!({
            "surface": surf,
            "attr": attr,
            "start": args.get("起").cloned().unwrap_or(Value::Null),
            "stop": args.get("止").cloned().unwrap_or(Value::Null),
            "step": args.get("步").cloned().unwrap_or(Value::Null),
        });
        match self
            .rpc_raw("scan_param", params, Duration::from_secs(180))
            .await
        {
            Ok(v) => {
                self.drop_read_cache();
                let mut rows = Vec::new();
                let mut best: Option<(f64, Value)> = None;
                if let Some(arr) = v["rows"].as_array() {
                    for r in arr {
                        let val = r["value"].as_f64().unwrap_or(0.0);
                        if let Some(err) = r["error"].as_str() {
                            rows.push(json!({ "值": val, "错误": err.chars().take(80).collect::<String>() }));
                        } else if let Some(txt) = r["spot_text"].as_str() {
                            let parsed = parsers::parse_spot(txt);
                            let rms = parsed.get("RMS光斑半径_um").and_then(|x| x.as_f64());
                            let row = json!({ "值": val, "RMS_um": rms });
                            if let Some(r_val) = rms {
                                if best.as_ref().map(|(b, _)| r_val < *b).unwrap_or(true) {
                                    best = Some((r_val, row.clone()));
                                }
                            }
                            rows.push(row);
                        }
                    }
                }
                json!({
                    "扫描": format!("{surf}面{item_zh} {} → {} 步长 {:.4}", v["start"], v["stop"], v["step"].as_f64().unwrap_or(0.0)),
                    "结果": rows,
                    "最好": best.map(|(_, row)| row).unwrap_or(Value::Null),
                    "已恢复原值": v["original"],
                })
            }
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    async fn tool_quick_focus(&self) -> Value {
        if let Err(e) = self.ensure_connected(Duration::from_secs(25)).await {
            return json!({ "error": e.to_string() });
        }
        match self
            .rpc_raw("quick_focus", json!({}), Duration::from_secs(60))
            .await
        {
            Ok(v) => {
                self.drop_read_cache();
                v
            }
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    async fn tool_point_at(&self, args: &Value) -> Value {
        let raw_name = args["name"].as_str().unwrap_or("").trim().to_string();
        if raw_name.is_empty() {
            return json!({ "error": "没说要点哪里,请给界面元素的名字" });
        }
        let name = normalize_ui_target_name(&raw_name);
        {
            let lp = self.last_point.lock();
            if lp.0 == name && lp.1.elapsed() < Duration::from_secs(300) {
                return json!({
                    "ok": true,
                    "already": true,
                    "提示": "5分钟内已经指过这里了,直接告诉学生下一步"
                });
            }
        }
        let target = name.clone();
        let found = tokio::time::timeout(
            Duration::from_secs(10),
            tokio::task::spawn_blocking(move || uia::find_opticstudio_element(&target)),
        )
        .await;

        match found {
            Ok(Ok(Ok(Some((matched, x, y))))) => {
                *self.last_point.lock() = (name, Instant::now());
                ghost::guide_to(x, y, format!("点「{matched}」"), 8.0);
                json!({
                    "ok": true,
                    "指向": matched,
                    "屏幕坐标": [x, y],
                    "提示": "小幽灵已经在屏幕上指给它看了"
                })
            }
            Ok(Ok(Ok(None))) => json!({
                "error": format!("在 Zemax 界面上没找到\"{name}\"。换个叫法(如 点列图/光线像差图/系统选项),或让学生自己找")
            }),
            Ok(Ok(Err(e))) => json!({ "error": e.to_string() }),
            _ => json!({ "error": format!("查找界面元素「{name}」超时,请让学生自己找") }),
        }
    }

    async fn tool_read_screen(&self) -> Value {
        let grab_res = tokio::task::spawn_blocking(|| {
            let grab = screen::grab_all_screens()?;
            let mut lines = ocr::ocr_image(&grab.image)?;
            for l in &mut lines {
                l.x += grab.origin_x;
                l.y += grab.origin_y;
            }
            Ok::<(screen::ScreenGrab, Vec<ocr::OcrLine>), anyhow::Error>((grab, lines))
        })
        .await;

        let (grab, lines) = match grab_res {
            Ok(Ok(pair)) => pair,
            Ok(Err(e)) => return json!({ "error": e.to_string() }),
            Err(e) => return json!({ "error": e.to_string() }),
        };

        let mut out = json!({
            "屏幕宽高": [grab.image.width(), grab.image.height()],
            "文字行数": lines.len(),
            "文字行": lines.iter().take(120).collect::<Vec<_>>(),
            "说明": if !lines.is_empty() {
                "x/y 是文字左上角的屏幕绝对坐标,按从上到下从左到右排列"
            } else {
                "屏幕上没认出文字"
            }
        });

        if lines.len() < 3 {
            self.vision.queue_for_main_vision(&grab.image);
            if let Ok(desc) = self
                .vision
                .ask_image(
                    &grab.image,
                    "屏幕上有什么窗口和图?图上的标题、坐标轴、曲线形状、数值分别是什么?",
                )
                .await
            {
                out["视觉描述"] = json!(desc);
            }
        }
        out
    }

    async fn tool_look_screen(&self, args: &Value) -> Value {
        let x = args["x"].as_i64().unwrap_or(0) as i32;
        let y = args["y"].as_i64().unwrap_or(0) as i32;
        let w = args["w"].as_i64().unwrap_or(0) as i32;
        let h = args["h"].as_i64().unwrap_or(0) as i32;
        let cropped = w > 0 && h > 0;

        let grab = match tokio::task::spawn_blocking(screen::grab_all_screens).await {
            Ok(Ok(g)) => g,
            Ok(Err(e)) => return json!({ "error": e.to_string() }),
            Err(e) => return json!({ "error": e.to_string() }),
        };

        let img = if cropped {
            let left = (x - grab.origin_x).max(0) as u32;
            let top = (y - grab.origin_y).max(0) as u32;
            let cw = (w as u32).min(grab.image.width().saturating_sub(left));
            let ch = (h as u32).min(grab.image.height().saturating_sub(top));
            if cw > 0 && ch > 0 {
                grab.image.crop_imm(left, top, cw, ch)
            } else {
                grab.image
            }
        } else {
            grab.image
        };

        let q = args["question"]
            .as_str()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(
                "这是 Zemax OpticStudio 的屏幕截图。说清:有哪些窗口和分析图;\
                 每张图的标题、横纵轴和量程、曲线或点的分布形状;图上标出的数值逐个报出来。",
            );

        self.vision.queue_for_main_vision(&img);
        match self.vision.ask_image(&img, q).await {
            Ok(ans) => json!({
                "看到了": ans,
                "说明": if cropped { format!("已裁剪到 ({x},{y}) 起 {w}x{h} 这一块") } else { "整屏".to_string() },
                "图已挂进对话": self.vision.main_vision,
            }),
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    pub fn tool_schemas(zemax_enabled: bool) -> Vec<Value> {
        let mut list = vec![
            tool_schema(
                "read_screen",
                "OCR 读屏:把学生屏幕上的文字读出来(带位置坐标)。Zemax 的 API 和界面自动化读不到的内容用它——赛德尔系数图/分析图上的标注和数值、弹出的小窗、报错提示等。",
                json!({}),
                &[],
            ),
            tool_schema(
                "look_screen",
                "用视觉模型看学生屏幕上的图:点列图/MTF/光扇图的形状和趋势、弹窗长什么样、API 读不到的图形内容。要精确数字优先 read_analysis / run_analysis,看图是用来理解形状的。",
                json!({
                    "question": { "type": "string", "description": "要它看什么、回答什么" },
                    "x": { "type": "integer", "description": "裁剪区左上角屏幕 x,不裁剪填 0" },
                    "y": { "type": "integer", "description": "裁剪区左上角屏幕 y,不裁剪填 0" },
                    "w": { "type": "integer", "description": "裁剪区宽度像素,不裁剪填 0" },
                    "h": { "type": "integer", "description": "裁剪区高度像素,不裁剪填 0" }
                }),
                &["question"],
            ),
        ];

        // Dynamic tool pruning: when ZEMAX_ENABLED=0, omit the 13 ZOS-API tools to save ~2200 tokens
        // and cut LLM TTFT by ~0.5s in pure-chat mode!
        if !zemax_enabled {
            return list;
        }

        list.extend([
            tool_schema(
                "read_lde",
                "完整读取学生当前 Zemax 镜头数据编辑器(LDE):每面的序号、是否光阑(STOP)、表面类型、注释、半径、厚度、材料、圆锥系数(Conic)、半口径、机械半口径、膜层、变量与求解状态、非球面/坐标间断扩展参数(Par1..Par8),以及系统孔径、视场类型与视场表、波长表(含主波长)。",
                json!({}),
                &[],
            ),
            tool_schema(
                "read_analysis",
                "读取学生当前 Zemax 的分析数据:点列图 RMS 光斑半径(µm)、RayFan 边缘光线读数、有效焦距 EFL_mm(Cardinal Points 实测,带符号);多视场时 RMS 取最差视场。",
                json!({}),
                &[],
            ),
            tool_schema(
                "read_mtf",
                "读取衍射 MTF(FftMtf):每个视场在 30 和 50 lp/mm 的子午/弧矢 MTF 值及截止频率。",
                json!({}),
                &[],
            ),
            tool_schema(
                "read_color",
                "读取色差(第 4 课核心):轴向色差_mm 和倍率色差_um;单波长时会提示先加波长。",
                json!({}),
                &[],
            ),
            tool_schema(
                "read_aberration",
                "读赛德尔像差系数(S1~S5 + CLA/CT 色差)和场曲/畸变实测值。",
                json!({}),
                &[],
            ),
            tool_schema(
                "read_merit",
                "读评价函数编辑器(MFE):每个操作数(类型/目标/权重/当前值/贡献)、总评价函数值及变量格数。",
                json!({}),
                &[],
            ),
            tool_schema(
                "open_analysis",
                "在 OpticStudio 中打开并保持常驻显示某个分析或布局窗口(不会闪关),同时返回关键数值摘要。默认始终复用并刷新已打开的同类窗口(避免屏幕上堆满重复窗口);只有学生明确要求另开对比窗时才设 强制新开=true。",
                json!({
                    "name": { "type": "string", "description": "要打开的窗口名,如 点列图、MTF曲线图、2D布局、3D布局、实体模型、光扇图、光程差、场曲畸变、轴向色差、赛德尔图、波前图、惠更斯PSF、玻璃图" },
                    "强制新开": { "type": "boolean", "description": "极少使用!默认 false 始终复用已有同类窗口;严禁擅自填 true,仅学生明确要求'再新开一个对比窗口'时才填 true" }
                }),
                &["name"],
            ),
            tool_schema(
                "close_analysis",
                "关闭 OpticStudio 中已打开的分析/布局窗口。学生说'把点列图关了/关掉MTF窗口/把之前的窗口全关掉/清一下窗口'时调用。",
                json!({
                    "name": { "type": "string", "description": "要关闭的窗口名(如 点列图、MTF曲线图、3D布局),或填 全部 关闭所有已打开的分析窗口" }
                }),
                &["name"],
            ),
            tool_schema(
                "run_analysis",
                "后台静默跑 Zemax 任意分析并拿原始文本数据(波前、包围能量、焦点位移、渐晕、相对照度、泽尼克等)。若学生同时想把窗口留在屏幕上,可把 保持打开 设为 true 或直接调 open_analysis。",
                json!({
                    "name": { "type": "string", "description": "分析名字,中文或英文" },
                    "保持打开": { "type": "boolean", "description": "设为 true 则保留窗口不关闭,默认 false" }
                }),
                &["name"],
            ),
            tool_schema(
                "point_at",
                "在学生屏幕上指引 Zemax 界面元素位置:小幽灵会滑过去指向它。",
                json!({
                    "name": { "type": "string", "description": "界面元素的名字,如 点列图、Quick Focus、系统选项" }
                }),
                &["name"],
            ),
            tool_schema(
                "edit_zemax",
                "替学生改 Zemax 真实参数(绝不拿注释凑数):插/删面、切表面类型(标准面/偶次非球面/坐标间断/近轴面等)、设光阑面、改半径/厚度/材料/圆锥系数(如抛物面填-1)/半口径/机械半口径/膜层/注释、设变量/玻璃替代/边缘光线高度求解、改非球面或坐标间断扩展参数(Par1..Par12)、改孔径类型与值、改视场类型、加波长/视场、加评价函数操作数。改前自动备份,返回的'改完之后'是实测值。",
                json!({
                    "插入面": { "type": "array", "items": { "type": "integer" } },
                    "删除面": { "type": "array", "items": { "type": "integer" } },
                    "面改动": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "面": { "type": "integer" },
                                "表面类型": { "type": "string", "description": "如 标准面 / 偶次非球面 / 奇次非球面 / 坐标间断 / 近轴面 / 倾斜面" },
                                "设光阑": { "type": "boolean", "description": "设为 true 将该面设为 STOP 光阑面" },
                                "半径": { "type": "number" },
                                "厚度": { "type": "number" },
                                "材料": { "type": "string", "description": "玻璃名(如 N-BK7/N-SF6)或 MIRROR(反射镜)或留空(空气)" },
                                "圆锥系数": { "type": "number", "description": "圆锥系数 Conic: 0=球面, -1=抛物面, <-1=双曲面, -1~0=椭圆面" },
                                "半口径": { "type": "number" },
                                "机械半口径": { "type": "number" },
                                "膜层": { "type": "string" },
                                "注释": { "type": "string" },
                                "半径是变量": { "type": "boolean" },
                                "厚度是变量": { "type": "boolean" },
                                "圆锥系数是变量": { "type": "boolean" },
                                "材料替代": { "type": "boolean", "description": "设为 true 开启玻璃替代求解(S)" },
                                "厚度求解": { "type": "string", "description": "如 边缘光线高度(自动找近轴像面) 或 固定" },
                                "扩展参数": { "type": "object", "description": "非球面/坐标间断扩展列,如 {\"2\": 1e-6, \"3\": -2e-9} 对应 Par2/Par3" },
                                "扩展参数变量": { "type": "array", "items": { "type": "integer" }, "description": "把指定 Par 编号设为变量,如 [2, 3]" }
                            },
                            "required": ["面"]
                        }
                    },
                    "孔径类型": { "type": "string", "description": "入瞳直径 / 像空间F数 / 物空间NA / 按光阑尺寸浮动" },
                    "孔径值": { "type": "number" },
                    "视场类型": { "type": "string", "description": "角度 / 物高 / 近轴像高 / 实际像高" },
                    "加波长": { "type": "array", "items": { "type": "number" } },
                    "加视场": { "type": "array", "items": { "type": "number" } },
                    "评价函数操作数": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "类型": { "type": "string", "description": "如 EFFL / TOTR / MNCT / MXCT / MNET / AXCL / RSCE" },
                                "目标": { "type": "number" },
                                "权重": { "type": "number" },
                                "参数1": { "type": "integer" },
                                "参数2": { "type": "integer" }
                            },
                            "required": ["类型"]
                        }
                    }
                }),
                &[],
            ),
            tool_schema(
                "restore_lens",
                "按内存/JSON 无痕快照恢复修改前的镜头状态(每次改镜头/优化前自动记录快照,不生成 .zmx 也不污染最近文件列表),不填 备份 参数则退回最近一步。",
                json!({
                    "备份": { "type": "string", "description": "快照 ID;留空=退回最近一步" }
                }),
                &[],
            ),
            tool_schema(
                "run_optimize",
                "替学生跑本地优化:可先设变量(如 [[2,'半径'],[1,'圆锥'],[5,'Par2']]),评价函数为空自动建 RSCE+EFFL。改前自动备份。",
                json!({
                    "变量": {
                        "type": "array",
                        "items": { "type": "array", "items": { "type": ["integer", "string"] } }
                    }
                }),
                &[],
            ),
            tool_schema(
                "scan_param",
                "批量扫描某面的半径/厚度/圆锥系数/半口径从 起 到 止(步长 步),每点跑点列图 RMS 并返回最佳值,扫完恢复原值。",
                json!({
                    "面": { "type": "integer" },
                    "项": { "type": "string", "enum": ["半径", "厚度", "圆锥系数", "半口径"] },
                    "起": { "type": "number" },
                    "止": { "type": "number" },
                    "步": { "type": "number" }
                }),
                &["面"],
            ),
            tool_schema(
                "quick_focus",
                "跑 Quick Focus 自动对焦:把像面位置调到最清晰。",
                json!({}),
                &[],
            ),
        ]);
        list
    }
}

/// Clean LLM-supplied UI element names like `"文件菜单（File）"` -> `"文件"`
/// so UIA locates OpticStudio ribbon tabs/buttons cleanly.
fn normalize_ui_target_name(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    for sep in ['（', '('] {
        if let Some(idx) = s.find(sep) {
            let head = s[..idx].trim();
            if !head.is_empty() {
                s = head.to_string();
            }
        }
    }
    for suffix in ["菜单栏", "菜单", "选项卡", "标签页", "按钮"] {
        if s.ends_with(suffix) && s.chars().count() > suffix.chars().count() {
            s = s[..s.len() - suffix.len()].trim().to_string();
        }
    }
    if s.is_empty() {
        raw.trim().to_string()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_bridge_ndjson_rpc_ping_and_list_analyses() {
        let cfg = AppConfig::load().unwrap();
        let vision = VisionClient::new(&cfg);
        let zm = ZemaxManager::new(&cfg, vision);
        let ping = zm
            .rpc_raw("ping", json!({}), Duration::from_secs(10))
            .await
            .expect("bridge ping should succeed");
        assert_eq!(ping["connected"], json!(false));

        let analyses = zm.list_analyses().await.expect("list_analyses should succeed");
        assert!(analyses.len() >= 100, "got {} analyses", analyses.len());
        assert!(analyses.iter().any(|a| a == "StandardSpot"));
        assert!(analyses.iter().any(|a| a == "FftMtf"));
        assert!(analyses.iter().any(|a| a == "CardinalPoints"));

        zm.shutdown().await;
    }

    #[test]
    fn test_tool_pruning_when_zemax_disabled() {
        let full = ZemaxManager::tool_schemas(true);
        let pruned = ZemaxManager::tool_schemas(false);
        assert_eq!(full.len(), 17);
        assert_eq!(pruned.len(), 2); // read_screen + look_screen only
    }

    #[test]
    fn test_snapshot_ring_buffer_creates_no_zmx_files() {
        let dir = std::env::temp_dir().join(format!("vt_rs_snap_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = AppConfig::load().unwrap();
        cfg.backups_dir = dir.clone();
        cfg.backup_keep = 3;
        let vision = VisionClient::new(&cfg);
        let zm = ZemaxManager::new(&cfg, vision);

        for i in 0..5 {
            zm.push_snapshot("edit", json!({ "step": i }));
        }
        let snaps = zm.load_snapshots();
        assert_eq!(snaps.len(), 3);
        assert_eq!(snaps[0]["snapshot"]["step"], json!(2));
        assert_eq!(snaps[2]["snapshot"]["step"], json!(4));

        // Verify ZERO .zmx files were created
        let zmx_count = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("zmx"))
            .count();
        assert_eq!(zmx_count, 0);
        assert!(dir.join("undo_snapshots.json").is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
