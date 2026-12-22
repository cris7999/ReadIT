//! Where the pixels of a picture go, and the pixels that vello_cpu paints.

use std::sync::Arc;

use rayon::prelude::*;
use vello_cpu::kurbo::{Affine, BezPath, Rect, Shape as _};
use vello_cpu::peniko::{ImageAlphaType, ImageQuality};
use vello_cpu::{PixelMetadata, Pixmap};

use crate::display_list::Color;
use crate::geometry::{Matrix, Point};
use crate::picture::PIXELS_TOGETHER;
use crate::picture::{Colors, Picture, Raster};
use crate::vello::MAX_COORDINATE;

/// A side that leans less than this, in pixels, is straight.
const STRAIGHT: f64 = 0.01;
/// Pictures under this many pixels wide and high may be letters, which would
/// lose their shape if they grew to whole pixels.
const LETTER: f64 = 50.0;

/// Pictures enlarged more than this many times are not smoothed, unless it is
/// only in one direction, as many gradients are.
const MAX_SMOOTH: f64 = 4.0;

/// What is painted.
pub(super) enum Source<'a> {
    Picture(&'a Arc<Picture>),
    Stencil(&'a Arc<Raster<1>>, Color),
}

/// Which picture it is, by its address and color, and its size in pixels.
/// Addresses are not reused while the display list is alive.
pub(super) type PixmapKey = ((usize, [u32; 4]), u16, u16);

impl Source<'_> {
    /// Its key once it has this size.
    pub(super) fn key(&self, (width, height): (u16, u16)) -> PixmapKey {
        let source = match self {
            Source::Picture(picture) => (Arc::as_ptr(picture).addr(), [0; 4]),
            Source::Stencil(stencil, color) => {
                let parts = [color.red, color.green, color.blue, color.alpha];
                (Arc::as_ptr(stencil).addr(), parts.map(f32::to_bits))
            }
        };
        (source, width, height)
    }

    pub(super) fn size(&self) -> SourceSize {
        let (is_stencil, (width, height)) = match self {
            Source::Picture(picture) => (false, picture.size()),
            Source::Stencil(stencil, _) => (true, stencil.size()),
        };
        SourceSize {
            width,
            height,
            is_stencil,
        }
    }

    /// The picture with this size.
    pub(super) fn pixmap(&self, width: u16, height: u16) -> Pixmap {
        let size = (usize::from(width), usize::from(height));
        let (rgba, may_have_transparency) = match self {
            Source::Picture(picture) => {
                let mut rgba = match &picture.colors {
                    Colors::Gray(raster) => {
                        painted(raster, size, |[gray]| [*gray, *gray, *gray, 255])
                    }
                    Colors::Rgb(raster) => painted(raster, size, |[r, g, b]| [*r, *g, *b, 255]),
                };
                if let Some(alpha) = &picture.alpha {
                    let alpha = alpha.resized(size.0, size.1);
                    let pixels = rgba.par_iter_mut().zip(alpha.bytes());
                    pixels
                        .with_min_len(PIXELS_TOGETHER)
                        .for_each(|(pixel, alpha)| pixel[3] = *alpha);
                }
                (rgba, picture.alpha.is_some())
            }
            Source::Stencil(stencil, color) => {
                let [red, green, blue] =
                    [color.red, color.green, color.blue].map(|part| (part * 255.0 + 0.5) as u8);
                let rgba = painted(stencil, size, |[part]| {
                    let alpha = (f32::from(*part) * color.alpha + 0.5) as u8;
                    [red, green, blue, alpha]
                });
                (rgba, true)
            }
        };
        let metadata = PixelMetadata {
            may_have_transparency,
            alpha_type: ImageAlphaType::Alpha,
        };
        Pixmap::from_parts(rgba.into_flattened(), width, height, metadata)
    }
}

/// The pixels of `raster` with another size, each turned into a color.
fn painted<const N: usize>(
    raster: &Raster<N>,
    (width, height): (usize, usize),
    color: impl Fn(&[u8; N]) -> [u8; 4] + Sync + Send,
) -> Vec<[u8; 4]> {
    let raster = raster.resized(width, height);
    let pixels = raster.pixels().par_iter().with_min_len(PIXELS_TOGETHER);
    pixels.map(color).collect()
}

