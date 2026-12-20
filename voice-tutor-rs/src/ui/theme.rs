use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle};
use std::sync::Arc;

/// Optical Bench Obsidian — precision dark palette calibrated for long OpticStudio sessions.
pub struct Palette;

impl Palette {
    // Layered obsidian-slate surfaces
    pub const CANVAS: Color32 = Color32::from_rgb(12, 15, 20);
    pub const SURFACE: Color32 = Color32::from_rgb(18, 22, 31);
    pub const SUBBAR: Color32 = Color32::from_rgb(15, 19, 27);
    pub const ELEVATED: Color32 = Color32::from_rgb(24, 30, 42);
    pub const HOVER: Color32 = Color32::from_rgb(33, 41, 57);
    pub const ACTIVE: Color32 = Color32::from_rgb(41, 51, 70);

    // Structural hairlines
    pub const BORDER: Color32 = Color32::from_rgb(34, 42, 56);
    pub const BORDER_STRONG: Color32 = Color32::from_rgb(52, 64, 86);

    // Typography hierarchy (WCAG AA+ on dark obsidian)
    pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(236, 241, 250);
    pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(154, 166, 188);
    pub const TEXT_MUTED: Color32 = Color32::from_rgb(104, 117, 140);

    // Optical-spectrum semantic accents
    /// Lens AR-coating cyan-blue (primary CTA, focus ring, user role)
    pub const OPTICAL_BLUE: Color32 = Color32::from_rgb(78, 168, 255);
    pub const OPTICAL_BLUE_FILL: Color32 = Color32::from_rgb(37, 114, 232);
    pub const OPTICAL_BLUE_TINT: Color32 = Color32::from_rgb(21, 35, 58);
    pub const OPTICAL_BLUE_BORDER: Color32 = Color32::from_rgb(43, 72, 116);

    /// 532nm Laser emerald (listening, speaking, Zemax connected, completed lesson)
    pub const LASER_GREEN: Color32 = Color32::from_rgb(64, 218, 142);
    pub const LASER_GREEN_TINT: Color32 = Color32::from_rgb(17, 37, 30);
    pub const LASER_GREEN_BORDER: Color32 = Color32::from_rgb(33, 79, 59);

    /// 589nm Sodium D-line amber (thinking, ZOS-API tool execution)
    pub const SODIUM_AMBER: Color32 = Color32::from_rgb(244, 187, 74);
    pub const SODIUM_AMBER_TINT: Color32 = Color32::from_rgb(34, 28, 17);
    pub const SODIUM_AMBER_BORDER: Color32 = Color32::from_rgb(80, 63, 30);

    /// 632.8nm HeNe ruby red (muted, active interrupt, close hover)
    pub const HENE_RED: Color32 = Color32::from_rgb(238, 96, 96);
    pub const HENE_RED_FILL: Color32 = Color32::from_rgb(194, 56, 56);
    pub const HENE_RED_TINT: Color32 = Color32::from_rgb(42, 21, 24);
    pub const HENE_RED_BORDER: Color32 = Color32::from_rgb(98, 41, 45);

    // Chat bubble surfaces
    pub const USER_BUBBLE_BG: Color32 = Color32::from_rgb(22, 36, 59);
    pub const USER_BUBBLE_BORDER: Color32 = Color32::from_rgb(43, 68, 108);

    pub const TUTOR_BUBBLE_BG: Color32 = Color32::from_rgb(20, 26, 36);
    pub const TUTOR_BUBBLE_BORDER: Color32 = Color32::from_rgb(35, 45, 62);

    pub const SYSTEM_BANNER_BG: Color32 = Color32::from_rgb(17, 21, 30);
    pub const SYSTEM_BANNER_BORDER: Color32 = Color32::from_rgb(31, 38, 52);
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();

    // Load clean Latin UI font + Chinese sans + Consolas tabular monospace
    let mut loaded_zh = false;
    for path in [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "zh_sans".to_owned(),
                Arc::new(egui::FontData::from_owned(bytes)),
            );
            loaded_zh = true;
            break;
        }
    }

    let mut loaded_latin = false;
    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        fonts.font_data.insert(
            "segoe_ui".to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        loaded_latin = true;
    }

    let mut loaded_mono = false;
    for path in [
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "win_mono".to_owned(),
                Arc::new(egui::FontData::from_owned(bytes)),
            );
            loaded_mono = true;
            break;
        }
    }

    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    if loaded_zh {
        prop.insert(0, "zh_sans".to_owned());
    }
    if loaded_latin {
        // Put Segoe UI ahead of YaHei so Latin metrics & optical formulas look sharp,
        // while all CJK glyphs seamlessly fall through to Microsoft YaHei.
        prop.insert(0, "segoe_ui".to_owned());
    }

    let mono = fonts.families.entry(FontFamily::Monospace).or_default();
    if loaded_mono {
        mono.insert(0, "win_mono".to_owned());
    }
    if loaded_zh {
        mono.push("zh_sans".to_owned());
    }

    ctx.set_fonts(fonts);
}

