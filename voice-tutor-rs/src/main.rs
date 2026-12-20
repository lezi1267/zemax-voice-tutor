mod audio;
mod config;
mod knowledge;
mod latency;
mod lessons;
mod llm;
mod pipeline;
mod text_clean;
mod tts;
mod ui;
mod zemax;

use anyhow::Result;
use std::path::PathBuf;
use std::time::Instant;
use tracing::info;

use crate::config::AppConfig;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let is_cli_tool = args.get(1).map(|s| s.starts_with("--") || s == "-h").unwrap_or(false);

    disable_console_quick_edit();
    init_logging(!is_cli_tool);
    install_panic_hook();

    zemax::win32_fix::set_dpi_aware();

    if let Some(flag) = args.get(1).map(|s| s.as_str()) {
        match flag {
            "--self-check" => return run_self_check(),
            "--bench-stt" => {
                let cfg = AppConfig::load()?;
                let wav = args
                    .get(2)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| cfg.model_cache_dir.join("zh.wav"));
                return run_bench_stt(&wav);
            }
            "--bench-kb" => {
                let q = args
                    .get(2)
                    .map(|s| s.as_str())
                    .unwrap_or("为什么双胶合透镜能消色差");
                return run_bench_kb(q);
            }
            "--bench-ocr" => return run_bench_ocr(),
            "--bench-mic" => return run_bench_mic(),
            "--preview-ui" => return run_preview_ui(&args[2..]),
            "--help" | "-h" => {
                println!(
                    "voice-tutor-rs — Zemax OpticStudio 全双工语音助教 (Rust 版)\n\
                     用法:\n\
                       voice-tutor-rs                 启动桌面语音助教界面\n\
                       voice-tutor-rs --self-check    运行离线全链路自检\n\
                       voice-tutor-rs --preview-ui    离线界面预览模式（演示样例，不连麦/不调 API）\n\
                       voice-tutor-rs --bench-stt [wav] 基准测试本地 SenseVoice ONNX 识别\n\
                       voice-tutor-rs --bench-kb [q]  基准测试混合知识库检索\n\
                       voice-tutor-rs --bench-ocr     基准测试 Win32 截屏 + WinRT OCR"
                );
                return Ok(());
            }
            _ => {}
        }
    }

    // Single-instance guard so double-clicking never launches two competing mic/Zemax instances
    let _single_instance = acquire_single_instance_mutex();

    let cfg = AppConfig::load()?;
    info!(
        "voice-tutor-rs 启动: backend={} tts={} zemax={} data={}",
        cfg.backend_summary(),
        cfg.tts_summary(),
        cfg.zemax_enabled,
        cfg.data_dir.display()
    );

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("vt-async")
        .build()?;
    let rt_handle = rt.handle().clone();

    let (ui_state, cmd_tx) = pipeline::VoiceTutorEngine::start(cfg, &rt_handle);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Zemax 光学助教 · voice-tutor-rs")
            .with_icon(std::sync::Arc::new(ui::build_app_icon()))
            .with_decorations(false)
            .with_inner_size([512.0, 728.0])
            .with_min_inner_size([440.0, 520.0])
            .with_position([28.0, 68.0])
            .with_always_on_top()
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        "voice-tutor-rs",
        options,
        Box::new(move |cc| {
            Ok(Box::new(ui::VoiceTutorApp::new(
                cc,
                ui_state,
                cmd_tx,
                Some(rt_handle),
                false,
                false,
                None,
            )))
        }),
    )
    .map_err(|e| anyhow::anyhow!("eframe 启动失败: {e}"))?;

    drop(rt);
    Ok(())
}

fn run_preview_ui(extra_args: &[String]) -> Result<()> {
    let mut empty = false;
    let mut show_lessons = false;
    let mut shot_path: Option<PathBuf> = None;

    let mut i = 0;
    while i < extra_args.len() {
        match extra_args[i].as_str() {
            "empty" => empty = true,
            "lessons" => show_lessons = true,
            "--shot" => {
                if let Some(p) = extra_args.get(i + 1) {
                    shot_path = Some(PathBuf::from(p));
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }

    let ui_state = std::sync::Arc::new(parking_lot::Mutex::new(ui::build_preview_state(empty)));
    let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Zemax 光学助教 · Preview")
            .with_icon(std::sync::Arc::new(ui::build_app_icon()))
            .with_decorations(false)
            .with_inner_size([512.0, 736.0])
            .with_min_inner_size([440.0, 520.0])
            .with_position([120.0, 64.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        "voice-tutor-rs-preview",
        options,
        Box::new(move |cc| {
            Ok(Box::new(ui::VoiceTutorApp::new(
                cc,
                ui_state,
                cmd_tx,
                None,
                true,
                show_lessons,
                shot_path,
            )))
        }),
    )
    .map_err(|e| anyhow::anyhow!("preview 启动失败: {e}"))?;
    Ok(())
}

#[cfg(windows)]
fn disable_console_quick_edit() {
    use windows::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleMode, CONSOLE_MODE, ENABLE_EXTENDED_FLAGS,
        ENABLE_QUICK_EDIT_MODE, STD_INPUT_HANDLE,
    };
    unsafe {
        if let Ok(h) = GetStdHandle(STD_INPUT_HANDLE) {
            let mut mode = CONSOLE_MODE(0);
            if GetConsoleMode(h, &mut mode).is_ok() {
                // Disable QuickEdit so clicking the console window can NEVER freeze stdout/logging!
                let new_mode = CONSOLE_MODE(
                    (mode.0 & !ENABLE_QUICK_EDIT_MODE.0) | ENABLE_EXTENDED_FLAGS.0,
                );
                let _ = SetConsoleMode(h, new_mode);
            }
        }
    }
}

#[cfg(not(windows))]
fn disable_console_quick_edit() {}

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("PANIC 发生: {}", info);
        prev(info);
    }));
}

