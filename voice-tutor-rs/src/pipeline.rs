use chrono::Local;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex as AsyncMutex};
use tracing::{error, info, warn};

use crate::audio::capture::MicCapture;
use crate::audio::mimo_asr::MiMoAsrClient;
use crate::audio::playback::AudioPlayer;
use crate::audio::stt::SenseVoiceStt;
use crate::audio::vad::{SileroVad, SpeechSegmenter, VadEvent};
use crate::audio::AudioState;
use crate::config::{AppConfig, LlmBackend, SttEngineKind};
use crate::knowledge::KnowledgeBase;
use crate::latency::{LatencySnapshot, LatencyTracker};
use crate::lessons::{theory_speak, LessonManager, LessonSummary};
use crate::llm::vision::VisionClient;
use crate::llm::{ConversationContext, LlmClient, StreamDelta};
use crate::text_clean::{tidy_for_display, StreamingChunker};
use crate::tts::TtsRouter;
use crate::zemax::ZemaxManager;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssistantPhase {
    Loading,
    Listening,
    UserSpeaking,
    Recognizing,
    Thinking,
    ToolRunning(String),
    Speaking,
    Muted,
}

impl AssistantPhase {
    pub fn label(&self) -> String {
        match self {
            Self::Loading => "加载模型中…".to_string(),
            Self::Listening => "聆听中".to_string(),
            Self::UserSpeaking => "听到你在说…".to_string(),
            Self::Recognizing => "语音识别中…".to_string(),
            Self::Thinking => "思考中…".to_string(),
            Self::ToolRunning(t) => format!("执行: {t}"),
            Self::Speaking => "播报中".to_string(),
            Self::Muted => "已静音".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChatEntry {
    pub speaker: String,
    pub text: String,
    pub time: String,
}

pub struct UiState {
    pub messages: Vec<ChatEntry>,
    pub phase: AssistantPhase,
    pub zemax_enabled: bool,
    pub zemax_connected: bool,
    pub backend_label: String,
    pub stt_label: String,
    pub tts_label: String,
    pub stt_ready: bool,
    pub mic_name: String,
    pub speaker_name: String,
    pub available_lessons: Vec<LessonSummary>,
    pub current_lesson: i32,
    pub done_lessons: Vec<i32>,
    pub latency: LatencySnapshot,
    pub audio_state: AudioState,
}

impl UiState {
    pub fn new(cfg: &AppConfig, audio_state: AudioState, lessons: &LessonManager) -> Self {
        let prog = lessons.load_progress();
        Self {
            messages: Vec::new(),
            phase: AssistantPhase::Loading,
            zemax_enabled: cfg.zemax_enabled,
            zemax_connected: false,
            backend_label: cfg.backend_summary(),
            stt_label: cfg.stt_summary(),
            tts_label: cfg.tts_summary(),
            stt_ready: false,
            mic_name: "初始化中…".to_string(),
            speaker_name: "初始化中…".to_string(),
            available_lessons: lessons.list_available_lessons(),
            current_lesson: prog.current,
            done_lessons: prog.done,
            latency: LatencySnapshot::default(),
            audio_state,
        }
    }

    pub fn push_log(&mut self, speaker: &str, text: &str) {
        let cleaned = tidy_for_display(text);
        if cleaned.is_empty() {
            return;
        }
        let now = Local::now().format("%H:%M:%S").to_string();
        // Merge consecutive assistant sentences within the same response into clean bubbles
        if speaker == "助教" {
            if let Some(last) = self.messages.last_mut() {
                if last.speaker == "助教" {
                    if !last.text.ends_with('\n') {
                        last.text.push(' ');
                    }
                    last.text.push_str(&cleaned);
                    last.time = now;
                    return;
                }
            }
        }
        self.messages.push(ChatEntry {
            speaker: speaker.to_string(),
            text: cleaned,
            time: now,
        });
        if self.messages.len() > 400 {
            let drain = self.messages.len() - 400;
            self.messages.drain(0..drain);
        }
    }

    pub fn push_assistant_new_turn(&mut self, text: &str) {
        let cleaned = tidy_for_display(text);
        if cleaned.is_empty() {
            return;
        }
        self.messages.push(ChatEntry {
            speaker: "助教".to_string(),
            text: cleaned,
            time: Local::now().format("%H:%M:%S").to_string(),
        });
        if self.messages.len() > 400 {
            let drain = self.messages.len() - 400;
            self.messages.drain(0..drain);
        }
    }
}

#[derive(Debug)]
pub enum UiCommand {
    SendText(String),
    Interrupt,
    LearnFiles(Vec<PathBuf>),
    ReconnectZemax,
    ToggleMute,
    ToggleEchoGuard,
    CycleSpeed,
    ResetMic,
    ClearChat,
    Shutdown(tokio::sync::oneshot::Sender<()>),
}

struct AbortOnDrop(Option<tokio::task::JoinHandle<()>>);

impl AbortOnDrop {
    fn new(h: tokio::task::JoinHandle<()>) -> Self {
        Self(Some(h))
    }

    async fn wait(mut self) {
        if let Some(h) = self.0.take() {
            let _ = h.await;
        }
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            h.abort();
        }
    }
}

pub struct VoiceTutorEngine {
    cfg: AppConfig,
    ui: Arc<Mutex<UiState>>,
    audio_state: AudioState,
    latency: LatencyTracker,
    llm: LlmClient,
    vision: VisionClient,
    tts: Arc<TtsRouter>,
    lessons: LessonManager,
    knowledge: KnowledgeBase,
    zemax: ZemaxManager,
    context: Arc<AsyncMutex<ConversationContext>>,
    active_task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    task_running: Arc<std::sync::atomic::AtomicBool>,
    mic_reset_req: Arc<std::sync::atomic::AtomicBool>,
    player: Arc<Mutex<Option<AudioPlayer>>>,
}

impl VoiceTutorEngine {
    pub fn start(
        cfg: AppConfig,
        rt: &tokio::runtime::Handle,
    ) -> (Arc<Mutex<UiState>>, mpsc::UnboundedSender<UiCommand>) {
        let audio_state = AudioState::new(cfg.echo_guard, cfg.tts_speed);
        let lessons = LessonManager::new(cfg.lessons_dir.clone(), cfg.progress_path.clone());
        let ui = Arc::new(Mutex::new(UiState::new(&cfg, audio_state.clone(), &lessons)));

        let vision = VisionClient::new(&cfg);
        let llm = LlmClient::new(&cfg);
        let tts = Arc::new(TtsRouter::new(&cfg));
        let knowledge = KnowledgeBase::new(&cfg, vision.clone());
        let zemax = ZemaxManager::new(&cfg, vision.clone());

        let engine = Arc::new(Self {
            cfg,
            ui: ui.clone(),
            audio_state,
            latency: LatencyTracker::new(),
            llm,
            vision,
            tts,
            lessons,
            knowledge,
            zemax,
            context: Arc::new(AsyncMutex::new(ConversationContext::new())),
            active_task: Arc::new(Mutex::new(None)),
            task_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            mic_reset_req: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            player: Arc::new(Mutex::new(None)),
        });

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let eng_clone = engine.clone();
        rt.spawn(async move {
            eng_clone.run_loop(cmd_rx).await;
        });

        (ui, cmd_tx)
    }

    fn log(&self, speaker: &str, text: &str) {
        self.ui.lock().push_log(speaker, text);
    }

    fn set_phase(&self, phase: AssistantPhase) {
        let mut g = self.ui.lock();
        if self.audio_state.mic_muted.load(Ordering::Relaxed)
            && matches!(phase, AssistantPhase::Listening)
        {
            g.phase = AssistantPhase::Muted;
        } else {
            g.phase = phase;
        }
        g.latency = self.latency.snapshot();
        g.zemax_connected = self.zemax.is_connected();
    }

    fn refresh_progress_ui(&self) {
        let prog = self.lessons.load_progress();
        let avail = self.lessons.list_available_lessons();
        let mut g = self.ui.lock();
        g.current_lesson = prog.current;
        g.done_lessons = prog.done;
        g.available_lessons = avail;
    }

    fn interrupt_current(&self, announce: bool, mark_latency: bool) -> u64 {
        let new_gen = self.audio_state.bump_gen();
        // Always clear any startup gate & speaking flag immediately so barge-in never stalls
        self.audio_state.startup_mute.store(false, Ordering::Release);
        self.audio_state.bot_speaking.store(false, Ordering::Release);
        self.task_running.store(false, Ordering::Release);
        if let Some(handle) = self.active_task.lock().take() {
            handle.abort();
        }
        if mark_latency {
            self.latency.mark_interrupted();
        }
        if announce {
            self.log("系统", "(已打断当前播报)");
        }
        self.set_phase(AssistantPhase::Listening);
        new_gen
    }

    async fn run_loop(self: Arc<Self>, mut cmd_rx: mpsc::UnboundedReceiver<UiCommand>) {
        // 1. Startup banner & sanity checks
        self.log(
            "系统",
            &format!(
                "已启动 Rust 引擎: {} | 识别: {} | 播报: {}。支持随时语音/打字提问或拖入课件 PDF/Word/图片。",
                self.cfg.backend_summary(),
                self.cfg.stt_summary(),
                self.cfg.tts_summary()
            ),
        );
        if self.cfg.llm_backend == LlmBackend::Glm && self.cfg.glm_api_key.is_empty() {
            self.log(
                "系统",
                "警告: .env 未配置 GLM_API_KEY, 无法回答问题。请配置后重启。",
            );
        }
        if self.cfg.llm_backend == LlmBackend::MiMo && self.cfg.mimo_api_key.is_empty() {
            self.log(
                "系统",
                "警告: LLM_BACKEND=mimo 但 .env 未配置 MIMO_API_KEY。请到 platform.xiaomimimo.com 申请并填入后重启。",
            );
        }
        if self.cfg.main_vision
            && self.cfg.llm_backend == LlmBackend::Glm
            && !self.cfg.glm_model.replace("glm-", "").contains('v')
        {
            self.log(
                "系统",
                "警告: MAIN_VISION=1 但当前 GLM_MODEL 不支持视觉, 建议换为 glm-4.6v-flash。",
            );
        }

        // 2. Open WASAPI Speaker Player immediately so greeting can play fast
        match AudioPlayer::start(&self.cfg.audio_out_device, self.audio_state.clone()) {
            Ok(p) => {
                self.ui.lock().speaker_name = p.device_name().to_string();
                *self.player.lock() = Some(p);
            }
            Err(e) => {
                warn!("打开扬声器失败: {}", e);
                self.log("系统", &format!("警告: 扬声器打开失败({e}), 将仅显示文字。"));
            }
        }

        // 3. Background Zemax warm connect (non-blocking!)
        if self.cfg.zemax_enabled {
            let eng_z = self.clone();
            tokio::spawn(async move {
                if crate::zemax::win32_fix::is_opticstudio_running() {
                    match eng_z.zemax.warm_connect().await {
                        Ok(()) => {
                            eng_z.ui.lock().zemax_connected = true;
                            eng_z.log("系统", "Zemax 交互扩展已连接, 主窗口已自动解锁。");
                        }
                        Err(e) => {
                            eng_z.log(
                                "系统",
                                &format!("提示: Zemax 暂未连通({e})。点 编程→交互扩展 后问参数时会自动重连。"),
                            );
                        }
                    }
                } else {
                    eng_z.log(
                        "系统",
                        "提示: Zemax 没开——读数功能暂不可用。开 Zemax 并点 编程→交互扩展 后会自动连上。",
                    );
                }
            });
        }

        // 4. Trigger short contextual greeting immediately (interruptible by voice barge-in!)
        {
            let greeting = self.lessons.greeting_prompt();
            let eng_g = self.clone();
            let gen = self.audio_state.current_gen();
            self.task_running.store(true, Ordering::Release);
            let handle = tokio::spawn(async move {
                eng_g.clone().handle_llm_turn(&greeting, gen, true).await;
                if eng_g.audio_state.current_gen() == gen {
                    eng_g.task_running.store(false, Ordering::Release);
                    eng_g.set_phase(AssistantPhase::Listening);
                }
            });
            *self.active_task.lock() = Some(handle);
        }

        // 5. Load Silero VAD + SenseVoice INT8 ONNX in background thread and launch WASAPI mic pipeline
        // Unbounded channel ensures the voice input / VAD task can NEVER stall on backpressure!
        let (speech_tx, mut speech_rx) = mpsc::unbounded_channel::<String>();
        let eng_voice = self.clone();
        tokio::spawn(async move {
            eng_voice.init_and_run_voice_input(speech_tx).await;
        });

        // 6. Main command & voice event loop
        loop {
            tokio::select! {
                Some(cmd) = cmd_rx.recv() => {
                    match cmd {
                        UiCommand::SendText(text) => {
                            let trimmed = text.trim().to_string();
                            if trimmed.is_empty() { continue; }
                            let p = PathBuf::from(trimmed.trim_matches('"'));
                            if p.is_file() {
                                self.spawn_learn_files(vec![p]);
                                continue;
                            }
                            self.dispatch_user_input(trimmed, "typed");
                        }
                        UiCommand::Interrupt => {
                            self.interrupt_current(true, true);
                        }
                        UiCommand::LearnFiles(files) => {
                            self.spawn_learn_files(files);
                        }
                        UiCommand::ReconnectZemax => {
                            let eng = self.clone();
                            tokio::spawn(async move {
                                eng.log("系统", "正在重连 Zemax 并解锁窗口…");
                                match eng.zemax.warm_connect().await {
                                    Ok(()) => {
                                        eng.ui.lock().zemax_connected = true;
                                        eng.log("系统", "Zemax 已重连并解锁主窗口。");
                                    }
                                    Err(e) => {
                                        eng.ui.lock().zemax_connected = false;
                                        eng.log("系统", &format!("Zemax 重连失败: {e}"));
                                    }
                                }
                            });
                        }
                        UiCommand::ToggleMute => {
                            let prev = self.audio_state.mic_muted.load(Ordering::Relaxed);
                            self.audio_state.mic_muted.store(!prev, Ordering::Relaxed);
                            self.set_phase(if !prev { AssistantPhase::Muted } else { AssistantPhase::Listening });
                        }
                        UiCommand::ToggleEchoGuard => {
                            let prev = self.audio_state.echo_guard.load(Ordering::Relaxed);
                            self.audio_state.echo_guard.store(!prev, Ordering::Relaxed);
                        }
                        UiCommand::CycleSpeed => {
                            let cur = self.audio_state.tts_speed();
                            let next = if cur < 1.08 {
                                1.15
                            } else if cur < 1.20 {
                                1.25
                            } else if cur < 1.33 {
                                1.40
                            } else {
                                1.00
                            };
                            self.audio_state.set_tts_speed(next);
                        }
                        UiCommand::ResetMic => {
                            info!("用户手动触发重置麦克风与 VAD 状态");
                            self.interrupt_current(false, false);
                            self.audio_state.mic_muted.store(false, Ordering::Relaxed);
                            self.mic_reset_req.store(true, Ordering::Release);
                            self.log("系统", "正在重连麦克风并重置语音检测…");
                        }
                        UiCommand::ClearChat => {
                            self.interrupt_current(false, true);
                            *self.context.lock().await = ConversationContext::new();
                            self.ui.lock().messages.clear();
                            self.log("系统", "对话上下文已清空。");
                        }
                        UiCommand::Shutdown(done_tx) => {
                            info!("正在优雅关闭 voice-tutor-rs …");
                            self.interrupt_current(false, false);
                            self.zemax.shutdown().await;
                            let _ = done_tx.send(());
                            break;
                        }
                    }
                }
                Some(transcript) = speech_rx.recv() => {
                    if !transcript.trim().is_empty() {
                        self.dispatch_user_input(transcript, "voice");
                    }
                }
                else => break,
            }
        }
    }

    async fn init_and_run_voice_input(self: Arc<Self>, speech_tx: mpsc::UnboundedSender<String>) {
        let ort_dll = self.cfg.ort_dll_path();
        let vad_path = self.cfg.silero_vad_path();
        let stt_model = self.cfg.sensevoice_model_path();
        let stt_tokens = self.cfg.sensevoice_tokens_path();
        let lang = self.cfg.stt_language.clone();

        let (vad_opt, stt_opt) = tokio::task::spawn_blocking(move || {
            let vad = vad_path.and_then(|p| match SileroVad::load(&p, ort_dll.as_deref()) {
                Ok(v) => Some(v),
                Err(e) => {
                    error!("加载 Silero VAD 失败: {}", e);
                    None
                }
            });
            let stt = if stt_model.is_file() && stt_tokens.is_file() {
                match SenseVoiceStt::load(&stt_model, &stt_tokens, ort_dll.as_deref(), &lang) {
                    Ok(s) => Some(Arc::new(s)),
                    Err(e) => {
                        error!("加载 SenseVoice ONNX 失败: {}", e);
                        None
                    }
                }
            } else {
                warn!("SenseVoice ONNX 模型文件缺失: {}", stt_model.display());
                None
            };
            (vad, stt)
        })
        .await
        .unwrap_or((None, None));

        let mimo_asr = if self.cfg.stt_engine == SttEngineKind::MiMoAsr {
            Some(MiMoAsrClient::new(&self.cfg))
        } else {
            None
        };

        let (Some(vad), stt_local) = (vad_opt, stt_opt) else {
            self.log(
                "系统",
                "警告: 本地 Silero VAD 未就绪, 仍可正常打字对话。",
            );
            self.set_phase(AssistantPhase::Listening);
            return;
        };
        if stt_local.is_none() && mimo_asr.as_ref().map(|c| !c.is_configured()).unwrap_or(true) {
            self.log(
                "系统",
                "警告: SenseVoice ONNX 与 MiMo ASR 均未就绪, 仍可正常打字对话。",
            );
            self.set_phase(AssistantPhase::Listening);
            return;
        }

        self.ui.lock().stt_ready = true;

        let mut seg = SpeechSegmenter::new(
            vad,
            self.cfg.vad_min_volume,
            self.cfg.vad_confidence,
            self.cfg.vad_stop_secs,
        );

        // Self-healing microphone capture loop: automatically re-opens WASAPI capture stream
        // if USB/headset audio drops out or errors transiently.
        let mut first_open = true;
        loop {
            let (pcm_tx, mut pcm_rx) = mpsc::channel::<Vec<f32>>(64);
            let (mic_init_tx, mic_init_rx) =
                tokio::sync::oneshot::channel::<Result<String, String>>();
            let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
            let mic_broken = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mic_broken_cb = mic_broken.clone();
            let want_in = self.cfg.audio_in_device.clone();
            let audio_state_mic = self.audio_state.clone();

            std::thread::Builder::new()
                .name("wasapi-mic".to_string())
                .spawn(move || {
                    match MicCapture::start(&want_in, audio_state_mic, pcm_tx, mic_broken_cb) {
                        Ok(m) => {
                            let _ = mic_init_tx.send(Ok(m.device_name.clone()));
                            // Keep stream alive until watchdog signals reconnect or process exits
                            let _ = stop_rx.recv();
                            drop(m);
                        }
                        Err(e) => {
                            let _ = mic_init_tx.send(Err(e.to_string()));
                        }
                    }
                })
                .ok();

            match mic_init_rx.await {
                Ok(Ok(name)) => {
                    self.ui.lock().mic_name = name;
                    if first_open {
                        first_open = false;
                        self.set_phase(AssistantPhase::Listening);
                    }
                }
                Ok(Err(e)) => {
                    if first_open {
                        first_open = false;
                        self.log("系统", &format!("警告: 麦克风打开失败({e}), 3秒后重试…"));
                        self.set_phase(AssistantPhase::Listening);
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    continue;
                }
                Err(_) => {
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    continue;
                }
            }

            let mut consec_zero_chunks = 0u32;
            let mut hb_start = std::time::Instant::now();
            let mut hb_chunks = 0u32;
            let mut hb_zeros = 0u32;
            let mut hb_min_rms = f32::INFINITY;
            let mut hb_max_rms = 0.0f32;
            let mut hb_max_prob = 0.0f32;

            loop {
                if self.mic_reset_req.swap(false, Ordering::AcqRel) {
                    info!("收到麦克风重置请求, 正在重建 WASAPI 采集流与 VAD 状态…");
                    seg.reset_state();
                    break;
                }
                if mic_broken.load(Ordering::Acquire) {
                    warn!("检测到麦克风流异常, 正在自动重启麦克风采集…");
                    seg.reset_state();
                    break;
                }
                let next_chunk =
                    tokio::time::timeout(std::time::Duration::from_secs(4), pcm_rx.recv()).await;
                let chunk = match next_chunk {
                    Ok(Some(c)) => c,
                    Ok(None) => {
                        warn!("麦克风音频通道关闭, 正在自动重连…");
                        seg.reset_state();
                        break;
                    }
                    Err(_) => {
                        warn!("麦克风 4 秒无音频帧(设备休眠或重连), 正在自动重启采集…");
                        seg.reset_state();
                        break;
                    }
                };

                // Detect USB audio driver silent/zero-buffer lockup (AUDCLNT_BUFFERFLAGS_SILENT)
                let c_rms = crate::audio::rms_f32(&chunk);
                hb_chunks += 1;
                hb_min_rms = hb_min_rms.min(c_rms);
                hb_max_rms = hb_max_rms.max(c_rms);
                if c_rms < 1e-6 {
                    consec_zero_chunks += 1;
                    hb_zeros += 1;
                    if consec_zero_chunks >= 250 {
                        warn!(
                            "麦克风连续 {} 帧输出全零静音(USB双工可能静音/断流), 自动重连采集流…",
                            consec_zero_chunks
                        );
                        seg.reset_state();
                        break;
                    }
                } else {
                    consec_zero_chunks = 0;
                }

                let events = seg.push_samples(&chunk, &self.audio_state);
                hb_max_prob = hb_max_prob.max(self.audio_state.vad_prob());

                if hb_start.elapsed().as_secs() >= 8 {
                    let phase_lbl = self.ui.lock().phase.label();
                    info!(
                        "VAD_HB chunks={} zeros={} rms=[{:.5},{:.5}] max_prob={:.3} in_speech={} bot_spk={} muted={} task={} phase={}",
                        hb_chunks,
                        hb_zeros,
                        if hb_min_rms.is_finite() { hb_min_rms } else { 0.0 },
                        hb_max_rms,
                        hb_max_prob,
                        seg.is_in_speech(),
                        self.audio_state.bot_speaking.load(Ordering::Relaxed),
                        self.audio_state.mic_muted.load(Ordering::Relaxed),
                        self.task_running.load(Ordering::Relaxed),
                        phase_lbl
                    );
                    hb_start = std::time::Instant::now();
                    hb_chunks = 0;
                    hb_zeros = 0;
                    hb_min_rms = f32::INFINITY;
                    hb_max_rms = 0.0;
                    hb_max_prob = 0.0;
                }
                for ev in events {
                    match ev {
                        VadEvent::SpeechStart => {
                            // Instant voice barge-in whenever assistant is speaking, thinking, or running tools!
                            if self.audio_state.bot_speaking.load(Ordering::Acquire)
                                || self.task_running.load(Ordering::Acquire)
                            {
                                info!("检测到语音打断 (Barge-In), 立即切断播报");
                                self.interrupt_current(false, true);
                            }
                            self.set_phase(AssistantPhase::UserSpeaking);
                        }
                        VadEvent::SpeechCancelled => {
                            if matches!(self.ui.lock().phase, AssistantPhase::UserSpeaking) {
                                self.set_phase(AssistantPhase::Listening);
                            }
                        }
                        VadEvent::SpeechEnd(utterance) => {
                            self.latency.begin("voice");
                            self.set_phase(AssistantPhase::Recognizing);

                            let transcribed = if let Some(ref mimo) = mimo_asr {
                                match mimo.transcribe(&utterance).await {
                                    Ok(t) if !t.trim().is_empty() => Ok(t),
                                    Ok(_) => Ok(String::new()),
                                    Err(e) => {
                                        warn!("MiMo ASR 失败({e}), 自动回退本地 SenseVoice ONNX");
                                        if let Some(ref local) = stt_local {
                                            let stt_c = local.clone();
                                            let utt = utterance.clone();
                                            tokio::task::spawn_blocking(move || {
                                                stt_c.transcribe(&utt)
                                            })
                                            .await
                                            .unwrap_or_else(|je| Err(anyhow::anyhow!("{je}")))
                                        } else {
                                            Err(e)
                                        }
                                    }
                                }
                            } else if let Some(ref local) = stt_local {
                                let stt_c = local.clone();
                                tokio::task::spawn_blocking(move || stt_c.transcribe(&utterance))
                                    .await
                                    .unwrap_or_else(|je| Err(anyhow::anyhow!("{je}")))
                            } else {
                                Ok(String::new())
                            };

                            match transcribed {
                                Ok(text) if !text.trim().is_empty() => {
                                    self.latency.mark("transcript");
                                    info!("STT 识别: {}", text);
                                    let _ = speech_tx.send(text);
                                }
                                Ok(_) => {
                                    info!("STT 识别为空, 恢复聆听");
                                    self.set_phase(AssistantPhase::Listening);
                                }
                                Err(e) => {
                                    warn!("STT 识别出错: {}", e);
                                    self.set_phase(AssistantPhase::Listening);
                                }
                            }
                        }
                    }
                }
            }

            // Signal old capture thread to drop its WASAPI Stream before re-opening
            let _ = stop_tx.send(());
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        }
    }

    fn dispatch_user_input(self: &Arc<Self>, text: String, source: &'static str) {
        // Only mark latency interrupted for typed interrupts; for voice turns keep the live
        // turn timer started at SpeechEnd so STT/first_text/first_audio telemetry stays intact!
        let gen = self.interrupt_current(false, source == "typed");
        self.log("你", &text);
        if source == "typed" {
            self.latency.begin("typed");
        }
        self.task_running.store(true, Ordering::Release);

        // Theory lecture direct bypass (101~105): deterministic zero-hallucination lecture streaming,
        // cleanly interruptible by voice barge-in or Esc!
        if let Some(n) = theory_speak::parse_theory_cmd(&text) {
            let segments = theory_speak::build_lecture_segments(&self.cfg.lessons_dir, n);
            if !segments.is_empty() {
                let eng = self.clone();
                let handle = tokio::spawn(async move {
                    eng.clone().run_theory_bypass(n, segments, gen).await;
                    if eng.audio_state.current_gen() == gen {
                        eng.task_running.store(false, Ordering::Release);
                    }
                });
                *self.active_task.lock() = Some(handle);
                return;
            }
        }

        let eng = self.clone();
        let handle = tokio::spawn(async move {
            eng.clone().handle_llm_turn(&text, gen, false).await;
            if eng.audio_state.current_gen() == gen {
                eng.task_running.store(false, Ordering::Release);
                eng.set_phase(AssistantPhase::Listening);
            }
        });
        *self.active_task.lock() = Some(handle);
    }

    async fn run_theory_bypass(self: Arc<Self>, n: i32, segments: Vec<String>, gen: u64) {
        self.log("系统", &format!("开始第{n}课(理论课直讲模式,随时开口或按 Esc 可打断提问)"));
        self.set_phase(AssistantPhase::Speaking);

        let (tx, rx) = mpsc::channel::<String>(8);
        let state_c = self.audio_state.clone();
        let feeder = tokio::spawn(async move {
            for seg in segments {
                if state_c.current_gen() != gen {
                    break;
                }
                if tx.send(seg).await.is_err() {
                    break;
                }
                // Slight natural breathing pause between paragraphs + rate-limit kindness
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        });

        let player_opt = self.player.lock().clone();
        if let Some(player) = player_opt {
            let ui_c = self.ui.clone();
            let guard_c = self.lessons.guard.clone();
            self.tts
                .speak_clauses(
                    rx,
                    &player,
                    &self.audio_state,
                    &self.latency,
                    gen,
                    move |spoken| {
                        ui_c.lock().push_log("助教", spoken);
                        guard_c.add_spoken(spoken);
                    },
                )
                .await;
            player.wait_drained(gen).await;
        } else {
            let mut rx = rx;
            while let Some(seg) = rx.recv().await {
                self.log("助教", &seg);
            }
        }
        feeder.abort();

        if self.audio_state.current_gen() == gen {
            self.lessons
                .record_finished(n, "理论课已讲授(程序直接播讲)");
            self.refresh_progress_ui();
            self.log(
                "系统",
                &format!("第{n}课讲完了。有不懂的直接问,也可以选下一课。"),
            );
            self.set_phase(AssistantPhase::Listening);
        }
    }

    async fn handle_llm_turn(self: Arc<Self>, user_text: &str, gen: u64, is_greeting: bool) {
        self.set_phase(AssistantPhase::Thinking);

        let all_tools = self.build_tools();
        {
            let mut ctx = self.context.lock().await;
            // Attach any pending MAIN_VISION screenshots before user message
            for img_msg in self.vision.take_pending_messages() {
                ctx.push_raw_message(img_msg);
            }
            ctx.push_user_text(user_text);
            ctx.compact_if_needed();
        }

        // Up to 12 rounds per user utterance; final round withholds tools to guarantee a spoken reply
        const MAX_ROUNDS: usize = 12;
        for round in 0..MAX_ROUNDS {
            if self.audio_state.current_gen() != gen {
                return;
            }
            let msgs = { self.context.lock().await.messages().to_vec() };

            // Set up concurrent streaming chunker -> pipelined TTS speaker!
            let (delta_tx, mut delta_rx) = mpsc::channel::<StreamDelta>(64);
            let (clause_tx, clause_rx) = mpsc::channel::<String>(16);

            let agg_mode = self.cfg.tts_aggregation;
            let latency_c = self.latency.clone();
            let ui_c = self.ui.clone();
            let state_c = self.audio_state.clone();
            let chunker_task = AbortOnDrop::new(tokio::spawn(async move {
                let mut chunker = StreamingChunker::new(agg_mode);
                let mut first = true;
                while let Some(StreamDelta::Text(piece)) = delta_rx.recv().await {
                    if state_c.current_gen() != gen {
                        break;
                    }
                    if first {
                        first = false;
                        latency_c.mark("first_text");
                        if state_c.current_gen() == gen {
                            ui_c.lock().phase = AssistantPhase::Speaking;
                        }
                    }
                    for clause in chunker.push(&piece) {
                        if clause_tx.send(clause).await.is_err() {
                            break;
                        }
                    }
                }
                if state_c.current_gen() == gen {
                    if let Some(rest) = chunker.flush() {
                        let _ = clause_tx.send(rest).await;
                    }
                }
            }));

            let player_opt = self.player.lock().clone();
            let tts_c = self.tts.clone();
            let audio_state_c = self.audio_state.clone();
            let latency_tts = self.latency.clone();
            let ui_tts = self.ui.clone();
            let guard_tts = self.lessons.guard.clone();
            let first_bubble = Arc::new(std::sync::atomic::AtomicBool::new(round == 0));

            let speaker_task = AbortOnDrop::new(tokio::spawn(async move {
                if let Some(player) = player_opt {
                    let fb = first_bubble.clone();
                    tts_c
                        .speak_clauses(
                            clause_rx,
                            &player,
                            &audio_state_c,
                            &latency_tts,
                            gen,
                            move |spoken| {
                                if fb.swap(false, Ordering::AcqRel) {
                                    ui_tts.lock().push_assistant_new_turn(spoken);
                                } else {
                                    ui_tts.lock().push_log("助教", spoken);
                                }
                                guard_tts.add_spoken(spoken);
                            },
                        )
                        .await;
                    player.wait_drained(gen).await;
                } else {
                    let mut rx = clause_rx;
                    while let Some(spoken) = rx.recv().await {
                        ui_tts.lock().push_log("助教", &spoken);
                        guard_tts.add_spoken(&spoken);
                    }
                }
            }));

            let tools_slice: &[Value] = if is_greeting || round + 1 == MAX_ROUNDS {
                &[]
            } else {
                &all_tools
            };
            info!(
                "LLM 请求开始: round={} msgs={} tools={}",
                round,
                msgs.len(),
                tools_slice.len()
            );
            let turn_res = self
                .llm
                .stream_completion(&msgs, tools_slice, Some(&delta_tx))
                .await;
            drop(delta_tx); // Close delta stream so chunker flushes trailing text!

            let turn = match turn_res {
                Ok(t) => {
                    info!(
                        "LLM 返回: round={} text_chars={} tool_calls={}",
                        round,
                        t.text.chars().count(),
                        t.tool_calls.len()
                    );
                    t
                }
                Err(e) => {
                    drop(chunker_task);
                    drop(speaker_task);
                    error!("LLM 请求失败: {}", e);
                    self.log("系统", &format!("回答失败: {e}"));
                    return;
                }
            };

            // Persist assistant turn right after LLM finishes (before waiting for audio drain),
            // so even if the user voice-interrupts mid-playback, conversation history stays valid!
            if self.audio_state.current_gen() == gen {
                let mut ctx = self.context.lock().await;
                ctx.push_assistant(&turn.text, &turn.tool_calls);
            }

            chunker_task.wait().await;
            speaker_task.wait().await;
            info!("LLM 回合播报完毕: round={} tool_calls={}", round, turn.tool_calls.len());

            if self.audio_state.current_gen() != gen {
                return;
            }

            if turn.tool_calls.is_empty() {
                break;
            }

            // Execute each tool call and feed results back to LLM
            for tc in &turn.tool_calls {
                if self.audio_state.current_gen() != gen {
                    return;
                }
                let args: Value =
                    serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                let status = tool_status_label(&tc.name);
                info!("工具开始: {} args={}", tc.name, tc.arguments);
                self.set_phase(AssistantPhase::ToolRunning(status.to_string()));
                self.log("工具", &format!("{status} ({})", tc.name));
                self.latency.tool_start(&tc.id);

                let result = self.execute_tool(&tc.name, &args).await;

                self.latency.tool_finish(&tc.id);
                info!("工具完成: {}", tc.name);
                self.ui.lock().zemax_connected = self.zemax.is_connected();

                let mut ctx = self.context.lock().await;
                ctx.push_tool_result(&tc.id, &result);
            }
            self.set_phase(AssistantPhase::Thinking);
        }
    }

    fn build_tools(&self) -> Vec<Value> {
        let mut tools = ZemaxManager::tool_schemas(self.cfg.zemax_enabled);
        tools.extend(LessonManager::tool_schemas());
        tools.extend(KnowledgeBase::tool_schemas());
        tools
    }

    async fn execute_tool(&self, name: &str, args: &Value) -> Value {
        match name {
            // Lessons (4 tools)
            "read_lesson" => self.lessons.tool_read_lesson(args),
            "finish_lesson" => {
                let r = self.lessons.tool_finish_lesson(args);
                self.refresh_progress_ui();
                r
            }
            "save_step" => {
                let r = self.lessons.tool_save_step(args);
                self.refresh_progress_ui();
                r
            }
            "write_report" => self.lessons.tool_write_report(),

            // Knowledge Base (3 tools)
            "learn_file" => {
                let path = args["path"].as_str().unwrap_or("");
                self.knowledge.learn(path).await
            }
            "list_knowledge" => self.knowledge.list_knowledge().await,
            "ask_knowledge" => {
                self.knowledge.scan_inbox().await;
                let q = args["question"].as_str().unwrap_or("");
                let top = args["top"].as_u64().unwrap_or(3) as usize;
                self.knowledge.query(q, top).await
            }

            // Zemax & Screen/UIA (15 tools)
            _ => self.zemax.dispatch_tool(name, args).await,
        }
    }

    fn spawn_learn_files(self: &Arc<Self>, files: Vec<PathBuf>) {
        let eng = self.clone();
        tokio::spawn(async move {
            for p in files {
                let fname = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("文件")
                    .to_string();
                eng.log("系统", &format!("正在学习《{fname}》…"));
                let r = eng.knowledge.learn(&p.display().to_string()).await;
                if r["ok"].as_bool() == Some(true) {
                    let name = r["学了"]
                        .as_str()
                        .or_else(|| r["已学过"].as_str())
                        .unwrap_or(&fname);
                    eng.log(
                        "系统",
                        &format!(
                            "已学习《{name}》({} 字 / {} 块, {}), 现在可以直接问我里面的内容。",
                            r["字数"],
                            r["知识块"],
                            r["向量"].as_str().unwrap_or("已索引")
                        ),
                    );
                } else {
                    eng.log(
                        "系统",
                        &format!(
                            "资料学习失败: {}",
                            r["error"].as_str().unwrap_or("未知错误")
                        ),
                    );
                }
            }
        });
    }
}

fn tool_status_label(name: &str) -> &'static str {
    match name {
        "read_lde" => "正在读取镜头数据(LDE)…",
        "read_analysis" => "正在跑点列图/光扇/焦距分析…",
        "read_mtf" => "正在跑 MTF 衍射分析…",
        "read_color" => "正在跑色差分析…",
        "read_aberration" => "正在读赛德尔系数和场曲畸变…",
        "read_merit" => "正在读取评价函数…",
        "run_analysis" => "正在运行 OpticStudio 分析…",
        "open_analysis" => "正在 OpticStudio 中打开分析窗口…",
        "close_analysis" => "正在关闭 OpticStudio 分析窗口…",
        "edit_zemax" => "正在修改镜头(已自动备份)…",
        "restore_lens" => "正在恢复备份镜头…",
        "run_optimize" => "正在执行本地优化…",
        "scan_param" => "正在批量扫描参数…",
        "quick_focus" => "正在自动对焦…",
        "point_at" => "正在用小幽灵定位界面元素…",
        "read_screen" => "正在 WinRT OCR 读屏…",
        "look_screen" => "正在视觉看图…",
        "read_lesson" => "正在加载课件与学习档案…",
        "finish_lesson" => "正在记录验收进度…",
        "save_step" => "正在保存教学断点…",
        "write_report" => "正在生成学习报告…",
        "learn_file" => "正在索引资料…",
        "list_knowledge" => "正在查看资料库与收件箱…",
        "ask_knowledge" => "正在检索光学知识库…",
        _ => "正在调用工具…",
    }
}
