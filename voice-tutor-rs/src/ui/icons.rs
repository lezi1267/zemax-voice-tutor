use eframe::egui::{self, Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2};
use std::f32::consts::PI;

/// Custom geometric vector icons drawn directly via egui::Painter (1.4–1.6px optical linework).
/// Replaces inconsistent monochrome Unicode emoji glyphs with crisp, pixel-aligned shapes.

/// Precision biconvex optical lens emblem with converging focal rays.
pub fn draw_optical_emblem(painter: &Painter, rect: Rect, accent: Color32, pulse: f32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.5;

    // Subtle circular optical reticle frame
    painter.circle_filled(
        c,
        r,
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 20),
    );
    painter.circle_stroke(
        c,
        r - 0.5,
        Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 85),
        ),
    );

    // Biconvex lens contour (left arc + right arc)
    let lens_x = c.x - r * 0.14;
    let half_h = r * 0.58;
    let bulge = r * 0.28;
    let mut pts_l = Vec::with_capacity(9);
    let mut pts_r = Vec::with_capacity(9);
    for i in 0..=8 {
        let t = i as f32 / 8.0; // 0..1
        let y = c.y - half_h + t * 2.0 * half_h;
        let curve = (t * PI).sin() * bulge;
        pts_l.push(Pos2::new(lens_x - curve, y));
        pts_r.push(Pos2::new(lens_x + curve, y));
    }
    let lens_stroke = Stroke::new(1.35_f32, Color32::from_rgb(138, 210, 255));
    painter.add(Shape::line(pts_l, lens_stroke));
    painter.add(Shape::line(pts_r, lens_stroke));

    // Refracted rays converging to focal spot on right
    let focus = Pos2::new(c.x + r * 0.54, c.y);
    let ray_stroke = Stroke::new(1.15_f32, accent);
    painter.line_segment([Pos2::new(lens_x, c.y - half_h * 0.52), focus], ray_stroke);
    painter.line_segment([Pos2::new(lens_x, c.y + half_h * 0.52), focus], ray_stroke);

    // Breathing focal spot
    let spot_r = 1.7 + pulse * 0.7;
    painter.circle_filled(
        focus,
        spot_r + 1.4,
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 65),
    );
    painter.circle_filled(focus, spot_r, accent);
}

/// Small optical lens dot used beside assistant message header.
pub fn draw_tutor_mark(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    painter.circle_filled(
        center,
        radius,
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 36),
    );
    painter.circle_stroke(center, radius, Stroke::new(1.1_f32, color));
    painter.circle_filled(center, radius * 0.42, color);
}

/// Pushpin icon for Always-On-Top toggle.
pub fn draw_pin(painter: &Painter, rect: Rect, color: Color32, pinned: bool) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.42;
    let stroke = Stroke::new(1.4_f32, color);

    // Pin head & body angled 45 deg
    let head = Pos2::new(c.x + s * 0.48, c.y - s * 0.48);
    let collar = Pos2::new(c.x - s * 0.05, c.y + s * 0.05);
    let tip = Pos2::new(c.x - s * 0.65, c.y + s * 0.65);

    // Top bar perpendicular to diagonal
    painter.line_segment(
        [
            Pos2::new(head.x - s * 0.34, head.y - s * 0.34),
            Pos2::new(head.x + s * 0.34, head.y + s * 0.34),
        ],
        stroke,
    );
    // Collar bar
    painter.line_segment(
        [
            Pos2::new(collar.x - s * 0.46, collar.y - s * 0.46),
            Pos2::new(collar.x + s * 0.46, collar.y + s * 0.46),
        ],
        stroke,
    );
    // Stem connecting head and collar
    painter.line_segment([head, collar], Stroke::new(if pinned { 2.4_f32 } else { 1.4_f32 }, color));
    // Needle tip
    painter.line_segment([collar, tip], stroke);
}

/// Clean open-book / syllabus icon for Lessons drawer.
pub fn draw_lessons(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let w = rect.width() * 0.42;
    let h = rect.height() * 0.34;
    let stroke = Stroke::new(1.35_f32, color);

    // Left page
    painter.add(Shape::line(
        vec![
            Pos2::new(c.x, c.y - h * 0.65),
            Pos2::new(c.x - w, c.y - h * 0.95),
            Pos2::new(c.x - w, c.y + h * 0.78),
            Pos2::new(c.x, c.y + h),
        ],
        stroke,
    ));
    // Right page
    painter.add(Shape::line(
        vec![
            Pos2::new(c.x, c.y - h * 0.65),
            Pos2::new(c.x + w, c.y - h * 0.95),
            Pos2::new(c.x + w, c.y + h * 0.78),
            Pos2::new(c.x, c.y + h),
        ],
        stroke,
    ));
    // Spine
    painter.line_segment(
        [Pos2::new(c.x, c.y - h * 0.65), Pos2::new(c.x, c.y + h)],
        stroke,
    );
}