/// Tee tracing logs to both console and (in GUI mode) a local `voice-tutor-rs.log` next to the exe
/// so runtime diagnostics are always inspectable without CLI commands overwriting GUI logs.
fn init_logging(write_file: bool) {
    use std::io::{self, Write};
    use std::sync::{Arc, Mutex};

    struct TeeWriter {
        file: Arc<Mutex<Option<std::fs::File>>>,
    }

    impl Write for TeeWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let _ = io::stdout().write_all(buf);
            if let Ok(mut guard) = self.file.lock() {
                if let Some(ref mut f) = *guard {
                    let _ = f.write_all(buf);
                    let _ = f.flush();
                }
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            let _ = io::stdout().flush();
            if let Ok(mut guard) = self.file.lock() {
                if let Some(ref mut f) = *guard {
                    let _ = f.flush();
                }
            }
            Ok(())
        }
    }

    let file = if write_file {
        let log_path = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("voice-tutor-rs.log")))
            .unwrap_or_else(|| PathBuf::from("voice-tutor-rs.log"));
        std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_path)
            .ok()
    } else {
        None
    };
    let shared_file = Arc::new(Mutex::new(file));

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_ansi(false)
        .with_target(false)
        .with_writer(move || TeeWriter {
            file: shared_file.clone(),
        })
        .init();
}

#[cfg(windows)]
fn acquire_single_instance_mutex() -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::core::w;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;

    unsafe {
        if let Ok(h) = CreateMutexW(None, false, w!(r"Local\ZemaxVoiceTutorRustSingleInstance")) {
            if GetLastError() == ERROR_ALREADY_EXISTS {
                eprintln!("voice-tutor-rs 已在运行中(为避免抢占麦克风与 Zemax 连接位,本次启动退出)。");
                std::process::exit(0);
            }
            return Some(h);
        }
    }
    None
}

#[cfg(not(windows))]
fn acquire_single_instance_mutex() -> Option<()> {
    None
}

fn run_bench_stt(wav: &PathBuf) -> Result<()> {
    let cfg = AppConfig::load()?;
    let t0 = Instant::now();
    let stt = audio::stt::SenseVoiceStt::load(
        &cfg.sensevoice_model_path(),
        &cfg.sensevoice_tokens_path(),
        cfg.ort_dll_path().as_deref(),
        &cfg.stt_language,
    )?;
    let load_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let text1 = stt.transcribe_wav(wav)?;
    let run1_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let t2 = Instant::now();
    let text2 = stt.transcribe_wav(wav)?;
    let run2_ms = t2.elapsed().as_secs_f64() * 1000.0;

    println!(
        "STT_BENCH wav={} load_ms={:.1} run1_ms={:.1} run2_ms={:.1} text=\"{}\"",
        wav.display(),
        load_ms,
        run1_ms,
        run2_ms,
        if text2.is_empty() { text1 } else { text2 }
    );
    Ok(())
}

fn run_bench_kb(query: &str) -> Result<()> {
    let cfg = AppConfig::load()?;
    let rt = tokio::runtime::Runtime::new()?;
    let vision = llm::vision::VisionClient::new(&cfg);
    let kb = knowledge::KnowledgeBase::new_offline(cfg.knowledge_dir.clone(), vision);

    let t0 = Instant::now();
    let r1 = rt.block_on(kb.query(query, 3));
    let cold_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let r2 = rt.block_on(kb.query(query, 3));
    let warm_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let top_src = r2["命中"][0]["来源"].as_str().unwrap_or("(无)");
    let top_score = r2["命中"][0]["相关度"].as_f64().unwrap_or(0.0);
    println!(
        "KB_BENCH cold_ms={:.2} warm_ms={:.2} top_src=\"{}\" score={:.2} hits={}",
        cold_ms,
        warm_ms,
        top_src,
        top_score,
        r1["命中"].as_array().map(|a| a.len()).unwrap_or(0)
    );
    Ok(())
}

