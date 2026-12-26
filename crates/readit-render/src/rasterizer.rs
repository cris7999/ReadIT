//! The interface every rasterizer implements, so that they can be swapped.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::display_list::DisplayList;

/// Turns display lists into pixels.
pub trait Rasterizer {
    /// Draws the whole page on white, with `scale` pixels per point.
    fn render(&mut self, list: &DisplayList, scale: f64) -> Result<Image, NoImage> {
        self.render_area(list, scale, Area::whole(list, scale)?)
    }

    /// Draws only a part of the page, the same as it is in the whole.
    fn render_area(
        &mut self,
        list: &DisplayList,
        scale: f64,
        area: Area,
    ) -> Result<Image, NoImage> {
        self.render_unless(list, scale, area, &Stop::never())
    }

    /// The same, but it ends early, without an image, if `stop` says so.
    fn render_unless(
        &mut self,
        list: &DisplayList,
        scale: f64,
        area: Area,
        stop: &Stop,
    ) -> Result<Image, NoImage>;
}

/// Tells whether a drawing is not needed anymore.
pub struct Stop<'a> {
    ask: &'a (dyn Fn() -> bool + Sync),
    is_on: AtomicBool,
}

impl<'a> Stop<'a> {
    /// `ask` is called very often, and from several threads, until it says
    /// yes.
    pub fn new(ask: &'a (dyn Fn() -> bool + Sync)) -> Self {
        Self {
            ask,
            is_on: AtomicBool::new(false),
        }
    }

    pub fn never() -> Self {
        Self::new(&|| false)
    }

    /// Once it is on, it stays so.
    pub fn is_on(&self) -> bool {
        if self.is_on.load(Ordering::Relaxed) {
            return true;
        }
        let is_on = (self.ask)();
        if is_on {
            self.is_on.store(true, Ordering::Relaxed);
        }
        is_on
    }
}

/// A part of a page, in pixels from its left top corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub left: u32,
    pub top: u32,
    pub width: u16,
    pub height: u16,
}

impl Area {
    /// All the pixels of a page, with `scale` pixels per point.
    pub fn whole(list: &DisplayList, scale: f64) -> Result<Self, NoImage> {
        let (width, height) = image_size(list.width, list.height, scale)?;
        Ok(Self {
            left: 0,
            top: 0,
            width,
            height,
        })
    }

    /// Whether it can be drawn, with `scale` pixels per point.
    pub fn can_be_drawn(&self, scale: f64) -> bool {
        let pixels = f64::from(self.width) * f64::from(self.height);
        scale > 0.0 && scale.is_finite() && (1.0..=MAX_PIXELS).contains(&pixels)
    }
}

/// Opaque pixels, row by row from the top.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u16,
    pub height: u16,
    /// Red, green, blue and alpha, one byte each.
    pub rgba: Vec<u8>,
}

/// Why there is no image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoImage {
    /// It would not fit in memory, or its scale is not a positive number.
    TooLarge,
    /// It was not needed anymore.
    Stopped,
}

impl fmt::Display for NoImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            NoImage::TooLarge => "the image would be too large",
            NoImage::Stopped => "the image was not needed anymore",
        })
    }
}

impl std::error::Error for NoImage {}

/// Most pixels of an image: 400 MB.
const MAX_PIXELS: f64 = 100e6;

/// The size in pixels of a page of `width` × `height` points: at least one
/// pixel, and never less than the page.
pub fn image_size(width: f64, height: f64, scale: f64) -> Result<(u16, u16), NoImage> {
    // The margin keeps rounding errors from adding a row.
    let pixels = |points: f64| (points * scale - 1e-6).ceil().max(1.0);
    let (width, height) = (pixels(width), pixels(height));
    let max_side = f64::from(u16::MAX);
    let fits = scale > 0.0
        && scale.is_finite()
        && width <= max_side
        && height <= max_side
        && width * height <= MAX_PIXELS;
    if fits {
        Ok((width as u16, height as u16))
    } else {
        Err(NoImage::TooLarge)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_image_covers_the_page() {
        assert_eq!(image_size(612.0, 792.0, 1.0), Ok((612, 792)));
        assert_eq!(image_size(612.0, 792.0, 150.0 / 72.0), Ok((1275, 1650)));
        assert_eq!(image_size(10.2, 10.0, 1.0), Ok((11, 10)));
        assert_eq!(image_size(0.0, 0.1, 1.0), Ok((1, 1)));
        assert_eq!(image_size(65535.0, 1.0, 1.0), Ok((65535, 1)));
        assert_eq!(image_size(10_000.0, 10_000.0, 1.0), Ok((10_000, 10_000)));
    }

    #[test]
    fn empty_and_huge_areas_cannot_be_drawn() {
        let area = |width, height| Area {
            left: 7,
            top: 7,
            width,
            height,
        };
        assert!(area(1, 1).can_be_drawn(1.0));
        assert!(area(10_000, 10_000).can_be_drawn(1e-3));
        assert!(!area(10_001, 10_000).can_be_drawn(1.0));
        assert!(!area(0, 5).can_be_drawn(1.0));
        for scale in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(!area(1, 1).can_be_drawn(scale), "{scale}");
        }
    }

    #[test]
    fn images_that_cannot_be_made_are_rejected() {
        for (width, height, scale) in [
            (65536.0, 1.0, 1.0),
            (1.0, 65536.0, 1.0),
            (10_001.0, 10_000.0, 1.0),
            (10.0, 10.0, 0.0),
            (10.0, 10.0, -1.0),
            (10.0, 10.0, f64::NAN),
            (0.0, 0.0, f64::INFINITY),
        ] {
            let size = image_size(width, height, scale);
            assert_eq!(size, Err(NoImage::TooLarge), "{width} {height} {scale}");
        }
        assert!(!NoImage::TooLarge.to_string().is_empty());
    }
}