/// Zemax optical prism / link node icon.
pub fn draw_zemax_link(painter: &Painter, rect: Rect, color: Color32, connected: bool) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.38;
    let stroke = Stroke::new(1.35_f32, color);

    // Crisp equilateral optical prism triangle
    let p_top = Pos2::new(c.x, c.y - r);
    let p_bl = Pos2::new(c.x - r * 0.92, c.y + r * 0.72);
    let p_br = Pos2::new(c.x + r * 0.92, c.y + r * 0.72);
    if connected {
        painter.add(Shape::convex_polygon(
            vec![p_top, p_br, p_bl],
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 34),
            stroke,
        ));
    } else {
        painter.add(Shape::closed_line(vec![p_top, p_br, p_bl], stroke));
    }
    // Horizontal incident/refracted beam
    painter.line_segment(
        [Pos2::new(c.x - r * 1.15, c.y + r * 0.1), Pos2::new(c.x + r * 1.15, c.y - r * 0.12)],
        Stroke::new(1.15_f32, color),
    );
}

/// Microphone capsule icon (with crisp diagonal slash when muted).
pub fn draw_mic(painter: &Painter, rect: Rect, color: Color32, muted: bool) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.44;
    let stroke = Stroke::new(1.4_f32, color);

    // Capsule body
    let cap = Rect::from_center_size(
        Pos2::new(c.x, c.y - s * 0.24),
        Vec2::new(s * 0.68, s * 1.05),
    );
    painter.rect_stroke(cap, s * 0.34, stroke, egui::StrokeKind::Middle);

    // U-shaped cradle arc
    let arc_r = s * 0.64;
    let arc_cy = c.y - s * 0.05;
    let mut arc_pts = Vec::with_capacity(9);
    for i in 0..=8 {
        let a = PI * (i as f32 / 8.0); // 0..PI (bottom half)
        arc_pts.push(Pos2::new(c.x + a.cos() * arc_r, arc_cy + a.sin() * arc_r));
    }
    painter.add(Shape::line(arc_pts, stroke));

    // Stem + base
    painter.line_segment(
        [
            Pos2::new(c.x, arc_cy + arc_r),
            Pos2::new(c.x, c.y + s * 0.92),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(c.x - s * 0.42, c.y + s * 0.92),
            Pos2::new(c.x + s * 0.42, c.y + s * 0.92),
        ],
        stroke,
    );

    if muted {
        painter.line_segment(
            [
                Pos2::new(c.x - s * 0.85, c.y - s * 0.82),
                Pos2::new(c.x + s * 0.85, c.y + s * 0.82),
            ],
            Stroke::new(1.6_f32, color),
        );
    }
}

/// Acoustic shield icon for Echo Guard.
pub fn draw_shield(painter: &Painter, rect: Rect, color: Color32, active: bool) {
    let c = rect.center();
    let w = rect.width() * 0.36;
    let h = rect.height() * 0.42;
    let pts = vec![
        Pos2::new(c.x, c.y - h),
        Pos2::new(c.x + w, c.y - h * 0.58),
        Pos2::new(c.x + w * 0.82, c.y + h * 0.32),
        Pos2::new(c.x, c.y + h),
        Pos2::new(c.x - w * 0.82, c.y + h * 0.32),
        Pos2::new(c.x - w, c.y - h * 0.58),
    ];
    let stroke = Stroke::new(1.35_f32, color);
    if active {
        painter.add(Shape::convex_polygon(
            pts,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 36),
            stroke,
        ));
        // Tiny checkmark inside active shield
        painter.add(Shape::line(
            vec![
                Pos2::new(c.x - w * 0.38, c.y + h * 0.02),
                Pos2::new(c.x - w * 0.08, c.y + h * 0.34),
                Pos2::new(c.x + w * 0.44, c.y - h * 0.24),
            ],
            Stroke::new(1.35_f32, color),
        ));
    } else {
        painter.add(Shape::closed_line(pts, stroke));
    }
}

/// Crisp upward-right send arrow icon.
pub fn draw_send_arrow(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.34;
    let stroke = Stroke::new(1.65_f32, color);
    painter.line_segment(
        [Pos2::new(c.x, c.y + s), Pos2::new(c.x, c.y - s)],
        stroke,
    );
    painter.add(Shape::line(
        vec![
            Pos2::new(c.x - s * 0.82, c.y - s * 0.15),
            Pos2::new(c.x, c.y - s),
            Pos2::new(c.x + s * 0.82, c.y - s * 0.15),
        ],
        stroke,
    ));
}

/// Rounded square stop icon for Interrupt button.
pub fn draw_stop_square(painter: &Painter, rect: Rect, color: Color32) {
    let s = rect.width().min(rect.height()) * 0.56;
    let sq = Rect::from_center_size(rect.center(), Vec2::splat(s));
    painter.rect_filled(sq, 1.3, color);
}

