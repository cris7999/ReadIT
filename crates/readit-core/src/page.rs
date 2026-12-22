//! Pages and their geometry (ISO 32000-2 §7.7.3.3, §14.11.2).

use crate::object::{Dictionary, Object, ObjectId};

/// One page, with the attributes it inherits from the page tree applied.
/// A plain value: its boxes and rotation are valid by construction.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    /// The page object's id.
    pub id: ObjectId,
    /// The physical size of the page.
    pub media_box: Rect,
    /// The visible part of the page, always inside the media box; the whole
    /// media box when the file sets none.
    pub crop_box: Rect,
    pub rotation: Rotation,
    /// Fonts, images and other resources the content uses; empty if none.
    pub resources: Dictionary,
    /// `/Contents` as written: a stream or an array of them, by reference.
    /// Read it with [`Document::page_content`](crate::document::Document::page_content).
    pub contents: Object,
}

/// A rectangle in default user space units, with `left <= right` and
/// `bottom <= top` and all coordinates finite. Built only through
/// [`Rect::from_corners`], so no other kind of `Rect` can exist.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    left: f64,
    bottom: f64,
    right: f64,
    top: f64,
}

impl Rect {
    /// US Letter, 8.5 × 11 inches: the media box of a page that sets none,
    /// as other readers do.
    pub const US_LETTER: Rect = Rect {
        left: 0.0,
        bottom: 0.0,
        right: 612.0,
        top: 792.0,
    };

    /// The rectangle with opposite corners `(x0, y0)` and `(x1, y1)`, in any
    /// order, as PDF arrays allow. `None` if a coordinate is NaN or infinite.
    pub fn from_corners(x0: f64, y0: f64, x1: f64, y1: f64) -> Option<Self> {
        if ![x0, y0, x1, y1].iter().all(|c| c.is_finite()) {
            return None;
        }
        Some(Self {
            left: x0.min(x1),
            bottom: y0.min(y1),
            right: x0.max(x1),
            top: y0.max(y1),
        })
    }

    /// The part both rectangles share, or `None` if it has no area.
    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let shared = Rect {
            left: self.left.max(other.left),
            bottom: self.bottom.max(other.bottom),
            right: self.right.min(other.right),
            top: self.top.min(other.top),
        };
        (shared.left < shared.right && shared.bottom < shared.top).then_some(shared)
    }

    pub fn left(&self) -> f64 {
        self.left
    }

    pub fn bottom(&self) -> f64 {
        self.bottom
    }

    pub fn right(&self) -> f64 {
        self.right
    }

    pub fn top(&self) -> f64 {
        self.top
    }

    pub fn width(&self) -> f64 {
        self.right - self.left
    }

    pub fn height(&self) -> f64 {
        self.top - self.bottom
    }
}

/// Clockwise rotation of a page when shown (`/Rotate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rotation {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
}

impl Rotation {
    /// `/Rotate` must be a multiple of 90; any such value, also negative or
    /// past 360, is reduced to one of the four turns. `None` otherwise.
    pub fn from_degrees(degrees: i64) -> Option<Self> {
        match degrees.rem_euclid(360) {
            0 => Some(Rotation::Deg0),
            90 => Some(Rotation::Deg90),
            180 => Some(Rotation::Deg180),
            270 => Some(Rotation::Deg270),
            _ => None,
        }
    }

    pub fn degrees(self) -> u16 {
        match self {
            Rotation::Deg0 => 0,
            Rotation::Deg90 => 90,
            Rotation::Deg180 => 180,
            Rotation::Deg270 => 270,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_is_normalized_whatever_corners_it_gets() {
        let rect = Rect::from_corners(612.0, 792.0, 10.0, -10.0).expect("finite");
        assert_eq!(
            (rect.left(), rect.bottom(), rect.right(), rect.top()),
            (10.0, -10.0, 612.0, 792.0)
        );
        assert_eq!((rect.width(), rect.height()), (602.0, 802.0));
    }

    #[test]
    fn rect_rejects_coordinates_that_are_not_finite() {
        assert_eq!(Rect::from_corners(f64::NAN, 0.0, 1.0, 1.0), None);
        assert_eq!(Rect::from_corners(0.0, f64::INFINITY, 1.0, 1.0), None);
        assert_eq!(Rect::from_corners(0.0, 0.0, f64::NEG_INFINITY, 1.0), None);
        assert_eq!(Rect::from_corners(0.0, 0.0, 1.0, f64::NAN), None);
    }

    #[test]
    fn rotation_reduces_any_multiple_of_90() {
        let cases = [
            (0, Rotation::Deg0),
            (90, Rotation::Deg90),
            (180, Rotation::Deg180),
            (270, Rotation::Deg270),
            (360, Rotation::Deg0),
            (450, Rotation::Deg90),
            (-90, Rotation::Deg270),
        ];
        for (degrees, expected) in cases {
            assert_eq!(Rotation::from_degrees(degrees), Some(expected), "{degrees}");
            assert_eq!(i64::from(expected.degrees()), degrees.rem_euclid(360));
        }
    }

    #[test]
    fn rotation_rejects_other_angles() {
        assert_eq!(Rotation::from_degrees(45), None);
        assert_eq!(Rotation::from_degrees(-1), None);
    }
}
