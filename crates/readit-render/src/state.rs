//! The graphics state (ISO 32000-2 §8.4): what `q` saves and `Q` restores.

use std::sync::Arc;

use crate::color::ColorSpace;
use crate::display_list::{Color, LineCap, LineJoin, StrokeStyle};
use crate::geometry::Matrix;

#[derive(Debug, Clone)]
pub(crate) struct State {
    /// From the current coordinates to the page.
    pub(crate) matrix: Matrix,
    pub(crate) fill: Ink,
    pub(crate) stroke: Ink,
    pub(crate) style: Arc<StrokeStyle>,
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
            clips: 0,
        }
    }

    pub(crate) fn ink(&mut self, side: Side) -> &mut Ink {
        match side {
            Side::Fill => &mut self.fill,
            Side::Stroke => &mut self.stroke,
        }
    }

    pub(crate) fn set_line_width(&mut self, width: f64) {
        Arc::make_mut(&mut self.style).width = width.abs();
    }

    pub(crate) fn set_miter_limit(&mut self, limit: f64) {
        Arc::make_mut(&mut self.style).miter_limit = limit;
    }

    pub(crate) fn set_line_cap(&mut self, number: f64) {
        let cap = [LineCap::Butt, LineCap::Round, LineCap::Square];
        if let Some(cap) = choice(number, cap) {
            Arc::make_mut(&mut self.style).cap = cap;
        }
    }

    pub(crate) fn set_line_join(&mut self, number: f64) {
        let join = [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel];
        if let Some(join) = choice(number, join) {
            Arc::make_mut(&mut self.style).join = join;
        }
    }

    /// Lengths that make no dashes give a solid line.
    pub(crate) fn set_dashes(&mut self, dashes: Vec<f64>, phase: f64) {
        let total: f64 = dashes.iter().sum();
        let valid = dashes.iter().all(|length| *length >= 0.0) && total > 0.0 && total.is_finite();
        let style = Arc::make_mut(&mut self.style);
        (style.dashes, style.dash_phase) = if valid {
            (dashes, phase)
        } else {
            (Vec::new(), 0.0)
        };
    }
}

fn choice<T: Copy>(number: f64, options: [T; 3]) -> Option<T> {
    options.get(usize::try_from(number as i64).ok()?).copied()
}

/// Fills and strokes have separate colors.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Side {
    Fill,
    Stroke,
}

#[derive(Debug, Clone, Copy)]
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
        self.space = space;
        self.color = space.initial_color();
    }

    /// Changes the color, unless there are too few `components`.
    pub(crate) fn set_components(&mut self, space: ColorSpace, components: &[f64]) {
        if let Some(color) = space.color(components) {
            self.space = space;
            self.color = Some(color);
        }
    }

    pub(crate) fn set_alpha(&mut self, alpha: f64) {
        self.alpha = alpha.clamp(0.0, 1.0) as f32;
    }
}
