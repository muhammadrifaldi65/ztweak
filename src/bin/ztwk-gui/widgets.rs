//! Sharp, crisp pro-utility dark UI primitives modeled after clean technical monitors.
//!
//! Zero textures, zero external fonts, and low-radius crisp 1px borders keep rendering
//! ultra-lightweight (~0% idle CPU/GPU) while looking razor-sharp.

use std::collections::VecDeque;

use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};

/// Crisp technical dark color palette.
pub struct Palette;

impl Palette {
    pub const BG_BASE: Color32 = Color32::from_rgb(13, 16, 23);
    pub const HEADER_BG: Color32 = Color32::from_rgb(17, 21, 30);
    pub const SURFACE: Color32 = Color32::from_rgb(19, 23, 33);
    pub const SURFACE_ALT: Color32 = Color32::from_rgb(24, 30, 42);
    pub const ROW_SELECTED: Color32 = Color32::from_rgb(22, 36, 56);
    pub const GRAPH_BG: Color32 = Color32::from_rgb(11, 14, 20);
    pub const BORDER: Color32 = Color32::from_rgb(36, 44, 59);
    pub const BORDER_STRONG: Color32 = Color32::from_rgb(54, 65, 86);

    pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(232, 237, 245);
    pub const MUTED: Color32 = Color32::from_rgb(132, 143, 164);

    pub const ACCENT: Color32 = Color32::from_rgb(120, 200, 250);
    pub const ACCENT_LINE: Color32 = Color32::from_rgb(76, 175, 240);
    pub const SUCCESS: Color32 = Color32::from_rgb(46, 196, 98);
    pub const WARNING: Color32 = Color32::from_rgb(232, 178, 56);
    pub const DANGER: Color32 = Color32::from_rgb(196, 38, 46);
    pub const NEUTRAL: Color32 = Color32::from_rgb(122, 134, 156);
}

/// Applies the crisp, sharp-cornered technical dark theme globally.
pub fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Palette::BG_BASE;
    visuals.window_fill = Palette::SURFACE;
    visuals.window_stroke = Stroke::new(1.0_f32, Palette::BORDER_STRONG);
    visuals.window_corner_radius = CornerRadius::same(4);
    visuals.faint_bg_color = Palette::SURFACE;
    visuals.extreme_bg_color = Palette::GRAPH_BG;
    visuals.override_text_color = Some(Palette::TEXT_PRIMARY);

    let r = CornerRadius::same(3);
    visuals.widgets.noninteractive.bg_fill = Palette::SURFACE;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Palette::BORDER);
    visuals.widgets.noninteractive.corner_radius = r;

    visuals.widgets.inactive.bg_fill = Palette::SURFACE_ALT;
    visuals.widgets.inactive.weak_bg_fill = Palette::SURFACE_ALT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Palette::BORDER);
    visuals.widgets.inactive.corner_radius = r;

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(32, 40, 56);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(32, 40, 56);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Palette::ACCENT_LINE);
    visuals.widgets.hovered.corner_radius = r;

    visuals.widgets.active.bg_fill = Color32::from_rgb(38, 49, 68);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, Palette::ACCENT);
    visuals.widgets.active.corner_radius = r;

    visuals.selection.bg_fill = Palette::ROW_SELECTED;
    visuals.selection.stroke = Stroke::new(1.0_f32, Palette::ACCENT_LINE);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.interact_size.y = 24.0;
    ctx.set_style(style);
}

/// Selects a semantic status color based on utilization percentage (0..100).
pub fn load_color(percent: f32) -> Color32 {
    if percent >= 85.0 {
        Palette::DANGER
    } else if percent >= 70.0 {
        Palette::WARNING
    } else {
        Palette::SUCCESS
    }
}

/// Crisp sharp-bordered card container.
pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Palette::SURFACE)
        .stroke(Stroke::new(1.0_f32, Palette::BORDER))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(egui::Margin::same(12))
}

/// Selectable preset card container with crisp accent border when active.
pub fn preset_card_frame(selected: bool, accent: Color32) -> egui::Frame {
    let border = if selected {
        Stroke::new(1.25_f32, accent)
    } else {
        Stroke::new(1.0_f32, Palette::BORDER)
    };
    let fill = if selected {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 14)
    } else {
        Palette::SURFACE
    };

    egui::Frame::new()
        .fill(fill)
        .stroke(border)
        .corner_radius(CornerRadius::same(3))
        .inner_margin(egui::Margin::same(14))
}