pub fn apply_optics_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();

    visuals.window_fill = Palette::ELEVATED;
    visuals.window_stroke = Stroke::new(1.0_f32, Palette::BORDER_STRONG);
    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.panel_fill = Palette::SURFACE;
    visuals.faint_bg_color = Palette::SUBBAR;
    visuals.extreme_bg_color = Palette::ELEVATED;
    visuals.code_bg_color = Palette::ELEVATED;
    visuals.override_text_color = Some(Palette::TEXT_PRIMARY);
    visuals.hyperlink_color = Palette::OPTICAL_BLUE;
    visuals.warn_fg_color = Palette::SODIUM_AMBER;
    visuals.error_fg_color = Palette::HENE_RED;

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(78, 168, 255, 68);
    visuals.selection.stroke = Stroke::new(1.0_f32, Palette::OPTICAL_BLUE);

    // Subtle, cohesive widget states
    visuals.widgets.noninteractive.bg_fill = Palette::SURFACE;
    visuals.widgets.noninteractive.weak_bg_fill = Palette::SUBBAR;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Palette::BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, Palette::TEXT_SECONDARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(7);

    visuals.widgets.inactive.bg_fill = Palette::ELEVATED;
    visuals.widgets.inactive.weak_bg_fill = Palette::ELEVATED;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Palette::BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, Palette::TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(7);

    visuals.widgets.hovered.bg_fill = Palette::HOVER;
    visuals.widgets.hovered.weak_bg_fill = Palette::HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Palette::BORDER_STRONG);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Palette::TEXT_PRIMARY);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(7);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = Palette::ACTIVE;
    visuals.widgets.active.weak_bg_fill = Palette::ACTIVE;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, Palette::OPTICAL_BLUE);
    visuals.widgets.active.fg_stroke = Stroke::new(1.2_f32, Palette::TEXT_PRIMARY);
    visuals.widgets.active.corner_radius = CornerRadius::same(7);
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = Palette::HOVER;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, Palette::OPTICAL_BLUE_BORDER);
    visuals.widgets.open.corner_radius = CornerRadius::same(7);

    visuals.popup_shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(120),
    };

    ctx.set_visuals(visuals);

    // Refined spacing, scrollbars, and type scale
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(7.0, 6.0);
    style.spacing.button_padding = egui::vec2(9.0, 4.5);
    style.spacing.scroll = egui::style::ScrollStyle {
        bar_width: 6.0,
        handle_min_length: 28.0,
        bar_inner_margin: 3.0,
        bar_outer_margin: 2.0,
        floating: true,
        floating_width: 4.0,
        floating_allocated_width: 0.0,
        foreground_color: true,
        ..Default::default()
    };
    style.interaction.tooltip_delay = 0.25;
    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(15.0, FontFamily::Proportional),
    );
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(13.5, FontFamily::Proportional));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(12.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(11.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(11.0, FontFamily::Monospace),
    );
    ctx.set_style(style);
}

