use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2};

/// Draws a crisp DPI-independent vector folder icon (open or closed) using `egui::Painter`.
pub fn draw_folder_icon(painter: &Painter, center: Pos2, is_open: bool, color: Color32) {
    let w = 13.5;
    let h = 10.5;
    let left = center.x - w * 0.5;
    let top = center.y - h * 0.5;

    let tab_col = darken(color, 0.80);
    let back_col = darken(color, 0.72);
    let front_col = if is_open { lighten(color, 1.08) } else { color };
    let hi_col = Color32::from_rgba_unmultiplied(255, 255, 255, 65);

    // Top-left folder tab
    let tab_rect = Rect::from_min_size(Pos2::new(left, top), Vec2::new(5.6, 3.0));
    painter.rect_filled(
        tab_rect,
        CornerRadius {
            nw: 2,
            ne: 2,
            sw: 0,
            se: 0,
        },
        tab_col,
    );

    // Back body
    let body_rect = Rect::from_min_size(Pos2::new(left, top + 2.0), Vec2::new(w, h - 2.0));
    painter.rect_filled(body_rect, CornerRadius::same(2), back_col);

    if is_open {
        // Slightly opened front flap (angled feel via trapezoid convex polygon)
        let flap = vec![
            Pos2::new(left + 1.2, top + 4.2),
            Pos2::new(left + w + 0.6, top + 4.2),
            Pos2::new(left + w - 0.6, top + h),
            Pos2::new(left, top + h),
        ];
        painter.add(egui::Shape::convex_polygon(flap, front_col, Stroke::NONE));
        painter.line_segment(
            [
                Pos2::new(left + 1.5, top + 4.6),
                Pos2::new(left + w - 0.2, top + 4.6),
            ],
            Stroke::new(0.8, hi_col),
        );
    } else {
        // Closed front face with subtle top rim highlight
        let front_rect = Rect::from_min_size(Pos2::new(left, top + 3.2), Vec2::new(w, h - 3.2));
        painter.rect_filled(front_rect, CornerRadius::same(2), front_col);
        painter.line_segment(
            [
                Pos2::new(left + 1.2, top + 3.7),
                Pos2::new(left + w - 1.2, top + 3.7),
            ],
            Stroke::new(0.8, hi_col),
        );
    }
}

/// Draws a crisp vector document/file icon with a folded top-right dog-ear corner
/// and color-coded file-type accent.
pub fn draw_file_icon(painter: &Painter, center: Pos2, accent_color: Color32, dark_mode: bool) {
    let w = 10.2;
    let h = 12.6;
    let fold = 3.4;
    let left = center.x - w * 0.5;
    let right = left + w;
    let top = center.y - h * 0.5;
    let bottom = top + h;

    let page_fill = if dark_mode {
        Color32::from_rgb(38, 44, 58)
    } else {
        Color32::from_rgb(248, 250, 252)
    };
    let page_border = if dark_mode {
        Color32::from_rgb(92, 104, 128)
    } else {
        Color32::from_rgb(148, 163, 184)
    };

    // Main 5-point page polygon (cut top-right corner)
    let page = vec![
        Pos2::new(left, top),
        Pos2::new(right - fold, top),
        Pos2::new(right, top + fold),
        Pos2::new(right, bottom),
        Pos2::new(left, bottom),
    ];
    painter.add(egui::Shape::convex_polygon(
        page,
        page_fill,
        Stroke::new(0.9, page_border),
    ));

    // Folded dog-ear corner triangle
    let ear = vec![
        Pos2::new(right - fold, top),
        Pos2::new(right, top + fold),
        Pos2::new(right - fold, top + fold),
    ];
    painter.add(egui::Shape::convex_polygon(ear, page_border, Stroke::NONE));

    // Vivid color-coded band at bottom of the document
    let band = Rect::from_min_max(
        Pos2::new(left + 1.2, bottom - 4.2),
        Pos2::new(right - 1.2, bottom - 1.2),
    );
    painter.rect_filled(band, CornerRadius::same(1), accent_color);

    // Tiny text line detail above the band
    let line_col = if dark_mode {
        Color32::from_rgba_unmultiplied(200, 212, 232, 110)
    } else {
        Color32::from_rgba_unmultiplied(100, 116, 139, 130)
    };
    painter.line_segment(
        [
            Pos2::new(left + 2.0, top + 5.2),
            Pos2::new(right - 2.4, top + 5.2),
        ],
        Stroke::new(0.9, line_col),
    );
}

