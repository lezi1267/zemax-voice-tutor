pub mod icons;
pub mod theme;

use eframe::egui::{self, Color32, CornerRadius, Id, Pos2, Rect, Sense, Stroke, Vec2};
use parking_lot::Mutex;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

use crate::audio::AudioState;
use crate::latency::LatencySnapshot;
use crate::lessons::LessonSummary;
use crate::pipeline::{AssistantPhase, ChatEntry, UiCommand, UiState};
use theme::Palette;

pub use theme::build_app_icon;

pub struct VoiceTutorApp {
    ui_state: Arc<Mutex<UiState>>,
    cmd_tx: mpsc::UnboundedSender<UiCommand>,
    rt_handle: Option<tokio::runtime::Handle>,
    input_text: String,
    always_on_top: bool,
    show_lessons: bool,
    last_msg_count: usize,
    shutdown_sent: bool,
    dwm_applied: bool,
    preview_mode: bool,
    auto_shot_path: Option<std::path::PathBuf>,
    frame_count: u32,
    shot_requested: bool,
    /// Smoothed 7-bar acoustic meter levels (0.0..1.0)
    meter_bars: [f32; 7],
    /// Index + expiry time of the message whose copy button was just clicked
    copied_feedback: Option<(usize, Instant)>,
    start_instant: Instant,
}

impl VoiceTutorApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        ui_state: Arc<Mutex<UiState>>,
        cmd_tx: mpsc::UnboundedSender<UiCommand>,
        rt_handle: Option<tokio::runtime::Handle>,
        preview_mode: bool,
        show_lessons_initially: bool,
        auto_shot_path: Option<std::path::PathBuf>,
    ) -> Self {
        theme::install_fonts(&cc.egui_ctx);
        theme::apply_optics_theme(&cc.egui_ctx);
        Self {
            ui_state,
            cmd_tx,
            rt_handle,
            input_text: String::new(),
            always_on_top: !preview_mode,
            show_lessons: show_lessons_initially,
            last_msg_count: 0,
            shutdown_sent: false,
            dwm_applied: false,
            preview_mode,
            auto_shot_path,
            frame_count: 0,
            shot_requested: false,
            meter_bars: [0.14; 7],
            copied_feedback: None,
            start_instant: Instant::now(),
        }
    }

    fn send_current_input(&mut self) {
        let trimmed = self.input_text.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.input_text.clear();
        let _ = self.cmd_tx.send(UiCommand::SendText(trimmed));
    }

    fn send_quick_prompt(&mut self, text: &str) {
        let _ = self.cmd_tx.send(UiCommand::SendText(text.to_string()));
    }

    fn update_acoustic_meter(&mut self, mic_rms: f32, vad_prob: f32, bot_speaking: bool, muted: bool) {
        let t = self.start_instant.elapsed().as_secs_f32();
        let env = if self.preview_mode {
            0.52 + 0.24 * (t * 2.4).sin().abs()
        } else if muted {
            0.05
        } else if bot_speaking {
            0.46 + 0.30 * (t * 4.5).sin().abs()
        } else {
            let scaled = (mic_rms * 28.0).clamp(0.0, 1.0).sqrt();
            scaled.max(if vad_prob > 0.50 { 0.38 } else { 0.08 })
        };

        // Symmetric bell profile so center bars respond stronger like a precision audio gauge
        const WEIGHTS: [f32; 7] = [0.46, 0.72, 0.92, 1.0, 0.92, 0.72, 0.46];
        for (i, bar) in self.meter_bars.iter_mut().enumerate() {
            let ripple = if muted {
                0.0
            } else {
                let phase_shift = i as f32 * 0.85;
                ((t * 6.2 + phase_shift).sin() * 0.5 + 0.5) * 0.34
            };
            let target = (env * WEIGHTS[i] * (0.72 + ripple)).clamp(0.10, 1.0);
            // Fast attack, smooth exponential release
            let alpha = if target > *bar { 0.48 } else { 0.18 };
            *bar += (target - *bar) * alpha;
        }
    }

    fn handle_frameless_resize(&self, ctx: &egui::Context) {
        let screen = ctx.screen_rect();
        let border = 6.0;
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
            return;
        };

        // Never hijack top-right window control buttons
        if pos.y < screen.top() + 38.0 && pos.x > screen.right() - 96.0 {
            return;
        }

        let left = pos.x <= screen.left() + border;
        let right = pos.x >= screen.right() - border;
        let top = pos.y <= screen.top() + border;
        let bottom = pos.y >= screen.bottom() - border;

        let dir = match (left, right, top, bottom) {
            (true, _, true, _) => Some((egui::ResizeDirection::NorthWest, egui::CursorIcon::ResizeNwSe)),
            (_, true, true, _) => Some((egui::ResizeDirection::NorthEast, egui::CursorIcon::ResizeNeSw)),
            (true, _, _, true) => Some((egui::ResizeDirection::SouthWest, egui::CursorIcon::ResizeNeSw)),
            (_, true, _, true) => Some((egui::ResizeDirection::SouthEast, egui::CursorIcon::ResizeNwSe)),
            (true, _, _, _) => Some((egui::ResizeDirection::West, egui::CursorIcon::ResizeHorizontal)),
            (_, true, _, _) => Some((egui::ResizeDirection::East, egui::CursorIcon::ResizeHorizontal)),
            (_, _, true, _) => Some((egui::ResizeDirection::North, egui::CursorIcon::ResizeVertical)),
            (_, _, _, true) => Some((egui::ResizeDirection::South, egui::CursorIcon::ResizeVertical)),
            _ => None,
        };

        if let Some((resize_dir, cursor)) = dir {
            ctx.set_cursor_icon(cursor);
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(resize_dir));
            }
        }
    }
}