/// Minimalist trash/reset icon for Clear Chat.
pub fn draw_clear(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let w = rect.width() * 0.34;
    let h = rect.height() * 0.38;
    let stroke = Stroke::new(1.3_f32, color);

    // Lid
    painter.line_segment(
        [Pos2::new(c.x - w * 1.15, c.y - h * 0.55), Pos2::new(c.x + w * 1.15, c.y - h * 0.55)],
        stroke,
    );
    painter.line_segment(
        [Pos2::new(c.x - w * 0.42, c.y - h * 0.92), Pos2::new(c.x + w * 0.42, c.y - h * 0.92)],
        stroke,
    );
    // Bin body
    painter.add(Shape::line(
        vec![
            Pos2::new(c.x - w * 0.85, c.y - h * 0.55),
            Pos2::new(c.x - w * 0.68, c.y + h * 0.9),
            Pos2::new(c.x + w * 0.68, c.y + h * 0.9),
            Pos2::new(c.x + w * 0.85, c.y - h * 0.55),
        ],
        stroke,
    ));
}

/// Crisp checkmark icon for completed lessons / copied feedback.
pub fn draw_check(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.36;
    painter.add(Shape::line(
        vec![
            Pos2::new(c.x - s * 0.88, c.y + s * 0.05),
            Pos2::new(c.x - s * 0.2, c.y + s * 0.72),
            Pos2::new(c.x + s * 0.95, c.y - s * 0.62),
        ],
        Stroke::new(1.6_f32, color),
    ));
}

/// Tiny copy icon (overlapping sheets) for assistant replies.
pub fn draw_copy(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.34;
    let stroke = Stroke::new(1.2_f32, color);
    let front = Rect::from_center_size(Pos2::new(c.x + s * 0.22, c.y + s * 0.22), Vec2::new(s * 1.35, s * 1.55));
    painter.rect_stroke(front, 1.8, stroke, egui::StrokeKind::Middle);
    painter.add(Shape::line(
        vec![
            Pos2::new(front.left() - s * 0.42, front.bottom() - s * 0.42),
            Pos2::new(front.left() - s * 0.42, front.top() - s * 0.42),
            Pos2::new(front.right() - s * 0.42, front.top() - s * 0.42),
        ],
        stroke,
    ));
}

/// Window minimize horizontal bar.
pub fn draw_minimize(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let half = rect.width() * 0.26;
    painter.line_segment(
        [Pos2::new(c.x - half, c.y + 0.5), Pos2::new(c.x + half, c.y + 0.5)],
        Stroke::new(1.4_f32, color),
    );
}

/// Window close X mark.
pub fn draw_close(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let half = rect.width().min(rect.height()) * 0.23;
    let stroke = Stroke::new(1.45_f32, color);
    painter.line_segment(
        [Pos2::new(c.x - half, c.y - half), Pos2::new(c.x + half, c.y + half)],
        stroke,
    );
    painter.line_segment(
        [Pos2::new(c.x + half, c.y - half), Pos2::new(c.x - half, c.y + half)],
        stroke,
    );
}

/// Small chevron pointing down or up.
pub fn draw_chevron(painter: &Painter, rect: Rect, color: Color32, expanded: bool) {
    let c = rect.center();
    let w = rect.width() * 0.28;
    let h = rect.height() * 0.16;
    let dir = if expanded { -1.0 } else { 1.0 };
    painter.add(Shape::line(
        vec![
            Pos2::new(c.x - w, c.y - h * dir),
            Pos2::new(c.x, c.y + h * dir),
            Pos2::new(c.x + w, c.y - h * dir),
        ],
        Stroke::new(1.4_f32, color),
    ));
}

/// Optical viewfinder reticle + document outline for Drag-and-Drop overlay.
pub fn draw_drop_reticle(painter: &Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(2.0_f32, color);
    let corner = 18.0;
    // Four precision corner brackets
    let tl = rect.left_top();
    let tr = rect.right_top();
    let bl = rect.left_bottom();
    let br = rect.right_bottom();

    painter.add(Shape::line(vec![Pos2::new(tl.x, tl.y + corner), tl, Pos2::new(tl.x + corner, tl.y)], stroke));
    painter.add(Shape::line(vec![Pos2::new(tr.x - corner, tr.y), tr, Pos2::new(tr.x, tr.y + corner)], stroke));
    painter.add(Shape::line(vec![Pos2::new(bl.x, bl.y - corner), bl, Pos2::new(bl.x + corner, bl.y)], stroke));
    painter.add(Shape::line(vec![Pos2::new(br.x - corner, br.y), br, Pos2::new(br.x, br.y - corner)], stroke));
}
