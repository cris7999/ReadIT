//! What a page draws, in order, independent of resolution and backend.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use crate::geometry::{Matrix, Path};
use crate::picture::{Picture, Raster};

/// The drawing of one page. Coordinates are points, with the origin at the
/// top left corner of the page as shown and `y` growing downwards.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayList {
    pub width: f64,
    pub height: f64,
    pub items: Vec<Item>,
    /// What the page has and ReadIT cannot draw yet.
    pub skipped: BTreeSet<Skipped>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Fill {
        shape: Shape,
        rule: FillRule,
        color: Color,
    },
    /// Filled by the nonzero rule. Apart from [`Item::Fill`] because small
    /// letters look best with their true thickness.
    Glyph {
        shape: Shape,
        color: Color,
    },
    Stroke {
        shape: Shape,
        style: Arc<StrokeStyle>,
        color: Color,
    },
    /// An image. `transform` takes a square with sides of 1 and the top left
    /// corner of the image at the origin to the page.
    Picture {
        picture: Arc<Picture>,
        transform: Matrix,
        alpha: f32,
    },
    /// Paints with one color through an image of its opacity, placed like
    /// [`Item::Picture`].
    Stencil {
        stencil: Arc<Raster<1>>,
        transform: Matrix,
        color: Color,
    },
    /// Until the matching [`Item::Unclip`], only what falls inside `shape`
    /// and every other open clip is drawn. Clips are always balanced.
    Clip {
        shape: Shape,
        rule: FillRule,
    },
    Unclip,
    /// Until the matching [`Item::EndGroup`], items are drawn apart and then
    /// put on the page together with this opacity. Groups are balanced, also
    /// with clips.
    Group {
        alpha: f32,
        blend: Blend,
    },
    EndGroup,
}

impl Item {
    /// Whether it leaves color on the page by itself.
    pub fn is_paint(&self) -> bool {
        matches!(
            self,
            Item::Fill { .. }
                | Item::Glyph { .. }
                | Item::Stroke { .. }
                | Item::Picture { .. }
                | Item::Stencil { .. }
        )
    }
}

/// How a group mixes with what is below (ISO 32000-2 §11.3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blend {
    Normal,
    /// Darkens it, as ink does on paper.
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

/// A path in its own coordinates and how they map to the page. They are kept
/// apart because the matrix also deforms the line of a stroke.
#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub path: Arc<Path>,
    pub transform: Matrix,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

/// An sRGB color and its opacity, each from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    pub alpha: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StrokeStyle {
    /// In the coordinates of the path; 0 is the thinnest line possible.
    pub width: f64,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter_limit: f64,
    /// Lengths of dashes and gaps, by turns; empty for a solid line. Never
    /// negative nor all zero.
    pub dashes: Vec<f64>,
    pub dash_phase: f64,
}

impl Default for StrokeStyle {
    fn default() -> Self {
        Self {
            width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter_limit: 10.0,
            dashes: Vec::new(),
            dash_phase: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineCap {
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineJoin {
    Miter,
    Round,
    Bevel,
}

/// Something of a page that is missing or only approximate in its drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Skipped {
    Text,
    /// Fonts that are not in the file, shown with similar ones.
    Fonts,
    /// Images that are broken, too large or in an unknown format.
    Images,
    Shadings,
    Patterns,
    /// Color spaces shown with approximate colors.
    Colors,
    SoftMasks,
    /// The page draws more than the limit; the rest is missing.
    Rest,
}

impl fmt::Display for Skipped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Skipped::Text => "text",
            Skipped::Fonts => "exact fonts",
            Skipped::Images => "images",
            Skipped::Shadings => "shadings",
            Skipped::Patterns => "patterns",
            Skipped::Colors => "exact colors",
            Skipped::SoftMasks => "soft masks",
            Skipped::Rest => "the rest of a page that is too complex",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_missing_drawing_has_its_name() {
        use Skipped::*;
        let all = [
            Text, Fonts, Images, Shadings, Patterns, Colors, SoftMasks, Rest,
        ];
        let names: BTreeSet<String> = all.iter().map(ToString::to_string).collect();
        assert_eq!(names.len(), all.len());
        assert!(names.contains("text") && names.contains("soft masks"));
    }
}