/// Draws a sharp classic Windows/WizTree-style boxed `[+]` / `[-]` tree disclosure toggle.
pub fn draw_tree_box(
    painter: &Painter,
    center: Pos2,
    expanded: bool,
    border_col: Color32,
    fg_col: Color32,
) {
    let r = Rect::from_center_size(center, Vec2::splat(9.5));
    painter.rect_stroke(
        r,
        CornerRadius::same(1),
        Stroke::new(1.0, border_col),
        StrokeKind::Inside,
    );
    // Horizontal minus bar
    painter.line_segment(
        [
            Pos2::new(center.x - 2.6, center.y),
            Pos2::new(center.x + 2.6, center.y),
        ],
        Stroke::new(1.2, fg_col),
    );
    if !expanded {
        // Vertical plus bar
        painter.line_segment(
            [
                Pos2::new(center.x, center.y - 2.6),
                Pos2::new(center.x, center.y + 2.6),
            ],
            Stroke::new(1.2, fg_col),
        );
    }
}

/// Draws a small crisp square swatch with a subtle 1px border (for File Types legend).
pub fn draw_color_swatch(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let r = Rect::from_center_size(center, Vec2::splat(size));
    painter.rect_filled(r, CornerRadius::same(2), color);
    painter.rect_stroke(
        r,
        CornerRadius::same(2),
        Stroke::new(0.7, Color32::from_rgba_unmultiplied(255, 255, 255, 55)),
        StrokeKind::Inside,
    );
}

/// Draws a crisp vector SSD / hard-drive icon (used on Welcome screen drive cards).
pub fn draw_drive_icon(painter: &Painter, center: Pos2, accent: Color32, dark_mode: bool) {
    let body = Rect::from_center_size(center, Vec2::new(16.0, 11.0));
    let fill = if dark_mode {
        Color32::from_rgb(38, 46, 62)
    } else {
        Color32::from_rgb(226, 232, 240)
    };
    let border = Color32::from_rgb(100, 116, 139);
    painter.rect_filled(body, CornerRadius::same(2), fill);
    painter.rect_stroke(
        body,
        CornerRadius::same(2),
        Stroke::new(1.1, border),
        StrokeKind::Inside,
    );

    // Lower front bezel strip
    let bezel = Rect::from_min_max(
        Pos2::new(body.min.x + 1.0, body.max.y - 4.0),
        Pos2::new(body.max.x - 1.0, body.max.y - 1.0),
    );
    painter.rect_filled(
        bezel,
        CornerRadius::same(1),
        if dark_mode {
            Color32::from_rgb(24, 29, 40)
        } else {
            Color32::from_rgb(203, 213, 225)
        },
    );

    // Status LED dot on right side of bezel
    painter.circle_filled(Pos2::new(body.max.x - 3.6, body.max.y - 2.5), 1.3, accent);
    // Drive slot line on left side of bezel
    painter.line_segment(
        [
            Pos2::new(body.min.x + 2.8, body.max.y - 2.5),
            Pos2::new(body.min.x + 7.5, body.max.y - 2.5),
        ],
        Stroke::new(1.0, border),
    );
}

/// Draws a crisp vector lightning bolt icon (for Raw NTFS MFT Admin banner — zero Unicode glyph boxes!).
#[cfg(windows)]
pub fn draw_bolt_icon(painter: &Painter, center: Pos2, color: Color32) {
    let cx = center.x;
    let cy = center.y;
    let top_tri = vec![
        Pos2::new(cx + 1.2, cy - 6.5),
        Pos2::new(cx - 4.5, cy + 0.6),
        Pos2::new(cx + 0.6, cy + 0.6),
    ];
    let bot_tri = vec![
        Pos2::new(cx - 0.6, cy - 0.6),
        Pos2::new(cx + 4.5, cy - 0.6),
        Pos2::new(cx - 1.2, cy + 6.5),
    ];
    painter.add(egui::Shape::convex_polygon(top_tri, color, Stroke::NONE));
    painter.add(egui::Shape::convex_polygon(bot_tri, color, Stroke::NONE));
}

#[inline]
fn darken(c: Color32, factor: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        ((c.r() as f32) * factor).clamp(0.0, 255.0) as u8,
        ((c.g() as f32) * factor).clamp(0.0, 255.0) as u8,
        ((c.b() as f32) * factor).clamp(0.0, 255.0) as u8,
        c.a(),
    )
}

#[inline]
fn lighten(c: Color32, factor: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        ((c.r() as f32) * factor).clamp(0.0, 255.0) as u8,
        ((c.g() as f32) * factor).clamp(0.0, 255.0) as u8,
        ((c.b() as f32) * factor).clamp(0.0, 255.0) as u8,
        c.a(),
    )
}