impl eframe::App for VoiceTutorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.dwm_applied {
            theme::apply_win32_dwm_chrome();
            self.dwm_applied = true;
        }
        self.frame_count = self.frame_count.saturating_add(1);

        // Optional deterministic screenshot capture for `--preview-ui --shot <png>`
        if let Some(out_path) = self.auto_shot_path.clone() {
            let captured = ctx.input(|i| {
                i.events.iter().find_map(|ev| match ev {
                    egui::Event::Screenshot { image, .. } => Some(image.clone()),
                    _ => None,
                })
            });
            if let Some(color_img) = captured {
                let w = color_img.size[0] as u32;
                let h = color_img.size[1] as u32;
                let mut raw = Vec::with_capacity((w * h * 4) as usize);
                for px in &color_img.pixels {
                    raw.extend_from_slice(&px.to_srgba_unmultiplied());
                }
                if let Some(buf) = image::RgbaImage::from_raw(w, h, raw) {
                    if let Some(parent) = out_path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let _ = buf.save(&out_path);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            if !self.shot_requested && self.frame_count >= 5 {
                self.shot_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
            }
        }

        // Smooth 30fps live meter, pulse, and streaming updates
        ctx.request_repaint_after(Duration::from_millis(33));

        // Frameless 8-direction resize handles
        self.handle_frameless_resize(ctx);

        // Esc anywhere interrupts assistant speech immediately
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            let _ = self.cmd_tx.send(UiCommand::Interrupt);
        }

        // Native drag-and-drop file ingestion
        let dropped_paths: Vec<_> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped_paths.is_empty() {
            let _ = self.cmd_tx.send(UiCommand::LearnFiles(dropped_paths));
        }
        let hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());

        // Clear expired copy feedback
        if let Some((_, expires)) = self.copied_feedback {
            if Instant::now() >= expires {
                self.copied_feedback = None;
            }
        }

        // Snapshot minimal UI state without holding mutex during paint
        let (
            phase,
            zemax_enabled,
            zemax_connected,
            backend_label,
            stt_label,
            tts_label,
            stt_ready,
            mic_name,
            speaker_name,
            mic_rms,
            vad_prob,
            mic_muted,
            echo_guard,
            tts_speed,
            bot_speaking,
            latency,
            lessons_list,
            current_lesson,
            done_lessons,
            messages,
        ) = {
            let g = self.ui_state.lock();
            (
                g.phase.clone(),
                g.zemax_enabled,
                g.zemax_connected,
                g.backend_label.clone(),
                g.stt_label.clone(),
                g.tts_label.clone(),
                g.stt_ready,
                g.mic_name.clone(),
                g.speaker_name.clone(),
                g.audio_state.mic_rms(),
                g.audio_state.vad_prob(),
                g.audio_state.mic_muted.load(Ordering::Relaxed),
                g.audio_state.echo_guard.load(Ordering::Relaxed),
                g.audio_state.tts_speed(),
                g.audio_state.bot_speaking.load(Ordering::Relaxed),
                g.latency.clone(),
                g.available_lessons.clone(),
                g.current_lesson,
                g.done_lessons.clone(),
                g.messages.clone(),
            )
        };

        self.update_acoustic_meter(mic_rms, vad_prob, bot_speaking, mic_muted);

        let pulse = (self.start_instant.elapsed().as_secs_f32() * 2.6).sin() * 0.5 + 0.5;
        let (phase_fg, phase_bg, phase_border) = match phase {
            AssistantPhase::Speaking => (
                Palette::LASER_GREEN,
                Palette::LASER_GREEN_TINT,
                Palette::LASER_GREEN_BORDER,
            ),
            AssistantPhase::Thinking | AssistantPhase::ToolRunning(_) => (
                Palette::SODIUM_AMBER,
                Palette::SODIUM_AMBER_TINT,
                Palette::SODIUM_AMBER_BORDER,
            ),
            AssistantPhase::Recognizing | AssistantPhase::UserSpeaking => (
                Palette::OPTICAL_BLUE,
                Palette::OPTICAL_BLUE_TINT,
                Palette::OPTICAL_BLUE_BORDER,
            ),
            AssistantPhase::Muted => (
                Palette::HENE_RED,
                Palette::HENE_RED_TINT,
                Palette::HENE_RED_BORDER,
            ),
            AssistantPhase::Loading => (
                Palette::TEXT_SECONDARY,
                Palette::ELEVATED,
                Palette::BORDER_STRONG,
            ),
            AssistantPhase::Listening => (
                Palette::LASER_GREEN,
                Palette::LASER_GREEN_TINT,
                Palette::LASER_GREEN_BORDER,
            ),
        };

        let is_busy = bot_speaking
            || matches!(
                phase,
                AssistantPhase::Speaking
                    | AssistantPhase::Thinking
                    | AssistantPhase::ToolRunning(_)
                    | AssistantPhase::Recognizing
            );

        // ─────────────────────────────────────────────────────────────────────
        // TOP HEADER: Custom Draggable Titlebar + Control/Telemetry Strip + Lesson Drawer
        // ─────────────────────────────────────────────────────────────────────
        egui::TopBottomPanel::top("header_shell")
            .max_height(380.0)
            .frame(egui::Frame::new().fill(Palette::SURFACE))
            .show(ctx, |ui| {
                // Row 1: Custom Precision Titlebar (draggable)
                let titlebar_height = 44.0;
                let (tb_rect, tb_resp) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), titlebar_height),
                    Sense::click_and_drag(),
                );
                // Paint subtle bottom separator under titlebar
                ui.painter().line_segment(
                    [
                        Pos2::new(tb_rect.left(), tb_rect.bottom()),
                        Pos2::new(tb_rect.right(), tb_rect.bottom()),
                    ],
                    Stroke::new(1.0_f32, Palette::BORDER),
                );

                // Inner content of titlebar
                let inner_tb = tb_rect.shrink2(Vec2::new(12.0, 0.0));
                let mut child_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(inner_tb)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );

                let mut clicked_titlebar_control = false;

                // Optical lens emblem
                let (emblem_rect, _) = child_ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                icons::draw_optical_emblem(child_ui.painter(), emblem_rect, phase_fg, pulse);

                child_ui.add_space(3.0);
                child_ui.label(
                    egui::RichText::new("Zemax 光学助教")
                        .strong()
                        .size(14.5)
                        .color(Palette::TEXT_PRIMARY),
                );
                child_ui.add_space(3.0);

                // Compact semantic phase pill
                let phase_txt = truncate_chars(&phase.label(), 13);
                egui::Frame::new()
                    .fill(phase_bg)
                    .stroke(Stroke::new(1.0_f32, phase_border))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(8, 2))
                    .show(&mut child_ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                            let glow_alpha = if matches!(
                                phase,
                                AssistantPhase::Listening
                                    | AssistantPhase::UserSpeaking
                                    | AssistantPhase::Speaking
                                    | AssistantPhase::Thinking
                                    | AssistantPhase::ToolRunning(_)
                            ) {
                                (45.0 + pulse * 65.0) as u8
                            } else {
                                0
                            };
                            if glow_alpha > 0 {
                                ui.painter().circle_filled(
                                    dot_r.center(),
                                    4.2,
                                    Color32::from_rgba_unmultiplied(
                                        phase_fg.r(),
                                        phase_fg.g(),
                                        phase_fg.b(),
                                        glow_alpha,
                                    ),
                                );
                            }
                            ui.painter().circle_filled(dot_r.center(), 2.6, phase_fg);
                            ui.label(
                                egui::RichText::new(phase_txt)
                                    .size(11.0)
                                    .color(phase_fg),
                            );
                        });
                    });

                // Right-aligned controls: Close, Minimize, Pin, Zemax Link
                child_ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;

                    // Close button
                    if window_icon_btn(ui, 26.0, "关闭窗口", false, true, |p, r, c| {
                        icons::draw_close(p, r, c);
                    })
                    .clicked()
                    {
                        clicked_titlebar_control = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }

                    // Minimize button
                    if window_icon_btn(ui, 26.0, "最小化", false, false, |p, r, c| {
                        icons::draw_minimize(p, r, c);
                    })
                    .clicked()
                    {
                        clicked_titlebar_control = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                    }

                    // Always-on-top pin button
                    let pin_tip = if self.always_on_top {
                        "已置顶（点击取消置顶）"
                    } else {
                        "窗口置顶"
                    };
                    if window_icon_btn(ui, 26.0, pin_tip, self.always_on_top, false, |p, r, c| {
                        icons::draw_pin(p, r, c, self.always_on_top);
                    })
                    .clicked()
                    {
                        clicked_titlebar_control = true;
                        self.always_on_top = !self.always_on_top;
                        let level = if self.always_on_top {
                            egui::WindowLevel::AlwaysOnTop
                        } else {
                            egui::WindowLevel::Normal
                        };
                        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
                    }

                    ui.add_space(2.0);

                    // Zemax ZOS-API status pill
                    if zemax_enabled {
                        let (z_label, z_fg, z_bg, z_bd) = if zemax_connected {
                            (
                                "Zemax",
                                Palette::LASER_GREEN,
                                Palette::LASER_GREEN_TINT,
                                Palette::LASER_GREEN_BORDER,
                            )
                        } else {
                            (
                                "连 Zemax",
                                Palette::TEXT_SECONDARY,
                                Palette::ELEVATED,
                                Palette::BORDER,
                            )
                        };
                        if pill_toggle_btn(
                            ui,
                            z_label,
                            z_fg,
                            z_bg,
                            z_bd,
                            "点击重连 Zemax 交互扩展并自动解锁主窗口",
                            |p, r, c| icons::draw_zemax_link(p, r, c, zemax_connected),
                        )
                        .clicked()
                        {
                            clicked_titlebar_control = true;
                            let _ = self.cmd_tx.send(UiCommand::ReconnectZemax);
                        }
                    }
                });

                // Drag window from any non-button area of the titlebar
                if !clicked_titlebar_control && tb_resp.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }

                // Row 2: Precision Audio Controls + 7-Bar Live Spectrum + Lessons + Telemetry
                egui::Frame::new()
                    .fill(Palette::SUBBAR)
                    .inner_margin(egui::Margin::symmetric(12, 7))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;

                            // Mic Mute Toggle
                            let (m_lbl, m_fg, m_bg, m_bd, m_tip) = if mic_muted {
                                (
                                    "已静音",
                                    Palette::HENE_RED,
                                    Palette::HENE_RED_TINT,
                                    Palette::HENE_RED_BORDER,
                                    "点击恢复麦克风聆听",
                                )
                            } else {
                                (
                                    "麦克风",
                                    Palette::TEXT_PRIMARY,
                                    Palette::ELEVATED,
                                    Palette::BORDER,
                                    "点击暂停麦克风收音",
                                )
                            };
                            if pill_toggle_btn(ui, m_lbl, m_fg, m_bg, m_bd, m_tip, |p, r, c| {
                                icons::draw_mic(p, r, c, mic_muted);
                            })
                            .clicked()
                            {
                                let _ = self.cmd_tx.send(UiCommand::ToggleMute);
                            }

                            // Echo Guard Toggle
                            let (eg_fg, eg_bg, eg_bd) = if echo_guard {
                                (
                                    Palette::OPTICAL_BLUE,
                                    Palette::OPTICAL_BLUE_TINT,
                                    Palette::OPTICAL_BLUE_BORDER,
                                )
                            } else {
                                (Palette::TEXT_MUTED, Palette::ELEVATED, Palette::BORDER)
                            };
                            if pill_toggle_btn(
                                ui,
                                "防回声",
                                eg_fg,
                                eg_bg,
                                eg_bd,
                                "外放时自动提高语音打断阈值，防止助教被自己的声音打断",
                                |p, r, c| icons::draw_shield(p, r, c, echo_guard),
                            )
                            .clicked()
                            {
                                let _ = self.cmd_tx.send(UiCommand::ToggleEchoGuard);
                            }

                            // Live Speed Pill (1.0x / 1.15x / 1.25x / 1.4x)
                            let speed_lbl = if (tts_speed * 100.0).round() as i32 % 10 == 0 {
                                format!("{:.1}×", tts_speed)
                            } else {
                                format!("{:.2}×", tts_speed)
                            };
                            let speed_active = (tts_speed - 1.0).abs() >= 0.05;
                            let (sp_fg, sp_bg, sp_bd) = if speed_active {
                                (
                                    Palette::LASER_GREEN,
                                    Palette::LASER_GREEN_TINT,
                                    Palette::LASER_GREEN_BORDER,
                                )
                            } else {
                                (Palette::TEXT_SECONDARY, Palette::ELEVATED, Palette::BORDER)
                            };
                            if compact_text_pill_btn(
                                ui,
                                &speed_lbl,
                                sp_fg,
                                sp_bg,
                                sp_bd,
                                "点击实时切换播报语速 (1.0× / 1.15× / 1.25× / 1.4×)",
                            )
                            .clicked()
                            {
                                let _ = self.cmd_tx.send(UiCommand::CycleSpeed);
                            }

                            // 7-Bar Acoustic Waveform Visualizer (click to reset mic & VAD instantly)
                            let (viz_rect, viz_resp) =
                                ui.allocate_exact_size(Vec2::new(36.0, 22.0), Sense::click());
                            if viz_resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            if viz_resp
                                .on_hover_text(format!(
                                    "麦克风实时电平: {:.4} | VAD 概率: {:.2}\n点击立即重连麦克风并重置语音状态",
                                    mic_rms, vad_prob
                                ))
                                .clicked()
                            {
                                let _ = self.cmd_tx.send(UiCommand::ResetMic);
                            }
                            let viz_painter = ui.painter();
                            let bar_w = 3.2;
                            let gap = 2.4;
                            let total_w = 7.0 * bar_w + 6.0 * gap;
                            let start_x = viz_rect.center().x - total_w * 0.5;
                            let active_col = if mic_muted {
                                Palette::TEXT_MUTED
                            } else if bot_speaking || vad_prob > 0.60 || self.preview_mode {
                                Palette::LASER_GREEN
                            } else {
                                Palette::OPTICAL_BLUE
                            };
                            for (idx, level) in self.meter_bars.iter().enumerate() {
                                let x = start_x + idx as f32 * (bar_w + gap);
                                let h = (3.0 + level * 14.0).clamp(3.0, 17.0);
                                let bar_r = Rect::from_center_size(
                                    Pos2::new(x + bar_w * 0.5, viz_rect.center().y),
                                    Vec2::new(bar_w, h),
                                );
                                viz_painter.rect_filled(bar_r, 1.6, active_col);
                            }

                            // Right cluster: Lessons Drawer Button + Latency Telemetry Pill
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;

                                // Lessons picker toggle
                                let lesson_lbl = if !lessons_list.is_empty() {
                                    let done_n = lessons_list.iter().filter(|l| l.done).count();
                                    format!("课程 {done_n}/{}", lessons_list.len())
                                } else {
                                    "课程".to_string()
                                };
                                let (ls_fg, ls_bg, ls_bd) = if self.show_lessons {
                                    (
                                        Palette::OPTICAL_BLUE,
                                        Palette::OPTICAL_BLUE_TINT,
                                        Palette::OPTICAL_BLUE_BORDER,
                                    )
                                } else {
                                    (Palette::TEXT_PRIMARY, Palette::ELEVATED, Palette::BORDER)
                                };
                                if lesson_drawer_btn(
                                    ui,
                                    &lesson_lbl,
                                    ls_fg,
                                    ls_bg,
                                    ls_bd,
                                    self.show_lessons,
                                )
                                .clicked()
                                {
                                    self.show_lessons = !self.show_lessons;
                                }

                                // Latency Telemetry badge (tabular monospace)
                                let mut parts = Vec::new();
                                if let Some(ms) = latency.stt_ms {
                                    parts.push(format!("STT {:.0}ms", ms));
                                }
                                if let Some(ms) = latency.first_audio_ms {
                                    parts.push(format!("首音 {:.0}ms", ms));
                                } else if let Some(ms) = latency.first_text_ms {
                                    parts.push(format!("首字 {:.0}ms", ms));
                                }
                                let info_str = if parts.is_empty() {
                                    if stt_ready {
                                        "语音就绪".to_string()
                                    } else {
                                        "加载中…".to_string()
                                    }
                                } else {
                                    parts.join(" · ")
                                };
                                let detail_tip = format!(
                                    "LLM: {backend_label}\nSTT: {stt_label}\nTTS: {tts_label} ({tts_speed:.2}×)\n麦克风: {mic_name}\n扬声器: {speaker_name}\n实时麦克风电平: {:.4}",
                                    mic_rms
                                );
                                egui::Frame::new()
                                    .fill(Palette::CANVAS)
                                    .stroke(Stroke::new(1.0_f32, Palette::BORDER))
                                    .corner_radius(CornerRadius::same(6))
                                    .inner_margin(egui::Margin::symmetric(7, 3))
                                    .show(ui, |ui| {
                                        ui.label(
                                            egui::RichText::new(info_str)
                                                .monospace()
                                                .size(10.5)
                                                .color(Palette::TEXT_SECONDARY),
                                        )
                                        .on_hover_text(detail_tip);
                                    });
                            });
                        });
                    });

                // Collapsible 2-Column Lesson Quick-Picker Drawer
                if self.show_lessons && !lessons_list.is_empty() {
                    ui.painter().line_segment(
                        [
                            Pos2::new(ui.max_rect().left(), ui.cursor().top()),
                            Pos2::new(ui.max_rect().right(), ui.cursor().top()),
                        ],
                        Stroke::new(1.0_f32, Palette::BORDER),
                    );
                    egui::Frame::new()
                        .fill(Palette::SURFACE)
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            let done_cnt = lessons_list.iter().filter(|l| l.done).count();
                            let total_cnt = lessons_list.len().max(1);
                            let frac = done_cnt as f32 / total_cnt as f32;

                            // Drawer header + progress ratio
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new("光学设计课程目录")
                                        .strong()
                                        .size(12.0)
                                        .color(Palette::TEXT_PRIMARY),
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "已完成 {done_cnt} / {} 课",
                                            lessons_list.len()
                                        ))
                                        .size(11.0)
                                        .color(Palette::LASER_GREEN),
                                    );
                                });
                            });
                            ui.add_space(4.0);

                            // Hairline linear progress track
                            let (p_rect, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 4.0),
                                Sense::hover(),
                            );
                            ui.painter().rect_filled(p_rect, 2.0, Palette::ELEVATED);
                            if frac > 0.0 {
                                let fill_r = Rect::from_min_size(
                                    p_rect.min,
                                    Vec2::new(p_rect.width() * frac.clamp(0.0, 1.0), p_rect.height()),
                                );
                                ui.painter().rect_filled(fill_r, 2.0, Palette::LASER_GREEN);
                            }

                            ui.add_space(8.0);

                            // Clean 2-column lesson grid (auto-sizes cleanly up to 5 rows = 10 lessons)
                            let col_w = ((ui.available_width() - 8.0) * 0.5).max(140.0);
                            let rows = (lessons_list.len() + 1) / 2;
                            let drawer_h = (rows as f32 * 36.0 + 4.0).min(188.0);
                            egui::ScrollArea::vertical()
                                .min_scrolled_height(drawer_h)
                                .max_height(188.0)
                                .show(ui, |ui| {
                                    egui::Grid::new("lesson_grid")
                                        .num_columns(2)
                                        .spacing(Vec2::new(8.0, 6.0))
                                        .show(ui, |ui| {
                                            for (idx, l) in lessons_list.iter().enumerate() {
                                                let is_done = l.done || done_lessons.contains(&l.number);
                                                let is_cur = l.number == current_lesson;
                                                if lesson_card_btn(ui, col_w, l, is_done, is_cur).clicked() {
                                                    self.show_lessons = false;
                                                    self.send_quick_prompt(&format!(
                                                        "开始第{}课",
                                                        l.number
                                                    ));
                                                }
                                                if idx % 2 == 1 {
                                                    ui.end_row();
                                                }
                                            }
                                        });
                                });
                        });
                }

                // Bottom separator dividing header from transcript
                ui.painter().line_segment(
                    [
                        Pos2::new(ui.max_rect().left(), ui.cursor().top()),
                        Pos2::new(ui.max_rect().right(), ui.cursor().top()),
                    ],
                    Stroke::new(1.0_f32, Palette::BORDER),
                );
            });

        // ─────────────────────────────────────────────────────────────────────
        // BOTTOM COMPOSER DOCK: Unified Rounded Card with Focus Ring & Crisp Actions
        // ─────────────────────────────────────────────────────────────────────
        egui::TopBottomPanel::bottom("composer_dock")
            .frame(
                egui::Frame::new()
                    .fill(Palette::SURFACE)
                    .inner_margin(egui::Margin::symmetric(12, 10)),
            )
            .show(ctx, |ui| {
                // Top hairline separator
                ui.painter().line_segment(
                    [
                        Pos2::new(ui.max_rect().left() - 12.0, ui.max_rect().top() - 10.0),
                        Pos2::new(ui.max_rect().right() + 12.0, ui.max_rect().top() - 10.0),
                    ],
                    Stroke::new(1.0_f32, Palette::BORDER),
                );

                let enter_pressed =
                    ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
                let input_id = Id::new("composer_text_edit");
                let is_focused = ctx.memory(|m| m.has_focus(input_id));
                let has_text = !self.input_text.trim().is_empty();

                let box_stroke = if is_focused {
                    Stroke::new(1.25_f32, Palette::OPTICAL_BLUE)
                } else {
                    Stroke::new(1.0_f32, Palette::BORDER_STRONG)
                };

                egui::Frame::new()
                    .fill(Palette::ELEVATED)
                    .stroke(box_stroke)
                    .corner_radius(CornerRadius::same(11))
                    .inner_margin(egui::Margin::symmetric(11, 8))
                    .show(ui, |ui| {
                        // Frameless multiline text input
                        let resp = ui.add(
                            egui::TextEdit::multiline(&mut self.input_text)
                                .id(input_id)
                                .frame(false)
                                .desired_width(f32::INFINITY)
                                .desired_rows(2)
                                .hint_text(
                                    egui::RichText::new(
                                        "直接说话，或输入光学设计问题…（支持拖入课件/截图学习）",
                                    )
                                    .color(Palette::TEXT_MUTED),
                                ),
                        );
                        if resp.has_focus() && enter_pressed {
                            self.input_text = self.input_text.trim_end_matches('\n').to_string();
                            self.send_current_input();
                        }

                        ui.add_space(5.0);

                        // Composer footer bar: Left utility + shortcuts, Right Interrupt & Send
                        ui.horizontal(|ui| {
                            // Subtle Clear Chat button
                            if clear_icon_btn(ui, "清空当前对话上下文").clicked() {
                                let _ = self.cmd_tx.send(UiCommand::ClearChat);
                            }
                            ui.add_space(4.0);
                            ui.label(
                                egui::RichText::new("Enter 发送 · Esc 打断")
                                    .size(10.5)
                                    .color(Palette::TEXT_MUTED),
                            );

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;

                                // Primary Send CTA
                                let (send_bg, send_fg, send_bd) = if has_text {
                                    (
                                        Palette::OPTICAL_BLUE_FILL,
                                        Color32::WHITE,
                                        Palette::OPTICAL_BLUE,
                                    )
                                } else {
                                    (
                                        Palette::HOVER,
                                        Palette::TEXT_MUTED,
                                        Palette::BORDER_STRONG,
                                    )
                                };
                                if action_cta_btn(
                                    ui,
                                    "发送",
                                    send_bg,
                                    send_fg,
                                    send_bd,
                                    has_text,
                                    "发送文字提问 (Enter)",
                                    |p, r, c| icons::draw_send_arrow(p, r, c),
                                )
                                .clicked()
                                    && has_text
                                {
                                    self.send_current_input();
                                }

                                // Interrupt / Stop CTA
                                let (int_bg, int_fg, int_bd) = if is_busy {
                                    (
                                        Palette::HENE_RED_FILL,
                                        Color32::WHITE,
                                        Palette::HENE_RED,
                                    )
                                } else {
                                    (
                                        Palette::SUBBAR,
                                        Palette::TEXT_SECONDARY,
                                        Palette::BORDER,
                                    )
                                };
                                if action_cta_btn(
                                    ui,
                                    "打断",
                                    int_bg,
                                    int_fg,
                                    int_bd,
                                    true,
                                    "立即停止播报或推理 (快捷键 Esc)",
                                    |p, r, c| icons::draw_stop_square(p, r, c),
                                )
                                .clicked()
                                {
                                    let _ = self.cmd_tx.send(UiCommand::Interrupt);
                                }
                            });
                        });
                    });
            });

        // ─────────────────────────────────────────────────────────────────────
        // CENTRAL PANEL: Refined Chat Transcript + Onboarding Quick-Start Card
        // ─────────────────────────────────────────────────────────────────────
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(Palette::CANVAS)
                    .inner_margin(egui::Margin::symmetric(13, 12)),
            )
            .show(ctx, |ui| {
                let auto_scroll = messages.len() != self.last_msg_count;
                self.last_msg_count = messages.len();

                let has_conversation = messages
                    .iter()
                    .any(|m| m.speaker == "你" || m.speaker == "助教");

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        let avail_w = ui.available_width();

                        for (idx, m) in messages.iter().enumerate() {
                            match m.speaker.as_str() {
                                "你" => render_user_bubble(ui, m, avail_w),
                                "助教" => {
                                    let just_copied = self
                                        .copied_feedback
                                        .map(|(i, _)| i == idx)
                                        .unwrap_or(false);
                                    if render_tutor_bubble(ui, m, avail_w, just_copied) {
                                        ctx.copy_text(m.text.clone());
                                        self.copied_feedback =
                                            Some((idx, Instant::now() + Duration::from_millis(1400)));
                                    }
                                }
                                "工具" => render_tool_chip(ui, m, avail_w),
                                _ => render_system_banner(ui, m, avail_w),
                            }
                            ui.add_space(9.0);
                        }

                        // Thoughtful Empty/Onboarding Card when no dialogue has started yet
                        if !has_conversation {
                            ui.add_space(6.0);
                            if let Some(prompt) = render_quickstart_card(ui, avail_w, phase_fg, pulse) {
                                self.send_quick_prompt(&prompt);
                            }
                        }

                        if auto_scroll {
                            ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                        }
                    });
            });

        // ─────────────────────────────────────────────────────────────────────
        // DRAG-AND-DROP OPTICAL RETICLE OVERLAY
        // ─────────────────────────────────────────────────────────────────────
        if hovering_files {
            let screen = ctx.screen_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                Id::new("drop_overlay"),
            ));
            painter.rect_filled(
                screen,
                0.0,
                Color32::from_rgba_unmultiplied(10, 15, 24, 224),
            );
            let card_rect = Rect::from_center_size(
                screen.center(),
                Vec2::new((screen.width() - 56.0).clamp(240.0, 340.0), 148.0),
            );
            painter.rect_filled(card_rect, 12.0, Palette::SURFACE);
            icons::draw_drop_reticle(&painter, card_rect.shrink(6.0), Palette::LASER_GREEN);
            painter.text(
                Pos2::new(card_rect.center().x, card_rect.center().y - 14.0),
                egui::Align2::CENTER_CENTER,
                "松开鼠标，让助教学习这份资料",
                egui::FontId::proportional(15.5),
                Palette::TEXT_PRIMARY,
            );
            painter.text(
                Pos2::new(card_rect.center().x, card_rect.center().y + 14.0),
                egui::Align2::CENTER_CENTER,
                "支持 PDF · DOCX · MD · TXT · 分析截图",
                egui::FontId::proportional(12.0),
                Palette::LASER_GREEN,
            );
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.shutdown_sent || self.preview_mode {
            return;
        }
        self.shutdown_sent = true;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = self.cmd_tx.send(UiCommand::Shutdown(tx));
        if let Some(rt) = &self.rt_handle {
            let _ = rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(3), rx).await
            });
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// MESSAGE RENDERERS
// ─────────────────────────────────────────────────────────────────────────────

