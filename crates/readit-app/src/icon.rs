//! The icons of the buttons, drawn with lines so that they are sharp in any
//! screen.

use std::f32::consts::TAU;

use eframe::egui::{
    Painter, Pos2, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};

/// The side of a button.
pub const BUTTON: f32 = 30.0;
/// The side of the square where icons are drawn.
const ICON: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Icon {
    Thumbnails,
    Open,
    Back,
    Search,
    Close,
    Up,
    Down,
    Previous,
    Next,
    Minus,
    Plus,
    FitWidth,
    FitPage,
    FullScreen,
    Help,
    Warning,
}

/// A button without a frame that says what it does when the pointer waits.
/// `is_on` for those that show a state.
pub fn button(ui: &mut Ui, icon: Icon, tip: &str, is_on: bool) -> Response {
    let (area, response) = ui.allocate_exact_size(Vec2::splat(BUTTON), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), tip));
    let visuals = ui.style().interact_selectable(&response, is_on);
    let painter = ui.painter();
    painter.rect_filled(area, visuals.corner_radius, visuals.weak_bg_fill);
    let stroke = Stroke::new(1.5, visuals.fg_stroke.color);
    draw(
        painter,
        icon,
        Rect::from_center_size(area.center(), Vec2::splat(ICON)),
        stroke,
    );
    response.on_hover_text(tip)
}

/// Draws an icon in `area`, a square.
pub fn draw(painter: &Painter, icon: Icon, area: Rect, stroke: Stroke) {
    // Icons are designed in a square of 16.
    let unit = area.width() / 16.0;
    let at = |(x, y): (f32, f32)| area.min + Vec2::new(x, y) * unit;
    let line = |points: &[(f32, f32)]| {
        painter.line(points.iter().copied().map(at).collect(), stroke);
    };
    let frame = |from, to| {
        let frame = Rect::from_min_max(at(from), at(to));
        painter.rect_stroke(frame, 2.0 * unit, stroke, StrokeKind::Middle);
    };
    match icon {
        Icon::Thumbnails => {
            frame((1.0, 2.0), (15.0, 14.0));
            line(&[(6.0, 2.0), (6.0, 14.0)]);
        }
        Icon::Open => line(&[
            (1.0, 13.0),
            (1.0, 3.0),
            (6.0, 3.0),
            (8.0, 5.0),
            (15.0, 5.0),
            (15.0, 13.0),
            (1.0, 13.0),
        ]),
        Icon::Back => {
            line(&[(14.0, 8.0), (2.0, 8.0)]);
            line(&[(7.0, 3.0), (2.0, 8.0), (7.0, 13.0)]);
        }
        Icon::Search => {
            painter.circle_stroke(at((7.0, 7.0)), 4.8 * unit, stroke);
            line(&[(10.5, 10.5), (14.5, 14.5)]);
        }
        Icon::Close => {
            line(&[(3.5, 3.5), (12.5, 12.5)]);
            line(&[(12.5, 3.5), (3.5, 12.5)]);
        }
        Icon::Up => line(&[(3.0, 10.5), (8.0, 5.5), (13.0, 10.5)]),
        Icon::Down => line(&[(3.0, 5.5), (8.0, 10.5), (13.0, 5.5)]),
        Icon::Previous => line(&[(10.0, 3.0), (5.0, 8.0), (10.0, 13.0)]),
        Icon::Next => line(&[(6.0, 3.0), (11.0, 8.0), (6.0, 13.0)]),
        Icon::Minus => line(&[(3.0, 8.0), (13.0, 8.0)]),
        Icon::Plus => {
            line(&[(3.0, 8.0), (13.0, 8.0)]);
            line(&[(8.0, 3.0), (8.0, 13.0)]);
        }
        Icon::FitWidth => {
            line(&[(1.0, 2.0), (1.0, 14.0)]);
            line(&[(15.0, 2.0), (15.0, 14.0)]);
            line(&[(4.0, 8.0), (12.0, 8.0)]);
            line(&[(6.5, 5.5), (4.0, 8.0), (6.5, 10.5)]);
            line(&[(9.5, 5.5), (12.0, 8.0), (9.5, 10.5)]);
        }
        Icon::FitPage => {
            frame((3.0, 1.0), (13.0, 15.0));
            line(&[(8.0, 4.0), (8.0, 12.0)]);
            line(&[(6.0, 6.0), (8.0, 4.0), (10.0, 6.0)]);
            line(&[(6.0, 10.0), (8.0, 12.0), (10.0, 10.0)]);
        }
        Icon::FullScreen => {
            line(&[(2.0, 6.0), (2.0, 2.0), (6.0, 2.0)]);
            line(&[(10.0, 2.0), (14.0, 2.0), (14.0, 6.0)]);
            line(&[(14.0, 10.0), (14.0, 14.0), (10.0, 14.0)]);
            line(&[(6.0, 14.0), (2.0, 14.0), (2.0, 10.0)]);
        }
        Icon::Help => {
            let arc = (0..=12).map(|step| {
                let turn = TAU * (0.5 + step as f32 / 12.0 * 0.62);
                (8.0 + 3.5 * turn.cos(), 5.5 + 3.5 * turn.sin())
            });
            let mark: Vec<(f32, f32)> = arc.chain([(8.0, 10.5)]).collect();
            line(&mark);
            painter.circle_filled(at((8.0, 13.8)), unit, stroke.color);
        }
        Icon::Warning => {
            line(&[(8.0, 2.0), (15.0, 14.0), (1.0, 14.0), (8.0, 2.0)]);
            line(&[(8.0, 6.5), (8.0, 10.0)]);
            painter.circle_filled(at((8.0, 12.0)), 0.8 * unit, stroke.color);
        }
    }
}

/// A sheet with its corner folded, for the window without a document.
pub fn sheet(painter: &Painter, center: Pos2, height: f32, stroke: Stroke) {
    let half = Vec2::new(height * 0.38, height / 2.0);
    let fold = height * 0.22;
    let at = |x: f32, y: f32| center + Vec2::new(x, y);
    let outline = vec![
        at(half.x - fold, -half.y),
        at(half.x, -half.y + fold),
        at(half.x, half.y),
        at(-half.x, half.y),
        at(-half.x, -half.y),
        at(half.x - fold, -half.y),
        at(half.x - fold, -half.y + fold),
        at(half.x, -half.y + fold),
    ];
    painter.line(outline, stroke);
    for row in 0..3 {
        let y = height * (0.02 + 0.13 * row as f32);
        let end = if row == 2 { 0.05 } else { half.x * 0.55 };
        painter.line(vec![at(-half.x * 0.55, y), at(end, y)], stroke);
    }
}