/// Generate a crisp 64x64 RGBA window/taskbar icon:
/// Rounded obsidian tile + glowing optical biconvex lens + converging cyan/emerald focal rays.
pub fn build_app_icon() -> egui::IconData {
    let size: u32 = 64;
    let mut rgba = vec![0u8; (size * size * 4) as usize];

    let blend = |dst: &mut [u8], r: f32, g: f32, b: f32, a: f32| {
        let a = a.clamp(0.0, 1.0);
        let da = dst[3] as f32 / 255.0;
        let out_a = a + da * (1.0 - a);
        if out_a <= 1e-4 {
            return;
        }
        let inv = 1.0 / out_a;
        dst[0] = ((r * a + (dst[0] as f32) * da * (1.0 - a)) * inv).clamp(0.0, 255.0) as u8;
        dst[1] = ((g * a + (dst[1] as f32) * da * (1.0 - a)) * inv).clamp(0.0, 255.0) as u8;
        dst[2] = ((b * a + (dst[2] as f32) * da * (1.0 - a)) * inv).clamp(0.0, 255.0) as u8;
        dst[3] = (out_a * 255.0).clamp(0.0, 255.0) as u8;
    };

    let dist_seg = |px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32| -> f32 {
        let dx = x2 - x1;
        let dy = y2 - y1;
        let l2 = dx * dx + dy * dy;
        let t = if l2 > 0.0 {
            (((px - x1) * dx + (py - y1) * dy) / l2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let proj_x = x1 + t * dx;
        let proj_y = y1 + t * dy;
        ((px - proj_x).powi(2) + (py - proj_y).powi(2)).sqrt()
    };

    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let idx = ((y * size + x) * 4) as usize;
            let pixel = &mut rgba[idx..idx + 4];

            // Rounded square badge SDF (margin 3px, radius 14px)
            let cx = px - 32.0;
            let cy = py - 32.0;
            let bx = cx.abs() - 15.0;
            let by = cy.abs() - 15.0;
            let qx = bx.max(0.0);
            let qy = by.max(0.0);
            let sdf_bg = (qx * qx + qy * qy).sqrt() + bx.max(by).min(0.0) - 14.0;
            let bg_cov = (0.5 - sdf_bg).clamp(0.0, 1.0);
            if bg_cov > 0.0 {
                // Subtle obsidian-to-deep-indigo vertical sheen
                let t = (py / 64.0).clamp(0.0, 1.0);
                let r = 18.0 + (11.0 - 18.0) * t;
                let g = 24.0 + (15.0 - 24.0) * t;
                let b = 37.0 + (24.0 - 37.0) * t;
                blend(pixel, r, g, b, bg_cov);

                // Crisp rim highlight
                let border_cov = (1.1 - (sdf_bg + 0.8).abs()).clamp(0.0, 1.0) * bg_cov;
                if border_cov > 0.0 {
                    blend(pixel, 76.0, 118.0, 178.0, border_cov * 0.55);
                }
            }

            // Optical axis subtle hairline
            let axis_d = dist_seg(px, py, 9.0, 32.0, 55.0, 32.0);
            let axis_cov = (0.9 - axis_d).clamp(0.0, 1.0);
            if axis_cov > 0.0 {
                blend(pixel, 90.0, 114.0, 150.0, axis_cov * 0.45);
            }

            // Biconvex optical lens centered at (28, 32): intersection of two circles
            let d1 = ((px - 11.0).powi(2) + (py - 32.0).powi(2)).sqrt() - 25.0;
            let d2 = ((px - 45.0).powi(2) + (py - 32.0).powi(2)).sqrt() - 25.0;
            let lens_sdf = d1.max(d2);
            let lens_fill = (0.6 - lens_sdf).clamp(0.0, 1.0);
            if lens_fill > 0.0 {
                blend(pixel, 68.0, 168.0, 255.0, lens_fill * 0.34);
            }
            let lens_rim = (1.35 - lens_sdf.abs()).clamp(0.0, 1.0);
            if lens_rim > 0.0 {
                blend(pixel, 118.0, 206.0, 255.0, lens_rim * 0.96);
            }

            // Incoming collimated rays -> refracting to emerald focal point (50, 32)
            let r_top_in = dist_seg(px, py, 10.0, 21.0, 28.0, 21.0);
            let r_bot_in = dist_seg(px, py, 10.0, 43.0, 28.0, 43.0);
            let r_top_out = dist_seg(px, py, 28.0, 21.0, 50.0, 32.0);
            let r_bot_out = dist_seg(px, py, 28.0, 43.0, 50.0, 32.0);

            for d in [r_top_in, r_bot_in] {
                let cov = (1.25 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    blend(pixel, 84.0, 182.0, 255.0, cov * 0.9);
                }
            }
            for d in [r_top_out, r_bot_out] {
                let cov = (1.25 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    blend(pixel, 64.0, 224.0, 148.0, cov * 0.95);
                }
            }

            // Focal spot highlight at (50, 32)
            let f_dist = ((px - 50.0).powi(2) + (py - 32.0).powi(2)).sqrt();
            if f_dist < 7.5 {
                let glow = ((7.5 - f_dist) / 7.5).powi(2) * 0.55;
                blend(pixel, 64.0, 224.0, 148.0, glow);
            }
            let core = (2.6 - f_dist).clamp(0.0, 1.0);
            if core > 0.0 {
                blend(pixel, 216.0, 255.0, 236.0, core);
            }
        }
    }

    egui::IconData {
        rgba,
        width: size,
        height: size,
    }
}

/// Apply native Windows 11 DWM rounded corners, dark border tint, and dark immersive attribute
/// to our frameless window so it blends seamlessly with the Windows 11 desktop.
#[cfg(windows)]
pub fn apply_win32_dwm_chrome() {
    use std::ffi::c_void;
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, IsWindowVisible};

    unsafe extern "system" fn callback(hwnd: HWND, _lparam: LPARAM) -> BOOL {
        if IsWindowVisible(hwnd).as_bool() {
            let dark: i32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const _ as *const c_void,
                std::mem::size_of::<i32>() as u32,
            );
            let round = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &round as *const _ as *const c_void,
                std::mem::size_of_val(&round) as u32,
            );
            // Subtle cool slate border (#2A3446 -> COLORREF 0x00BBGGRR)
            let border_col: u32 = 0x0046342A;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &border_col as *const _ as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }
        BOOL(1)
    }

    unsafe {
        let tid = GetCurrentThreadId();
        let _ = EnumThreadWindows(tid, Some(callback), LPARAM(0));
    }
}

#[cfg(not(windows))]
pub fn apply_win32_dwm_chrome() {}