fn render_user_bubble(ui: &mut egui::Ui, m: &ChatEntry, avail_w: f32) {
    let max_bubble_w = (avail_w * 0.84).max(180.0);
    let text_font = egui::FontId::proportional(13.5);
    let natural_w = ui.fonts(|f| {
        f.layout_no_wrap(m.text.clone(), text_font.clone(), Palette::TEXT_PRIMARY)
            .size()
            .x
    });
    let bubble_w = (natural_w + 32.0).clamp(136.0, max_bubble_w);
    let inner_w = (bubble_w - 24.0).max(100.0);
    let left_spacer = (avail_w - bubble_w).max(0.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(left_spacer);
        egui::Frame::new()
            .fill(Palette::USER_BUBBLE_BG)
            .stroke(Stroke::new(1.0_f32, Palette::USER_BUBBLE_BORDER))
            .corner_radius(CornerRadius {
                nw: 12,
                ne: 4,
                sw: 12,
                se: 12,
            })
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                // Explicitly switch back to top-down vertical layout inside the horizontal spacer row!
                ui.vertical(|ui| {
                    ui.set_width(inner_w);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("你")
                                .strong()
                                .size(11.5)
                                .color(Palette::OPTICAL_BLUE),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(&m.time)
                                    .monospace()
                                    .size(10.0)
                                    .color(Palette::TEXT_MUTED),
                            );
                        });
                    });
                    ui.add_space(3.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&m.text)
                                .size(13.5)
                                .color(Palette::TEXT_PRIMARY),
                        )
                        .wrap()
                        .selectable(true),
                    );
                });
            });
    });
}

