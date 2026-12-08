//! Refined minimalist dark UI primitives for `ztwk-gui`.
//!
//! Keeps color palette, card styling, sparkline charts, and status pills in one
//! dedicated module so the main application layout stays clean and readable.

use std::collections::VecDeque;

use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};

/// Calm, high-contrast minimalist dark palette.
pub struct Palette;

impl Palette {
    pub const BG_BASE: Color32 = Color32::from_rgb(17, 19, 24);
    pub const SURFACE: Color32 = Color32::from_rgb(24, 27, 35);
    pub const SURFACE_HOVER: Color32 = Color32::from_rgb(31, 35, 46);
    pub const BORDER: Color32 = Color32::from_rgb(41, 47, 61);
    pub const GRAPH_BG: Color32 = Color32::from_rgb(18, 20, 26);

    pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(238, 241, 247);
    pub const MUTED: Color32 = Color32::from_rgb(138, 148, 168);

    pub const ACCENT: Color32 = Color32::from_rgb(96, 165, 250);
    pub const SUCCESS: Color32 = Color32::from_rgb(52, 211, 153);
    pub const WARNING: Color32 = Color32::from_rgb(251, 191, 36);
    pub const DANGER: Color32 = Color32::from_rgb(248, 113, 113);
    pub const NEUTRAL: Color32 = Color32::from_rgb(122, 132, 152);
}

/// Applies the refined dark theme and comfortable spacing globally to `egui`.
pub fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Palette::BG_BASE;
    visuals.window_fill = Palette::SURFACE;
    visuals.faint_bg_color = Palette::SURFACE;
    visuals.extreme_bg_color = Palette::GRAPH_BG;
    visuals.override_text_color = Some(Palette::TEXT_PRIMARY);

    visuals.widgets.noninteractive.bg_fill = Palette::SURFACE;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Palette::BORDER);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = Palette::SURFACE_HOVER;
    visuals.widgets.inactive.weak_bg_fill = Palette::SURFACE_HOVER;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Palette::BORDER);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(40, 46, 61);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(40, 46, 61);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Palette::ACCENT);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = Color32::from_rgb(48, 56, 74);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, Palette::ACCENT);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(96, 165, 250, 48);
    visuals.selection.stroke = Stroke::new(1.0_f32, Palette::ACCENT);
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

/// Elevated dark card container with hairline border and generous inner margin.
pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Palette::SURFACE)
        .stroke(Stroke::new(1.0_f32, Palette::BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(14))
}

/// Selectable preset card container that highlights cleanly when active.
pub fn preset_card_frame(selected: bool, accent: Color32) -> egui::Frame {
    let border = if selected {
        Stroke::new(1.5_f32, accent)
    } else {
        Stroke::new(1.0_f32, Palette::BORDER)
    };
    let fill = if selected {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 18)
    } else {
        Palette::SURFACE
    };

    egui::Frame::new()
        .fill(fill)
        .stroke(border)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(14))
}

/// Renders a sleek real-time sparkline chart for percentage samples (`0.0..=100.0`).
pub fn sparkline(ui: &mut Ui, samples: &VecDeque<f32>, line_color: Color32, height: f32) {
    let desired = Vec2::new(ui.available_width().max(80.0), height);
    let (rect, _response) = ui.allocate_exact_size(desired, Sense::hover());

    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(6), Palette::GRAPH_BG);
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, Palette::BORDER),
        egui::StrokeKind::Inside,
    );

    let mid_y = rect.center().y;
    painter.line_segment(
        [
            Pos2::new(rect.left() + 4.0, mid_y),
            Pos2::new(rect.right() - 4.0, mid_y),
        ],
        Stroke::new(0.5_f32, Color32::from_rgba_unmultiplied(138, 148, 168, 42)),
    );

    if samples.len() < 2 {
        return;
    }

    let inner = rect.shrink2(Vec2::new(4.0, 4.0));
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
        26,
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

    painter.add(egui::Shape::line(points, Stroke::new(1.75_f32, line_color)));
}

/// Renders a slim rounded progress bar.
pub fn slim_bar(ui: &mut Ui, fraction: f32, fill: Color32) {
    let desired = Vec2::new(ui.available_width().max(60.0), 5.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(3), Palette::GRAPH_BG);

    let clamped = fraction.clamp(0.0, 1.0);
    if clamped > 0.0 {
        let fill_rect = Rect::from_min_size(
            rect.min,
            Vec2::new((rect.width() * clamped).max(4.0), rect.height()),
        );
        painter.rect_filled(fill_rect, CornerRadius::same(3), fill);
    }
}

/// Renders a soft tinted pill badge (e.g. `ACTIVE`, `ADMIN`, `SYSTEM`).
pub fn badge(ui: &mut Ui, label: &str, color: Color32) {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 28);
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(0.75_f32, Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 140)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(7, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(10.5).strong().color(color));
        });
}

/// Renders a segmented navigation tab button.
pub fn nav_tab(ui: &mut Ui, label: &str, selected: bool, dot_color: Option<Color32>) -> bool {
    let fill = if selected {
        Color32::from_rgba_unmultiplied(96, 165, 250, 34)
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if selected {
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(96, 165, 250, 150))
    } else {
        Stroke::NONE
    };
    let text_color = if selected {
        Palette::TEXT_PRIMARY
    } else {
        Palette::MUTED
    };

    let mut clicked = false;
    egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(7))
        .inner_margin(egui::Margin::symmetric(12, 5))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if let Some(color) = dot_color {
                    let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    ui.painter().circle_filled(dot_rect.center(), 3.5, color);
                }
                let resp = ui.add(
                    egui::Label::new(RichText::new(label).size(13.0).strong().color(text_color))
                        .sense(Sense::click()),
                );
                if resp.clicked() {
                    clicked = true;
                }
            });
        });

    clicked
}
