//! The look of the window: quiet, so that the document stands out. Light or
//! dark as the system asks.

use eframe::egui::{Color32, Context, CornerRadius, Shadow, Stroke, Style, Theme, Vec2, Visuals};

/// The height of the bar.
pub const BAR: f32 = 42.0;

struct Palette {
    /// Behind the pages.
    canvas: Color32,
    /// The bar and the thumbnails.
    panel: Color32,
    line: Color32,
    text: Color32,
    strong_text: Color32,
    /// Behind what the pointer is over, and what it presses.
    hover: Color32,
    press: Color32,
    accent: Color32,
    /// Behind what is on.
    accent_fill: Color32,
}

const LIGHT: Palette = Palette {
    canvas: Color32::from_rgb(236, 237, 240),
    panel: Color32::from_rgb(252, 252, 253),
    line: Color32::from_rgb(222, 224, 228),
    text: Color32::from_rgb(75, 80, 88),
    strong_text: Color32::from_rgb(24, 26, 30),
    hover: Color32::from_rgb(238, 239, 242),
    press: Color32::from_rgb(226, 228, 232),
    accent: Color32::from_rgb(37, 99, 235),
    accent_fill: Color32::from_rgb(226, 235, 254),
};

const DARK: Palette = Palette {
    canvas: Color32::from_rgb(24, 25, 27),
    panel: Color32::from_rgb(33, 34, 37),
    line: Color32::from_rgb(50, 52, 56),
    text: Color32::from_rgb(178, 182, 189),
    strong_text: Color32::from_rgb(240, 241, 243),
    hover: Color32::from_rgb(47, 49, 53),
    press: Color32::from_rgb(60, 62, 67),
    accent: Color32::from_rgb(122, 162, 255),
    accent_fill: Color32::from_rgb(43, 55, 86),
};

/// Gives the window its look.
pub fn apply(ctx: &Context) {
    ctx.style_mut_of(Theme::Light, |style| set(style, Visuals::light(), &LIGHT));
    ctx.style_mut_of(Theme::Dark, |style| set(style, Visuals::dark(), &DARK));
}

fn set(style: &mut Style, mut visuals: Visuals, palette: &Palette) {
    let radius = CornerRadius::same(7);
    let widgets = &mut visuals.widgets;
    for (widget, fill, text) in [
        (&mut widgets.noninteractive, palette.panel, palette.text),
        (&mut widgets.inactive, Color32::TRANSPARENT, palette.text),
        (&mut widgets.hovered, palette.hover, palette.strong_text),
        (&mut widgets.active, palette.press, palette.strong_text),
        (&mut widgets.open, palette.hover, palette.strong_text),
    ] {
        widget.weak_bg_fill = fill;
        widget.bg_stroke = Stroke::NONE;
        widget.fg_stroke = Stroke::new(1.0, text);
        widget.corner_radius = radius;
        widget.expansion = 0.0;
    }
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette.line);
    visuals.selection.bg_fill = palette.accent_fill;
    visuals.selection.stroke = Stroke::new(1.0, palette.accent);
    visuals.panel_fill = palette.panel;
    visuals.window_fill = palette.panel;
    visuals.window_stroke = Stroke::new(1.0, palette.line);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.extreme_bg_color = palette.canvas;
    style.visuals = visuals;
    // It would darken the edges of the pages.
    style.spacing.scroll.fade.strength = 0.0;
    style.spacing.item_spacing = Vec2::new(4.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 6.0);
}

/// Over what a search finds, and over the match chosen. Pages are white.
pub const FOUND: Color32 = Color32::from_rgba_unmultiplied_const(255, 208, 0, 90);
pub const FOUND_CURRENT: Color32 = Color32::from_rgba_unmultiplied_const(255, 120, 0, 130);
/// Over the text chosen.
pub const SELECTED: Color32 = Color32::from_rgba_unmultiplied_const(37, 99, 235, 80);
/// Over the link under the pointer.
pub const LINK: Color32 = Color32::from_rgba_unmultiplied_const(37, 99, 235, 36);

/// Around each page, so that it stands out from the canvas.
pub const PAGE_SHADOW: Shadow = Shadow {
    offset: [0, 1],
    blur: 10,
    spread: 0,
    color: Color32::from_black_alpha(48),
};