fn render_tutor_bubble(
    ui: &mut egui::Ui,
    m: &ChatEntry,
    avail_w: f32,
    just_copied: bool,
) -> bool {
    let mut copy_clicked = false;
    let bubble_w = (avail_w * 0.94).max(200.0);

    egui::Frame::new()
        .fill(Palette::TUTOR_BUBBLE_BG)
        .stroke(Stroke::new(1.0_f32, Palette::TUTOR_BUBBLE_BORDER))
        .corner_radius(CornerRadius {
            nw: 4,
            ne: 12,
            sw: 12,
            se: 12,
        })
        .inner_margin(egui::Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width((bubble_w - 24.0).max(160.0));
            ui.horizontal(|ui| {
                let (mark_r, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                icons::draw_tutor_mark(ui.painter(), mark_r.center(), 4.5, Palette::LASER_GREEN);
                ui.label(
                    egui::RichText::new("光学助教")
                        .strong()
                        .size(11.5)
                        .color(Palette::LASER_GREEN),
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    // Compact copy button
                    let (btn_rect, resp) =
                        ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(btn_rect, 5.0, Palette::HOVER);
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    let icon_col = if just_copied {
                        Palette::LASER_GREEN
                    } else if resp.hovered() {
                        Palette::TEXT_PRIMARY
                    } else {
                        Palette::TEXT_MUTED
                    };
                    if just_copied {
                        icons::draw_check(ui.painter(), btn_rect.shrink(3.0), icon_col);
                    } else {
                        icons::draw_copy(ui.painter(), btn_rect.shrink(3.0), icon_col);
                    }
                    if resp.on_hover_text(if just_copied { "已复制" } else { "复制回复" }).clicked() {
                        copy_clicked = true;
                    }

                    ui.label(
                        egui::RichText::new(&m.time)
                            .monospace()
                            .size(10.0)
                            .color(Palette::TEXT_MUTED),
                    );
                });
            });
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&m.text)
                        .size(13.5)
                        .color(Palette::TEXT_PRIMARY),
                )
                .wrap()
                .selectable(true),
            );
        });

    copy_clicked
}

