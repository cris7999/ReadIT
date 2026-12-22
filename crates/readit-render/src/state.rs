//! The graphics state (ISO 32000-2 §8.4): what `q` saves and `Q` restores.

use std::sync::Arc;

use crate::color::ColorSpace;
use crate::display_list::{Color, LineCap, LineJoin, StrokeStyle};
use crate::geometry::Matrix;
use crate::text::TextStyle;

/// By their number in a file.
const LINE_CAPS: [LineCap; 3] = [LineCap::Butt, LineCap::Round, LineCap::Square];
const LINE_JOINS: [LineJoin; 3] = [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel];

#[derive(Clone)]
pub(crate) struct State {
    /// From the current coordinates to the page.
    pub(crate) matrix: Matrix,
    pub(crate) fill: Ink,
    pub(crate) stroke: Ink,
    pub(crate) style: Arc<StrokeStyle>,
    pub(crate) text: TextStyle,
    /// How many clips are open.
    pub(crate) clips: usize,
}

impl State {
    pub(crate) fn new(matrix: Matrix) -> Self {
        Self {
            matrix,
            fill: Ink::default(),
            stroke: Ink::default(),
            style: Arc::default(),
            text: TextStyle::default(),
            clips: 0,
        }
    }

    pub(crate) fn ink(&mut self, side: Side) -> &mut Ink {
        match side {
            Side::Fill => &mut self.fill,
            Side::Stroke => &mut self.stroke,
        }
    }

    fn style_mut(&mut self) -> &mut StrokeStyle {
        Arc::make_mut(&mut self.style)
    }

    pub(crate) fn set_line_width(&mut self, width: f64) {
        self.style_mut().width = width.abs();
    }

    pub(crate) fn set_miter_limit(&mut self, limit: f64) {
        self.style_mut().miter_limit = limit;
    }

    pub(crate) fn set_line_cap(&mut self, number: f64) {
        choose(&mut self.style_mut().cap, number, LINE_CAPS);
    }

    pub(crate) fn set_line_join(&mut self, number: f64) {
        choose(&mut self.style_mut().join, number, LINE_JOINS);
    }

    /// Lengths that make no dashes give a solid line.
    pub(crate) fn set_dashes(&mut self, dashes: Vec<f64>, phase: f64) {
        let total: f64 = dashes.iter().sum();
        let valid = dashes.iter().all(|length| *length >= 0.0) && total > 0.0 && total.is_finite();
        let style = self.style_mut();
        (style.dashes, style.dash_phase) = if valid {
            (dashes, phase)
        } else {
            (Vec::new(), 0.0)
        };
    }
}

/// Sets `value` to the option with that `number`, if there is one.
fn choose<T: Copy>(value: &mut T, number: f64, options: [T; 3]) {
    let index = usize::try_from(number as i64);
    if let Some(option) = index.ok().and_then(|index| options.get(index)) {
        *value = *option;
    }
}

/// Fills and strokes have separate colors.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Side {
    Fill,
    Stroke,
}

#[derive(Debug, Clone)]
pub(crate) struct Ink {
    pub(crate) space: ColorSpace,
    /// `None` is a pattern.
    pub(crate) color: Option<Color>,
    pub(crate) alpha: f32,
}

impl Default for Ink {
    fn default() -> Self {
        Self {
            space: ColorSpace::Gray,
            color: ColorSpace::Gray.initial_color(),
            alpha: 1.0,
        }
    }
}

impl Ink {
    pub(crate) fn set_space(&mut self, space: ColorSpace) {
        self.color = space.initial_color();
        self.space = space;
    }

    /// Changes the color, unless there are too few `components`.
    pub(crate) fn set_components(&mut self, space: &ColorSpace, components: &[f64]) {
        if let Some(color) = space.color(components) {
            self.space = space.clone();
            self.color = Some(color);
        }
    }

    pub(crate) fn set_alpha(&mut self, alpha: f64) {
        self.alpha = alpha.clamp(0.0, 1.0) as f32;
    }
}
