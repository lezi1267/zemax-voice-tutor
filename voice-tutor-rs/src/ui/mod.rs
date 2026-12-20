use eframe::egui;
use parking_lot::Mutex;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::mpsc;

use crate::pipeline::{AssistantPhase, UiCommand, UiState};

pub struct VoiceTutorApp {
    ui_state: Arc<Mutex<UiState>>,
    cmd_tx: mpsc::UnboundedSender<UiCommand>,
    rt_handle: tokio::runtime::Handle,
    input_text: String,
    always_on_top: bool,
    show_lessons: bool,
    last_msg_count: usize,
    shutdown_sent: bool,
}

impl VoiceTutorApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        ui_state: Arc<Mutex<UiState>>,
        cmd_tx: mpsc::UnboundedSender<UiCommand>,
        rt_handle: tokio::runtime::Handle,
    ) -> Self {
        install_chinese_fonts(&cc.egui_ctx);
        apply_optics_dark_theme(&cc.egui_ctx);
        Self {
            ui_state,
            cmd_tx,
            rt_handle,
            input_text: String::new(),
            always_on_top: true,
            show_lessons: false,
            last_msg_count: 0,
            shutdown_sent: false,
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
}

impl eframe::App for VoiceTutorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Keep live mic meter & streaming messages silky smooth (~30 fps when active)
        ctx.request_repaint_after(std::time::Duration::from_millis(33));

        // Esc anywhere interrupts assistant speech immediately
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            let _ = self.cmd_tx.send(UiCommand::Interrupt);
        }

        // Handle native file drag-and-drop onto the window!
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

        // Snapshot minimal UI state
        let (
            phase,
            zemax_enabled,
            zemax_connected,
            backend_label,
            tts_label,
            stt_ready,
            mic_rms,
            vad_prob,
            mic_muted,
            echo_guard,
            bot_speaking,
            latency,
            lessons_list,
            messages,
        ) = {
            let g = self.ui_state.lock();
            (
                g.phase.clone(),
                g.zemax_enabled,
                g.zemax_connected,
                g.backend_label.clone(),
                g.tts_label.clone(),
                g.stt_ready,
                g.audio_state.mic_rms(),
                g.audio_state.vad_prob(),
                g.audio_state.mic_muted.load(Ordering::Relaxed),
                g.audio_state.echo_guard.load(Ordering::Relaxed),
                g.audio_state.bot_speaking.load(Ordering::Relaxed),
                g.latency.clone(),
                g.available_lessons.clone(),
                g.messages.clone(),
            )
        };

        // ── Top Header Bar ──
        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(17, 20, 27))
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(35, 41, 54))),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let dot_color = match phase {
                        AssistantPhase::Speaking => egui::Color32::from_rgb(92, 224, 150),
                        AssistantPhase::Thinking | AssistantPhase::ToolRunning(_) => {
                            egui::Color32::from_rgb(245, 194, 73)
                        }
                        AssistantPhase::Recognizing => egui::Color32::from_rgb(112, 180, 255),
                        AssistantPhase::Muted => egui::Color32::from_rgb(235, 95, 95),
                        _ => egui::Color32::from_rgb(96, 175, 255),
                    };
                    ui.colored_label(dot_color, "●");
                    ui.label(
                        egui::RichText::new("Zemax 光学设计助教")
                            .strong()
                            .size(14.5)
                            .color(egui::Color32::from_rgb(236, 240, 248)),
                    );
                    ui.label(
                        egui::RichText::new(format!("· {}", phase.label()))
                            .size(12.0)
                            .color(dot_color),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Always-on-top toggle
                        let pin_lbl = if self.always_on_top { "📌 置顶" } else { "置顶" };
                        if ui.selectable_label(self.always_on_top, pin_lbl).clicked() {
                            self.always_on_top = !self.always_on_top;
                            let level = if self.always_on_top {
                                egui::WindowLevel::AlwaysOnTop
                            } else {
                                egui::WindowLevel::Normal
                            };
                            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
                        }

                        // Lessons drawer toggle
                        if ui.selectable_label(self.show_lessons, "📚 课程").clicked() {
                            self.show_lessons = !self.show_lessons;
                        }

                        // Zemax connection pill
                        if zemax_enabled {
                            let (z_txt, z_col) = if zemax_connected {
                                ("⚡ Zemax 已连", egui::Color32::from_rgb(92, 224, 150))
                            } else {
                                ("○ 连 Zemax", egui::Color32::from_rgb(170, 176, 190))
                            };
                            if ui
                                .button(egui::RichText::new(z_txt).size(11.5).color(z_col))
                                .on_hover_text("点击重连 Zemax 交互扩展并解锁主窗口")
                                .clicked()
                            {
                                let _ = self.cmd_tx.send(UiCommand::ReconnectZemax);
                            }
                        }
                    });
                });

                ui.add_space(4.0);

                // Second row: Live Mic/VAD bar + Controls + Latency telemetry
                ui.horizontal(|ui| {
                    let mute_btn = if mic_muted { "🔇 开麦" } else { "🎙 静音" };
                    if ui.small_button(mute_btn).clicked() {
                        let _ = self.cmd_tx.send(UiCommand::ToggleMute);
                    }
                    let eg_btn = if echo_guard { "🛡 防回声开" } else { "防回声关" };
                    if ui
                        .selectable_label(echo_guard, egui::RichText::new(eg_btn).size(11.0))
                        .on_hover_text("外放时自动提高打断阈值,防止助教自己打断自己")
                        .clicked()
                    {
                        let _ = self.cmd_tx.send(UiCommand::ToggleEchoGuard);
                    }

                    // Live Mic RMS + VAD bar
                    let bar_w = 72.0;
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(bar_w, 10.0), egui::Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(rect, 3.0, egui::Color32::from_rgb(30, 35, 46));
                    let level = (mic_rms * 14.0).clamp(0.0, 1.0);
                    let fill_rect = egui::Rect::from_min_size(
                        rect.min,
                        egui::vec2(rect.width() * level, rect.height()),
                    );
                    let bar_col = if vad_prob > 0.65 {
                        egui::Color32::from_rgb(92, 224, 150)
                    } else {
                        egui::Color32::from_rgb(84, 152, 240)
                    };
                    painter.rect_filled(fill_rect, 3.0, bar_col);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mut parts = Vec::new();
                        if let Some(ms) = latency.stt_ms {
                            parts.push(format!("STT {:.0}ms", ms));
                        }
                        if let Some(ms) = latency.first_text_ms {
                            parts.push(format!("首字 {:.0}ms", ms));
                        }
                        if let Some(ms) = latency.first_audio_ms {
                            parts.push(format!("首音 {:.0}ms", ms));
                        }
                        let info_str = if parts.is_empty() {
                            format!(
                                "{} · {}",
                                if stt_ready { "本地语音就绪" } else { "加载语音…" },
                                backend_label
                            )
                        } else {
                            parts.join(" · ")
                        };
                        ui.label(
                            egui::RichText::new(info_str)
                                .size(11.0)
                                .color(egui::Color32::from_rgb(138, 146, 164)),
                        )
                        .on_hover_text(format!("LLM: {backend_label}\nTTS: {tts_label}"));
                    });
                });

                // Optional collapsible Lesson Quick-Picker
                if self.show_lessons && !lessons_list.is_empty() {
                    ui.add_space(6.0);
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .max_height(130.0)
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                for l in &lessons_list {
                                    let mark = if l.done { "✓ " } else { "" };
                                    let lbl = format!("{mark}第{}课 {}", l.number, l.title);
                                    let col = if l.done {
                                        egui::Color32::from_rgb(132, 224, 162)
                                    } else {
                                        egui::Color32::from_rgb(214, 220, 232)
                                    };
                                    if ui
                                        .button(egui::RichText::new(lbl).size(11.5).color(col))
                                        .clicked()
                                    {
                                        self.show_lessons = false;
                                        let _ = self.cmd_tx.send(UiCommand::SendText(format!(
                                            "开始第{}课",
                                            l.number
                                        )));
                                    }
                                }
                            });
                        });
                }
            });

        // ── Bottom Composer ──
        egui::TopBottomPanel::bottom("composer")
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(17, 20, 27))
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(35, 41, 54))),
            )
            .show(ctx, |ui| {
                let enter_pressed = ui.input(|i| {
                    i.key_pressed(egui::Key::Enter) && !i.modifiers.shift
                });

                ui.horizontal(|ui| {
                    let resp = ui.add_sized(
                        egui::vec2((ui.available_width() - 122.0).max(160.0), 44.0),
                        egui::TextEdit::multiline(&mut self.input_text)
                            .hint_text("直接说话，或打字提问（Enter 发送 · Esc 打断 · 拖文件学习）")
                            .desired_rows(2),
                    );
                    if resp.has_focus() && enter_pressed {
                        self.input_text = self.input_text.trim_end_matches('\n').to_string();
                        self.send_current_input();
                    }

                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            if ui
                                .add_sized(egui::vec2(54.0, 24.0), egui::Button::new("发送"))
                                .clicked()
                            {
                                self.send_current_input();
                            }
                            let int_fill = if bot_speaking
                                || matches!(
                                    phase,
                                    AssistantPhase::Thinking | AssistantPhase::ToolRunning(_)
                                ) {
                                egui::Color32::from_rgb(185, 56, 56)
                            } else {
                                egui::Color32::from_rgb(42, 48, 62)
                            };
                            if ui
                                .add_sized(
                                    egui::vec2(56.0, 24.0),
                                    egui::Button::new(
                                        egui::RichText::new("打断").color(egui::Color32::WHITE),
                                    )
                                    .fill(int_fill),
                                )
                                .on_hover_text("快捷键 Esc")
                                .clicked()
                            {
                                let _ = self.cmd_tx.send(UiCommand::Interrupt);
                            }
                        });
                        if ui
                            .small_button(
                                egui::RichText::new("清空上下文")
                                    .size(10.5)
                                    .color(egui::Color32::from_rgb(140, 148, 166)),
                            )
                            .clicked()
                        {
                            let _ = self.cmd_tx.send(UiCommand::ClearChat);
                        }
                    });
                });
            });

        // ── Main Chat Transcript Area ──
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(13, 15, 20))
                    .inner_margin(egui::Margin::symmetric(12, 10)),
            )
            .show(ctx, |ui| {
                let auto_scroll = messages.len() != self.last_msg_count;
                self.last_msg_count = messages.len();

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for m in &messages {
                            let (bg, name_col, txt_col) = match m.speaker.as_str() {
                                "你" => (
                                    egui::Color32::from_rgb(24, 34, 52),
                                    egui::Color32::from_rgb(127, 180, 255),
                                    egui::Color32::from_rgb(234, 240, 250),
                                ),
                                "助教" => (
                                    egui::Color32::from_rgb(20, 32, 28),
                                    egui::Color32::from_rgb(140, 233, 154),
                                    egui::Color32::from_rgb(232, 244, 236),
                                ),
                                "工具" => (
                                    egui::Color32::from_rgb(28, 26, 20),
                                    egui::Color32::from_rgb(242, 198, 96),
                                    egui::Color32::from_rgb(206, 196, 168),
                                ),
                                _ => (
                                    egui::Color32::from_rgb(20, 22, 28),
                                    egui::Color32::from_rgb(148, 154, 168),
                                    egui::Color32::from_rgb(168, 174, 188),
                                ),
                            };

                            egui::Frame::new()
                                .fill(bg)
                                .corner_radius(egui::CornerRadius::same(8))
                                .inner_margin(egui::Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(&m.speaker)
                                                .strong()
                                                .size(12.0)
                                                .color(name_col),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    egui::RichText::new(&m.time)
                                                        .size(10.0)
                                                        .color(egui::Color32::from_rgb(
                                                            104, 110, 126,
                                                        )),
                                                );
                                            },
                                        );
                                    });
                                    ui.add_space(2.0);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&m.text).size(13.5).color(txt_col),
                                        )
                                        .wrap()
                                        .selectable(true),
                                    );
                                });
                            ui.add_space(7.0);
                        }
                        if auto_scroll {
                            ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                        }
                    });
            });

        // Drag-and-drop translucent overlay banner
        if hovering_files {
            let screen = ctx.screen_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("drop_overlay"),
            ));
            painter.rect_filled(
                screen,
                0.0,
                egui::Color32::from_rgba_unmultiplied(15, 25, 42, 210),
            );
            painter.text(
                screen.center(),
                egui::Align2::CENTER_CENTER,
                "📄 松开鼠标让助教学习该资料\n支持 PDF / DOCX / MD / TXT / 截图",
                egui::FontId::proportional(18.0),
                egui::Color32::from_rgb(140, 233, 154),
            );
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.shutdown_sent {
            return;
        }
        self.shutdown_sent = true;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = self.cmd_tx.send(UiCommand::Shutdown(tx));
        let _ = self
            .rt_handle
            .block_on(async { tokio::time::timeout(std::time::Duration::from_secs(3), rx).await });
    }
}

fn install_chinese_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "zh_sans".to_owned(),
                Arc::new(egui::FontData::from_owned(bytes)),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "zh_sans".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("zh_sans".to_owned());
            break;
        }
    }
    ctx.set_fonts(fonts);
}

fn apply_optics_dark_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = egui::Color32::from_rgb(13, 15, 20);
    visuals.panel_fill = egui::Color32::from_rgb(17, 20, 27);
    visuals.extreme_bg_color = egui::Color32::from_rgb(24, 28, 38);
    ctx.set_visuals(visuals);
}