fn render_tool_chip(ui: &mut egui::Ui, m: &ChatEntry, avail_w: f32) {
    let chip_w = (avail_w * 0.94).max(200.0);
    egui::Frame::new()
        .fill(Palette::SODIUM_AMBER_TINT)
        .stroke(Stroke::new(1.0_f32, Palette::SODIUM_AMBER_BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width((chip_w - 20.0).max(160.0));
            ui.horizontal(|ui| {
                let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter().circle_filled(dot_r.center(), 3.0, Palette::SODIUM_AMBER);
                ui.label(
                    egui::RichText::new("ZOS-API 工具")
                        .strong()
                        .size(10.5)
                        .color(Palette::SODIUM_AMBER),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(&m.time)
                            .monospace()
                            .size(10.0)
                            .color(Color32::from_rgb(162, 138, 86)),
                    );
                });
            });
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&m.text)
                        .monospace()
                        .size(11.5)
                        .color(Color32::from_rgb(225, 206, 162)),
                )
                .wrap()
                .selectable(true),
            );
        });
}

fn render_system_banner(ui: &mut egui::Ui, m: &ChatEntry, avail_w: f32) {
    egui::Frame::new()
        .fill(Palette::SYSTEM_BANNER_BG)
        .stroke(Stroke::new(1.0_f32, Palette::SYSTEM_BANNER_BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width((avail_w - 20.0).max(160.0));
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("系统")
                        .strong()
                        .size(10.5)
                        .color(Palette::TEXT_MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(&m.time)
                            .monospace()
                            .size(10.0)
                            .color(Palette::TEXT_MUTED),
                    );
                });
            });
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&m.text)
                        .size(11.8)
                        .color(Palette::TEXT_SECONDARY),
                )
                .wrap()
                .selectable(true),
            );
        });
}