fn run_bench_ocr() -> Result<()> {
    let t0 = Instant::now();
    let grab = zemax::screen::grab_all_screens()?;
    let grab_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let lines = zemax::ocr::ocr_image(&grab.image)?;
    let ocr_ms = t1.elapsed().as_secs_f64() * 1000.0;

    println!(
        "OCR_BENCH size={}x{} origin=({},{}) grab_ms={:.1} ocr_ms={:.1} lines={}",
        grab.image.width(),
        grab.image.height(),
        grab.origin_x,
        grab.origin_y,
        grab_ms,
        ocr_ms,
        lines.len()
    );
    Ok(())
}

fn run_bench_mic() -> Result<()> {
    let cfg = AppConfig::load()?;
    let devs = audio::capture::MicCapture::list_input_devices();
    println!("INPUT_DEVICES({}): {:?}", devs.len(), devs);

    let state = audio::AudioState::new(cfg.echo_guard, cfg.tts_speed);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<f32>>(64);
    let broken = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cap = audio::capture::MicCapture::start(&cfg.audio_in_device, state.clone(), tx, broken)?;
    println!(
        "DEFAULT_MIC=\"{}\" sample_rate={}Hz vad_min_volume={} vad_confidence={}",
        cap.device_name, cap.sample_rate, cfg.vad_min_volume, cfg.vad_confidence
    );

    let mut vad = cfg
        .silero_vad_path()
        .and_then(|p| audio::vad::SileroVad::load(&p, cfg.ort_dll_path().as_deref()).ok());

    let rt = tokio::runtime::Runtime::new()?;
    let (chunks, samples, min_rms, max_rms, max_vad) = rt.block_on(async {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(1600);
        let mut pending = Vec::<f32>::new();
        let mut chunks = 0usize;
        let mut total_samples = 0usize;
        let mut min_rms = f32::INFINITY;
        let mut max_rms = 0.0f32;
        let mut max_vad = 0.0f32;

        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(std::time::Duration::from_millis(250), rx.recv()).await {
                Ok(Some(pcm)) => {
                    chunks += 1;
                    total_samples += pcm.len();
                    let r = audio::rms_f32(&pcm);
                    min_rms = min_rms.min(r);
                    max_rms = max_rms.max(r);
                    pending.extend_from_slice(&pcm);
                    while pending.len() >= 512 {
                        let frame: Vec<f32> = pending.drain(..512).collect();
                        if let Some(ref mut v) = vad {
                            if let Ok(p) = v.infer_chunk(&frame) {
                                max_vad = max_vad.max(p);
                            }
                        }
                    }
                }
                _ => break,
            }
        }
        (
            chunks,
            total_samples,
            if min_rms.is_finite() { min_rms } else { 0.0 },
            max_rms,
            max_vad,
        )
    });

    println!(
        "MIC_BENCH chunks={} samples_16k={} min_rms={:.5} max_rms={:.5} max_vad={:.4}",
        chunks, samples, min_rms, max_rms, max_vad
    );
    Ok(())
}

fn run_self_check() -> Result<()> {
    let t_all = Instant::now();
    let cfg = AppConfig::load()?;
    println!("[1/6] Config OK: backend={} tts={} zemax={} shared={}",
        cfg.backend_summary(), cfg.tts_summary(), cfg.zemax_enabled, cfg.shared_dir.display());

    // 2. Silero VAD
    let vad_path = cfg
        .silero_vad_path()
        .ok_or_else(|| anyhow::anyhow!("silero_vad.onnx 未找到"))?;
    let mut vad = audio::vad::SileroVad::load(&vad_path, cfg.ort_dll_path().as_deref())?;
    let silence_prob = vad.infer_chunk(&[0.0f32; 512])?;
    println!("[2/6] Silero VAD ONNX OK: silence_prob={:.4}", silence_prob);

    // 3. SenseVoice ONNX
    let wav = cfg.model_cache_dir.join("zh.wav");
    run_bench_stt(&wav)?;
    println!("[3/6] SenseVoice INT8 ONNX OK");

    // 4. Lessons & Theory Bypass
    let lm = lessons::LessonManager::new(cfg.lessons_dir.clone(), cfg.progress_path.clone());
    let avail = lm.list_available_lessons();
    let segs_101 = lessons::theory_speak::build_lecture_segments(&cfg.lessons_dir, 101);
    println!(
        "[4/6] Lessons OK: {} 门课, 第101课播讲段={} 段, 断点/进度={:?}",
        avail.len(),
        segs_101.len(),
        lm.load_progress().done
    );

    // 5. Knowledge Base on real data/knowledge/*.json
    run_bench_kb("双胶合消色差阿贝数")?;
    println!("[5/6] KnowledgeBase OK");

    // 6. Win32 + OCR + Bridge check
    run_bench_ocr()?;
    let bridge_ok = cfg.bridge_exe.is_file();
    let zemax_running = zemax::win32_fix::is_opticstudio_running();
    println!(
        "[6/6] Win32/OCR/Bridge OK: bridge_exists={} opticstudio_running={} total_ms={:.1}",
        bridge_ok,
        zemax_running,
        t_all.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}