#[derive(Clone, Copy)]
pub(super) struct SourceSize {
    width: usize,
    height: usize,
    is_stencil: bool,
}

impl SourceSize {
    /// Whether it may be a letter, drawn with this width and height.
    fn may_be_letter(self, width: f64, height: f64) -> bool {
        // One pixel alone is a rectangle.
        let has_shape = self.width > 1 && self.height > 1;
        self.is_stencil && has_shape && width.abs().max(height.abs()) < LETTER
    }
}

/// Where a picture goes.
pub(super) struct Place {
    /// The picture is resized to so many pixels before it is painted: never
    /// more than it has, nor than those it covers.
    pub(super) size: (u16, u16),
    /// From those pixels to those of the page.
    pub(super) pixels: Affine,
    /// The part of the page it covers.
    pub(super) outline: BezPath,
    pub(super) quality: ImageQuality,
}

impl Place {
    /// `matrix` takes the square with sides of 1 to the pixels of the page.
    /// `None` if it is flat or does not fit in the numbers of vello_cpu.
    pub(super) fn new(matrix: &Matrix, source: SourceSize) -> Option<Self> {
        let matrix = whole_pixels(matrix, source).unwrap_or(*matrix);
        let [a, b, c, d, e, f] = matrix.0;
        let is_flat = (a * d - b * c).abs() < f64::EPSILON;
        if is_flat || matrix.0.iter().any(|number| number.abs() > MAX_COORDINATE) {
            return None;
        }
        let fit = |length: f64, source: usize| {
            let source = source.min(usize::from(u16::MAX));
            // At least one pixel, and no more than the source.
            (length - STRAIGHT).ceil().clamp(1.0, source as f64) as u16
        };
        let size = (
            fit(a.hypot(b), source.width),
            fit(c.hypot(d), source.height),
        );
        let (width, height) = (f64::from(size.0), f64::from(size.1));
        let mut outline = BezPath::new();
        let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        for (i, (x, y)) in corners.into_iter().enumerate() {
            let Point { x, y } = matrix.apply(Point::new(x, y));
            if i == 0 {
                outline.move_to((x, y));
            } else {
                outline.line_to((x, y));
            }
        }
        outline.close_path();
        Some(Self {
            size,
            pixels: Affine::new([a / width, b / width, c / height, d / height, e, f]),
            outline,
            quality: if is_enlarged(a.hypot(b), width) && is_enlarged(c.hypot(d), height) {
                ImageQuality::Low
            } else {
                ImageQuality::Medium
            },
        })
    }

    /// Whether some of it is in an image of this size.
    pub(super) fn touches(&self, (width, height): (u16, u16)) -> bool {
        let image = Rect::new(0.0, 0.0, width.into(), height.into());
        self.outline.bounding_box().overlaps(image)
    }
}

/// Whether each pixel of a picture is so large that it must keep its edges:
/// it is a drawing made of squares, and not a photo.
fn is_enlarged(length: f64, pixels: f64) -> bool {
    length > pixels * MAX_SMOOTH
}

/// `matrix` grown to whole pixels if its sides are straight, so that pictures
/// side by side leave no gap and thin ones do not vanish. `None` if it must
/// stay as it is.
fn whole_pixels(matrix: &Matrix, source: SourceSize) -> Option<Matrix> {
    let [a, b, c, d, e, f] = matrix.0;
    let is_upright = b.abs() < STRAIGHT && c.abs() < STRAIGHT;
    let is_turned = a.abs() < STRAIGHT && d.abs() < STRAIGHT;
    let (width, height) = if is_upright { (a, d) } else { (c, b) };
    if !(is_upright || is_turned) || source.may_be_letter(width, height) {
        return None;
    }
    let (x, width) = whole_side(e, width);
    let (y, height) = whole_side(f, height);
    Some(Matrix(if is_upright {
        [width, 0.0, 0.0, height, x, y]
    } else {
        [0.0, height, width, 0.0, x, y]
    }))
}

/// The start and length of the whole pixels that a side touches. A negative
/// length goes backwards.
fn whole_side(start: f64, length: f64) -> (f64, f64) {
    let end = start + length;
    let least = (start.min(end) + STRAIGHT).floor();
    let most = (start.max(end) - STRAIGHT).ceil().max(least + 1.0);
    if length < 0.0 {
        (most, least - most)
    } else {
        (least, most - least)
    }
}