fn render_quickstart_card(
    ui: &mut egui::Ui,
    avail_w: f32,
    accent: Color32,
    pulse: f32,
) -> Option<String> {
    let mut chosen = None;
    egui::Frame::new()
        .fill(Palette::SURFACE)
        .stroke(Stroke::new(1.0_f32, Palette::BORDER))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(14, 14))
        .show(ui, |ui| {
            ui.set_width((avail_w - 28.0).max(180.0));

            ui.horizontal(|ui| {
                let (emblem_r, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                icons::draw_optical_emblem(ui.painter(), emblem_r, accent, pulse);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new("全双工光学设计助教已就绪")
                            .strong()
                            .size(14.0)
                            .color(Palette::TEXT_PRIMARY),
                    );
                    ui.label(
                        egui::RichText::new("直接对着麦克风开口，或点选下方快捷指令开始")
                            .size(11.8)
                            .color(Palette::TEXT_SECONDARY),
                    );
                });
            });

            ui.add_space(10.0);

            const STARTERS: [(&str, &str); 4] = [
                ("开始第 1 课 · 单透镜", "开始第1课"),
                ("检查当前镜头参数", "帮我检查当前镜头参数"),
                ("查看 RMS 与有效焦距", "帮我看看现在点列图 RMS 和焦距多少"),
                ("什么是双胶合消色差？", "解释一下双胶合透镜为什么能消色差"),
            ];

            let col_w = ((ui.available_width() - 8.0) * 0.5).max(130.0);
            egui::Grid::new("quickstart_grid")
                .num_columns(2)
                .spacing(Vec2::new(8.0, 7.0))
                .show(ui, |ui| {
                    for (idx, (label, prompt)) in STARTERS.iter().enumerate() {
                        if starter_chip_btn(ui, col_w, label).clicked() {
                            chosen = Some((*prompt).to_string());
                        }
                        if idx % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });

            ui.add_space(9.0);
            ui.label(
                egui::RichText::new("提示：把 PDF / Word / 分析截图直接拖进窗口，助教会自动学进知识库。")
                    .size(11.0)
                    .color(Palette::TEXT_MUTED),
            );
        });
    chosen
}

// ─────────────────────────────────────────────────────────────────────────────
// REUSABLE PRECISION CONTROLS
// ─────────────────────────────────────────────────────────────────────────────

fn window_icon_btn(
    ui: &mut egui::Ui,
    size: f32,
    tooltip: &str,
    active: bool,
    danger_hover: bool,
    draw_icon: impl FnOnce(&egui::Painter, Rect, Color32),
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let bg = if danger_hover && resp.hovered() {
        Palette::HENE_RED_FILL
    } else if active {
        Palette::OPTICAL_BLUE_TINT
    } else if resp.hovered() {
        Palette::HOVER
    } else {
        Color32::TRANSPARENT
    };

    let border = if active && !danger_hover {
        Stroke::new(1.0_f32, Palette::OPTICAL_BLUE_BORDER)
    } else {
        Stroke::NONE
    };

    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, 6.0, bg);
    }
    if border != Stroke::NONE {
        ui.painter()
            .rect_stroke(rect, 6.0, border, egui::StrokeKind::Inside);
    }

    let icon_col = if danger_hover && resp.hovered() {
        Color32::WHITE
    } else if active {
        Palette::OPTICAL_BLUE
    } else if resp.hovered() {
        Palette::TEXT_PRIMARY
    } else {
        Palette::TEXT_SECONDARY
    };

    draw_icon(ui.painter(), rect.shrink(4.5), icon_col);
    resp.on_hover_text(tooltip)
}