/// Renders a crisp technical sparkline chart with faint horizontal gridlines.
pub fn sparkline(ui: &mut Ui, samples: &VecDeque<f32>, line_color: Color32, height: f32) {
    let desired = Vec2::new(ui.available_width().max(80.0), height);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());

    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(2), Palette::GRAPH_BG);
    painter.rect_stroke(
        rect,
        CornerRadius::same(2),
        Stroke::new(1.0_f32, Palette::BORDER),
        egui::StrokeKind::Inside,
    );

    // Subtle horizontal 25% / 50% / 75% reference grid lines.
    let grid_stroke = Stroke::new(0.5_f32, Color32::from_rgba_unmultiplied(132, 143, 164, 30));
    for frac in [0.25_f32, 0.50, 0.75] {
        let y = rect.top() + rect.height() * frac;
        painter.line_segment(
            [Pos2::new(rect.left() + 1.0, y), Pos2::new(rect.right() - 1.0, y)],
            grid_stroke,
        );
    }

    if samples.len() < 2 {
        return;
    }

    let inner = rect.shrink2(Vec2::new(3.0, 3.0));
    let count = samples.len();
    let x_step = inner.width() / (count - 1) as f32;

    let points: Vec<Pos2> = samples
        .iter()
        .enumerate()
        .map(|(i, &val)| {
            let x = inner.left() + i as f32 * x_step;
            let norm = (val / 100.0).clamp(0.0, 1.0);
            let y = inner.bottom() - norm * inner.height();
            Pos2::new(x, y)
        })
        .collect();

    let fill_color = Color32::from_rgba_unmultiplied(
        line_color.r(),
        line_color.g(),
        line_color.b(),
        22,
    );
    for pair in points.windows(2) {
        let p0 = pair[0];
        let p1 = pair[1];
        let poly = vec![
            p0,
            p1,
            Pos2::new(p1.x, inner.bottom()),
            Pos2::new(p0.x, inner.bottom()),
        ];
        painter.add(egui::Shape::convex_polygon(poly, fill_color, Stroke::NONE));
    }

    painter.add(egui::Shape::line(points, Stroke::new(1.5_f32, line_color)));
}

/// Renders a crisp bordered horizontal progress meter (used in the RAM Fisik card).
pub fn meter_bar(ui: &mut Ui, fraction: f32, fill: Color32, height: f32) {
    let desired = Vec2::new(ui.available_width().max(60.0), height);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(2), Palette::GRAPH_BG);
    painter.rect_stroke(
        rect,
        CornerRadius::same(2),
        Stroke::new(1.0_f32, Palette::BORDER),
        egui::StrokeKind::Inside,
    );

    let inner = rect.shrink(2.0);
    let clamped = fraction.clamp(0.0, 1.0);
    if clamped > 0.0 {
        let fill_rect = Rect::from_min_size(
            inner.min,
            Vec2::new((inner.width() * clamped).max(3.0), inner.height()),
        );
        painter.rect_filled(fill_rect, CornerRadius::same(1), fill);
    }
}

/// Renders a crisp filled rectangular status badge (e.g. `AKTIF`, `SOFT`, `ADAPTIVE HARD`).
pub fn badge_solid(ui: &mut Ui, label: &str, bg: Color32, text: Color32) {
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(10.5).strong().color(text));
        });
}

/// Renders a crisp outlined tag badge.
pub fn badge_outline(ui: &mut Ui, label: &str, color: Color32) {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 20);
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 150),
        ))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(10.5).strong().color(color));
        });
}

/// Renders a sharp navigation tab button with subtle active background + bottom indicator line.
pub fn nav_tab(ui: &mut Ui, label: &str, selected: bool, dot_color: Option<Color32>) -> bool {
    let fill = if selected {
        Color32::from_rgb(26, 36, 52)
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if selected {
        Stroke::new(1.0_f32, Color32::from_rgb(56, 90, 132))
    } else {
        Stroke::NONE
    };
    let text_color = if selected {
        Palette::ACCENT
    } else {
        Palette::MUTED
    };

    let mut clicked = false;
    let frame_resp = egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin::symmetric(12, 5))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if let Some(color) = dot_color {
                    let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    ui.painter().circle_filled(dot_rect.center(), 3.5, color);
                }
                let resp = ui.add(
                    egui::Label::new(RichText::new(label).size(12.5).strong().color(text_color))
                        .sense(Sense::click()),
                );
                if resp.clicked() {
                    clicked = true;
                }
            });
        });

    if selected {
        let r = frame_resp.response.rect;
        ui.painter().line_segment(
            [
                Pos2::new(r.left() + 1.0, r.bottom()),
                Pos2::new(r.right() - 1.0, r.bottom()),
            ],
            Stroke::new(2.0_f32, Palette::ACCENT_LINE),
        );
    }

    clicked
}