fn compact_text_pill_btn(
    ui: &mut egui::Ui,
    label: &str,
    fg: Color32,
    bg: Color32,
    border: Color32,
    tooltip: &str,
) -> egui::Response {
    let font = egui::FontId::monospace(11.0);
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_string(), font, fg));
    let size = Vec2::new(galley.size().x + 14.0, 24.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let fill = if resp.hovered() { brighten(bg, 10) } else { bg };
    let stroke_col = if resp.hovered() {
        brighten(border, 18)
    } else {
        border
    };

    ui.painter().rect_filled(rect, 7.0, fill);
    ui.painter()
        .rect_stroke(rect, 7.0, Stroke::new(1.0_f32, stroke_col), egui::StrokeKind::Inside);

    let text_pos = Pos2::new(
        rect.center().x - galley.size().x * 0.5,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(text_pos, galley, fg);
    resp.on_hover_text(tooltip)
}

fn pill_toggle_btn(
    ui: &mut egui::Ui,
    label: &str,
    fg: Color32,
    bg: Color32,
    border: Color32,
    tooltip: &str,
    draw_icon: impl FnOnce(&egui::Painter, Rect, Color32),
) -> egui::Response {
    let font = egui::FontId::proportional(11.5);
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_string(), font, fg));
    let size = Vec2::new(galley.size().x + 30.0, 24.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let fill = if resp.hovered() {
        brighten(bg, 10)
    } else {
        bg
    };
    let stroke_col = if resp.hovered() {
        brighten(border, 18)
    } else {
        border
    };

    ui.painter().rect_filled(rect, 7.0, fill);
    ui.painter()
        .rect_stroke(rect, 7.0, Stroke::new(1.0_f32, stroke_col), egui::StrokeKind::Inside);

    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 13.0, rect.center().y),
        Vec2::splat(13.0),
    );
    draw_icon(ui.painter(), icon_rect, fg);

    let text_pos = Pos2::new(rect.left() + 23.0, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(text_pos, galley, fg);

    resp.on_hover_text(tooltip)
}

fn lesson_drawer_btn(
    ui: &mut egui::Ui,
    label: &str,
    fg: Color32,
    bg: Color32,
    border: Color32,
    expanded: bool,
) -> egui::Response {
    let font = egui::FontId::proportional(11.5);
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_string(), font, fg));
    let size = Vec2::new(galley.size().x + 42.0, 24.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let fill = if resp.hovered() { brighten(bg, 10) } else { bg };
    let stroke_col = if resp.hovered() {
        brighten(border, 18)
    } else {
        border
    };

    ui.painter().rect_filled(rect, 7.0, fill);
    ui.painter()
        .rect_stroke(rect, 7.0, Stroke::new(1.0_f32, stroke_col), egui::StrokeKind::Inside);

    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 13.0, rect.center().y),
        Vec2::splat(13.0),
    );
    icons::draw_lessons(ui.painter(), icon_rect, fg);

    let text_pos = Pos2::new(rect.left() + 23.0, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(text_pos, galley, fg);

    let chev_rect = Rect::from_center_size(
        Pos2::new(rect.right() - 10.0, rect.center().y),
        Vec2::splat(10.0),
    );
    icons::draw_chevron(ui.painter(), chev_rect, fg, expanded);

    resp.on_hover_text("展开或收起光学设计课程目录")
}

fn lesson_card_btn(
    ui: &mut egui::Ui,
    width: f32,
    lesson: &LessonSummary,
    is_done: bool,
    is_cur: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let (bg, bd) = if is_cur {
        (Palette::OPTICAL_BLUE_TINT, Palette::OPTICAL_BLUE_BORDER)
    } else if is_done {
        (Palette::LASER_GREEN_TINT, Palette::LASER_GREEN_BORDER)
    } else {
        (Palette::ELEVATED, Palette::BORDER)
    };
    let bg = if resp.hovered() { brighten(bg, 10) } else { bg };

    ui.painter().rect_filled(rect, 7.0, bg);
    ui.painter()
        .rect_stroke(rect, 7.0, Stroke::new(1.0_f32, bd), egui::StrokeKind::Inside);

    // Lesson number badge
    let badge_rect = Rect::from_min_size(
        Pos2::new(rect.left() + 6.0, rect.center().y - 9.0),
        Vec2::new(28.0, 18.0),
    );
    let (badge_bg, badge_fg) = if is_done {
        (Color32::from_rgb(24, 58, 44), Palette::LASER_GREEN)
    } else if is_cur {
        (Color32::from_rgb(28, 52, 88), Palette::OPTICAL_BLUE)
    } else {
        (Palette::SUBBAR, Palette::TEXT_SECONDARY)
    };
    ui.painter().rect_filled(badge_rect, 4.0, badge_bg);
    let num_str = format!("{:02}", lesson.number);
    let num_galley = ui.fonts(|f| {
        f.layout_no_wrap(num_str, egui::FontId::monospace(10.5), badge_fg)
    });
    ui.painter().galley(
        Pos2::new(
            badge_rect.center().x - num_galley.size().x * 0.5,
            badge_rect.center().y - num_galley.size().y * 0.5,
        ),
        num_galley,
        badge_fg,
    );

    // Lesson title clipped cleanly inside remaining width
    let right_pad = if is_done { 24.0 } else { 8.0 };
    let max_title_w = (rect.width() - 40.0 - right_pad).max(40.0);
    let title_col = if is_done {
        Color32::from_rgb(212, 245, 226)
    } else {
        Palette::TEXT_PRIMARY
    };
    let clipped_title = fit_text_to_width(ui, &lesson.title, 11.5, max_title_w);
    let title_galley = ui.fonts(|f| {
        f.layout_no_wrap(clipped_title, egui::FontId::proportional(11.5), title_col)
    });
    ui.painter().galley(
        Pos2::new(
            badge_rect.right() + 7.0,
            rect.center().y - title_galley.size().y * 0.5,
        ),
        title_galley,
        title_col,
    );

    if is_done {
        let chk_rect = Rect::from_center_size(
            Pos2::new(rect.right() - 13.0, rect.center().y),
            Vec2::splat(11.0),
        );
        icons::draw_check(ui.painter(), chk_rect, Palette::LASER_GREEN);
    }

    resp.on_hover_text(format!("点击开始：第{}课 {}", lesson.number, lesson.title))
}

fn starter_chip_btn(ui: &mut egui::Ui, width: f32, label: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 34.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let bg = if resp.hovered() {
        Palette::HOVER
    } else {
        Palette::ELEVATED
    };
    let bd = if resp.hovered() {
        Palette::OPTICAL_BLUE_BORDER
    } else {
        Palette::BORDER
    };
    ui.painter().rect_filled(rect, 8.0, bg);
    ui.painter()
        .rect_stroke(rect, 8.0, Stroke::new(1.0_f32, bd), egui::StrokeKind::Inside);

    let text_col = if resp.hovered() {
        Palette::TEXT_PRIMARY
    } else {
        Color32::from_rgb(214, 223, 238)
    };
    let dot_col = if resp.hovered() {
        Palette::OPTICAL_BLUE
    } else {
        Palette::LASER_GREEN
    };
    ui.painter()
        .circle_filled(Pos2::new(rect.left() + 12.0, rect.center().y), 2.5, dot_col);
    let clipped = fit_text_to_width(ui, label, 12.0, width - 28.0);
    let galley = ui.fonts(|f| f.layout_no_wrap(clipped, egui::FontId::proportional(12.0), text_col));
    ui.painter().galley(
        Pos2::new(rect.left() + 21.0, rect.center().y - galley.size().y * 0.5),
        galley,
        text_col,
    );
    resp
}

fn action_cta_btn(
    ui: &mut egui::Ui,
    label: &str,
    bg: Color32,
    fg: Color32,
    border: Color32,
    enabled: bool,
    tooltip: &str,
    draw_icon: impl FnOnce(&egui::Painter, Rect, Color32),
) -> egui::Response {
    let font = egui::FontId::proportional(12.0);
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_string(), font, fg));
    let size = Vec2::new(galley.size().x + 34.0, 27.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let fill = if enabled && resp.hovered() {
        brighten(bg, 14)
    } else {
        bg
    };
    ui.painter().rect_filled(rect, 7.0, fill);
    ui.painter()
        .rect_stroke(rect, 7.0, Stroke::new(1.0_f32, border), egui::StrokeKind::Inside);

    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 14.0, rect.center().y),
        Vec2::splat(12.0),
    );
    draw_icon(ui.painter(), icon_rect, fg);

    let text_pos = Pos2::new(rect.left() + 24.0, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(text_pos, galley, fg);

    resp.on_hover_text(tooltip)
}

fn clear_icon_btn(ui: &mut egui::Ui, tooltip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(48.0, 24.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(rect, 6.0, Palette::HOVER);
    }
    let col = if resp.hovered() {
        Palette::TEXT_PRIMARY
    } else {
        Palette::TEXT_MUTED
    };
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 11.0, rect.center().y),
        Vec2::splat(12.0),
    );
    icons::draw_clear(ui.painter(), icon_rect, col);
    let galley = ui.fonts(|f| f.layout_no_wrap("清空".to_string(), egui::FontId::proportional(11.0), col));
    ui.painter().galley(
        Pos2::new(rect.left() + 20.0, rect.center().y - galley.size().y * 0.5),
        galley,
        col,
    );
    resp.on_hover_text(tooltip)
}

fn brighten(c: Color32, delta: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(
        c.r().saturating_add(delta),
        c.g().saturating_add(delta),
        c.b().saturating_add(delta),
        c.a(),
    )
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let head: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

fn fit_text_to_width(ui: &egui::Ui, s: &str, font_size: f32, max_w: f32) -> String {
    let font = egui::FontId::proportional(font_size);
    let full_w = ui.fonts(|f| f.layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE).size().x);
    if full_w <= max_w {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let cand: String = chars[..mid].iter().collect::<String>() + "…";
        let w = ui.fonts(|f| f.layout_no_wrap(cand, font.clone(), Color32::WHITE).size().x);
        if w <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo == 0 {
        "…".to_string()
    } else {
        chars[..lo].iter().collect::<String>() + "…"
    }
}

/// Build clean, leak-free sample UI state for `--preview-ui` visual inspection & showcase screenshots.
pub fn build_preview_state(empty: bool) -> UiState {
    let audio_state = AudioState::new(true, 1.20);
    audio_state.set_mic_rms(0.032);
    audio_state.set_vad_prob(0.84);

    let messages = if empty {
        vec![ChatEntry {
            speaker: "系统".to_string(),
            text: "Rust 引擎已就绪 · SenseVoice INT8 ONNX + MiMo 流式语音 · Zemax 交互扩展已连接"
                .to_string(),
            time: "19:42:08".to_string(),
        }]
    } else {
        vec![
            ChatEntry {
                speaker: "你".to_string(),
                text: "帮我看看当前双胶合透镜的焦距和点列图 RMS，顺便查一下轴向色差。".to_string(),
                time: "19:42:15".to_string(),
            },
            ChatEntry {
                speaker: "工具".to_string(),
                text: "get_spot_diagram() → EFL=100.04 mm | RMS=6.42 μm | Airy=4.88 μm | Axial Color=18.6 μm".to_string(),
                time: "19:42:16".to_string(),
            },
            ChatEntry {
                speaker: "助教".to_string(),
                text: "当前双胶合透镜有效焦距 100.04 mm，轴上点列图 RMS 6.42 μm，接近 4.88 μm 衍射极限，F-C 轴向色差 18.6 μm。建议把第 2 面胶合曲率半径设为变量并加 EFFL=100 mm 约束做局部优化。".to_string(),
                time: "19:42:17".to_string(),
            },
            ChatEntry {
                speaker: "你".to_string(),
                text: "好，帮我把第 2 面半径设成变量然后跑一次优化。".to_string(),
                time: "19:42:29".to_string(),
            },
            ChatEntry {
                speaker: "工具".to_string(),
                text: "backup_lens() → 已自动备份 | set_variable(surf=2, radius) → optimize(cycles=10) → MF: 0.0412 → 0.0118".to_string(),
                time: "19:42:31".to_string(),
            },
            ChatEntry {
                speaker: "助教".to_string(),
                text: "优化完成了！动手前已经替你自动存好备份，随时说“恢复原样”就能撤回。\n\n评价函数从 0.0412 降到 0.0118，轴上 RMS 半径缩小到 3.18 μm，已经进入衍射极限以内。现在可以在 Zemax 里打开 MTF 曲线验收 30 lp/mm 对比度。".to_string(),
                time: "19:42:32".to_string(),
            },
        ]
    };

    UiState {
        messages,
        phase: AssistantPhase::Listening,
        zemax_enabled: true,
        zemax_connected: true,
        backend_label: "GLM (glm-4.5-air)".to_string(),
        stt_label: "SenseVoice INT8 (local)".to_string(),
        tts_label: "MiMo (mimo-v2.5-tts)".to_string(),
        stt_ready: true,
        mic_name: "Default Microphone".to_string(),
        speaker_name: "Default Speakers".to_string(),
        available_lessons: vec![
            LessonSummary { number: 1, title: "搭第一个单透镜".into(), done: true },
            LessonSummary { number: 2, title: "看懂分析图".into(), done: true },
            LessonSummary { number: 3, title: "第一次优化".into(), done: true },
            LessonSummary { number: 4, title: "消色差双胶合".into(), done: false },
            LessonSummary { number: 5, title: "牛顿望远镜".into(), done: false },
            LessonSummary { number: 6, title: "库克三片式".into(), done: false },
            LessonSummary { number: 7, title: "像质评价进阶".into(), done: false },
            LessonSummary { number: 8, title: "公差分析入门".into(), done: false },
            LessonSummary { number: 9, title: "ZOS-API自动化".into(), done: false },
            LessonSummary { number: 10, title: "毕业项目".into(), done: false },
        ],
        current_lesson: 4,
        done_lessons: vec![1, 2, 3],
        latency: LatencySnapshot {
            turn: 2,
            source: "voice".to_string(),
            stt_ms: Some(118.0),
            first_text_ms: Some(620.0),
            first_audio_ms: Some(980.0),
            playback_started_ms: Some(995.0),
            tool_ms: Some(240.0),
        },
        audio_state,
    }
}
