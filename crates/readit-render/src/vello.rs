//! The rasterizer that draws with `vello_cpu`.

mod pictures;

use std::collections::HashMap;
use std::sync::Arc;

use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, BezPath, Cap, Join, PathEl, Rect, Shape as _, Stroke};
use vello_cpu::peniko::{Fill, ImageAlphaType, ImageSampler};
use vello_cpu::{
    ImageSource, Pixmap, RasterizerSettings, RenderContext, ResetOptions, Resources, TargetInit,
};

use crate::display_list::{
    Color, DisplayList, FillRule, Item, LineCap, LineJoin, Shape, StrokeStyle,
};
use crate::geometry::{Matrix, Path, Point, Segment};
use crate::rasterizer::{Area, Image, ImageTooLarge, Rasterizer};
use crate::vello::pictures::{PixmapKey, Place, Source};

/// Lines are never thinner than this, in pixels, so that they do not fade
/// away when the page is small.
const MIN_THICKNESS: f64 = 1.0;
/// Dashes that repeat in less than this, in pixels, cannot be told apart.
const MIN_DASH_PERIOD: f64 = 0.25;
/// Most dashes drawn one by one in a page.
const MAX_DASHES: f64 = 1e6;
/// Points stay within this distance, in pixels: vello_cpu runs out of
/// memory splitting longer curves, and its numbers, of 32 bits, have lost
/// their shape anyway.
const MAX_COORDINATE: f64 = 1e9;
/// Strokes stretched more than this times are flat, and not drawn.
const MAX_STRETCH: f64 = 1e4;

/// Most pixels of the pictures of a page, each at the size it is drawn: 1 GB.
const MAX_PICTURE_PIXELS: usize = 256 << 20;

/// Keeps its threads and memory from one page to the next.
#[derive(Default)]
pub struct VelloCpu {
    context: Option<RenderContext>,
    resources: Resources,
}

impl Rasterizer for VelloCpu {
    fn render_area(
        &mut self,
        list: &DisplayList,
        scale: f64,
        area: Area,
    ) -> Result<Image, ImageTooLarge> {
        if !area.can_be_drawn(scale) {
            return Err(ImageTooLarge);
        }
        let Area { width, height, .. } = area;
        let context = self
            .context
            .get_or_insert_with(|| RenderContext::new(width, height));
        context.reset_with(ResetOptions {
            size: Some((width, height)),
            ..ResetOptions::default()
        });
        let mut painter = Painter {
            context,
            page: Matrix([
                scale,
                0.0,
                0.0,
                scale,
                -f64::from(area.left),
                -f64::from(area.top),
            ]),
            dashes_left: MAX_DASHES,
            pixels_left: MAX_PICTURE_PIXELS,
            pixmaps: HashMap::new(),
        };
        for item in &list.items {
            painter.draw(item);
        }
        context.flush();
        let settings = RasterizerSettings {
            target_init: TargetInit::Clear(AlphaColor::WHITE),
            ..RasterizerSettings::default()
        };
        let mut pixels = Pixmap::new(width, height);
        context.render_with(&mut pixels, &mut self.resources, settings);
        Ok(Image {
            width,
            height,
            // Nothing changes, since every pixel is opaque.
            rgba: pixels.take_rgba8(ImageAlphaType::AlphaPremultiplied),
        })
    }
}

struct Painter<'a> {
    context: &'a mut RenderContext,
    /// From the page to the pixels.
    page: Matrix,
    dashes_left: f64,
    /// How many more pixels pictures may take.
    pixels_left: usize,
    /// The pictures of this page, ready to be painted.
    pixmaps: HashMap<PixmapKey, Arc<Pixmap>>,
}

impl Painter<'_> {
    fn picture(&mut self, source: Source, transform: &Matrix, alpha: f32) {
        let Some(place) = Place::new(&transform.then(&self.page), source.size()) else {
            return;
        };
        let bounds = place.outline.bounding_box();
        let (width, height) = (self.context.width(), self.context.height());
        if !bounds.overlaps(Rect::new(0.0, 0.0, width.into(), height.into())) {
            return;
        }
        let (width, height) = place.size;
        let key = (source.key(), width, height);
        let known = self.pixmaps.get(&key).cloned();
        let pixmap = known.or_else(|| {
            let pixels = usize::from(width) * usize::from(height);
            self.pixels_left = self.pixels_left.checked_sub(pixels)?;
            let pixmap = Arc::new(source.pixmap(width, height));
            self.pixmaps.insert(key, pixmap.clone());
            Some(pixmap)
        });
        let Some(pixmap) = pixmap else {
            return;
        };
        self.context.reset_transform();
        self.context.set_fill_rule(Fill::NonZero);
        self.context.set_paint(vello_cpu::Image {
            image: ImageSource::Pixmap(pixmap),
            sampler: ImageSampler {
                quality: place.quality,
                alpha,
                ..ImageSampler::default()
            },
        });
        self.context.set_paint_transform(place.pixels);
        self.context.fill_path(&place.outline);
        self.context.reset_paint_transform();
    }

    fn draw(&mut self, item: &Item) {
        match item {
            Item::Fill { shape, rule, color } => {
                let outline = thicken(self.outline(shape, *rule));
                self.context.set_paint(paint(*color));
                self.context.fill_path(&outline);
            }
            Item::Glyph { shape, color } => {
                let outline = self.outline(shape, FillRule::NonZero);
                self.context.set_paint(paint(*color));
                self.context.fill_path(&outline);
            }
            Item::Stroke {
                shape,
                style,
                color,
            } => self.stroke(shape, style, *color),
            Item::Picture {
                picture,
                transform,
                alpha,
            } => self.picture(Source::Picture(picture), transform, *alpha),
            Item::Stencil {
                stencil,
                transform,
                color,
            } => self.picture(Source::Stencil(stencil, *color), transform, 1.0),
            Item::Clip { shape, rule } => {
                let outline = self.outline(shape, *rule);
                self.context.push_clip_path(&outline);
            }
            Item::Unclip => self.context.pop_clip(),
            Item::Group { alpha } => self.context.push_opacity_layer(*alpha),
            Item::EndGroup => self.context.pop_layer(),
        }
    }

    /// The outline of `shape` in pixels, ready to be filled with `rule`.
    fn outline(&mut self, shape: &Shape, rule: FillRule) -> BezPath {
        self.context.reset_transform();
        self.context.set_fill_rule(match rule {
            FillRule::NonZero => Fill::NonZero,
            FillRule::EvenOdd => Fill::EvenOdd,
        });
        outline(&shape.path, &shape.transform.then(&self.page))
    }

    fn stroke(&mut self, shape: &Shape, style: &StrokeStyle, color: Color) {
        let matrix = shape.transform.then(&self.page);
        let scale = matrix.scale();
        let width = style.width * scale;
        let (grow, turn) = if width > MIN_THICKNESS {
            split_scale(&matrix, scale)
        } else {
            // The thinnest line is as thin in every direction.
            (matrix, Matrix::IDENTITY)
        };
        if turn.0[..4].iter().any(|number| number.abs() > MAX_STRETCH) {
            return;
        }
        let width = width.clamp(MIN_THICKNESS, MAX_COORDINATE);
        let mut stroke = pen(style, width);
        let mut color = color;
        if let Some(dashes) = Dashes::new(style, scale) {
            let count = path_length(&shape.path) * scale / dashes.period;
            if dashes.period >= MIN_DASH_PERIOD && count <= self.dashes_left {
                self.dashes_left -= count;
                stroke = stroke.with_dashes(dashes.phase, dashes.lengths);
            } else if style.cap == LineCap::Butt {
                color.alpha *= dashes.ink as f32;
            }
        }
        self.context.set_transform(Affine::new(turn.0));
        self.context.set_stroke(stroke);
        self.context.set_paint(paint(color));
        self.context.stroke_path(&outline(&shape.path, &grow));
    }
}

/// The dashes of a line, in pixels.
struct Dashes {
    /// Dashes and gaps by turns, always in pairs.
    lengths: Vec<f64>,
    /// The sum of the lengths.
    period: f64,
    /// Where the line starts, from 0 to the period.
    phase: f64,
    /// The part of the line that is not gaps, from 0 to 1.
    ink: f64,
}

impl Dashes {
    /// `None` for a solid line, or one with no length in pixels.
    fn new(style: &StrokeStyle, scale: f64) -> Option<Self> {
        let mut lengths: Vec<f64> = style.dashes.iter().map(|length| length * scale).collect();
        if lengths.len() % 2 == 1 {
            lengths.extend_from_within(..);
        }
        let period: f64 = lengths.iter().sum();
        if period <= 0.0 {
            return None;
        }
        let ink: f64 = lengths.iter().step_by(2).sum();
        Some(Self {
            lengths,
            period,
            phase: (style.dash_phase * scale).rem_euclid(period),
            ink: ink / period,
        })
    }
}

/// A solid line with the ends and corners of `style`.
fn pen(style: &StrokeStyle, width: f64) -> Stroke {
    Stroke::new(width)
        .with_caps(match style.cap {
            LineCap::Butt => Cap::Butt,
            LineCap::Round => Cap::Round,
            LineCap::Square => Cap::Square,
        })
        .with_join(match style.join {
            LineJoin::Miter => Join::Miter,
            LineJoin::Round => Join::Round,
            LineJoin::Bevel => Join::Bevel,
        })
        .with_miter_limit(style.miter_limit)
}

/// Two matrices that make `matrix` together: one that grows by `scale` and
/// another that turns and deforms. The paths of strokes grow before vello_cpu
/// sees them because it takes the precision of a line from the numbers a and
/// d of its matrix, which are 0 in a page turned 90 degrees.
fn split_scale(matrix: &Matrix, scale: f64) -> (Matrix, Matrix) {
    let [a, b, c, d, e, f] = matrix.0;
    let grow = Matrix([scale, 0.0, 0.0, scale, 0.0, 0.0]);
    let turn = Matrix([a / scale, b / scale, c / scale, d / scale, e, f]);
    (grow, turn)
}

fn paint(color: Color) -> AlphaColor<Srgb> {
    AlphaColor::new([color.red, color.green, color.blue, color.alpha])
}

/// `path` once `matrix` is applied, without the numbers vello_cpu cannot
/// take.
fn outline(path: &Path, matrix: &Matrix) -> BezPath {
    let at = |point: Point| {
        let Point { x, y } = matrix.apply(point);
        let limit = |value: f64| value.clamp(-MAX_COORDINATE, MAX_COORDINATE);
        (limit(x), limit(y))
    };
    let mut outline = BezPath::with_capacity(path.segments().len());
    for segment in path.segments() {
        match *segment {
            Segment::Move(point) => outline.move_to(at(point)),
            Segment::Line(point) => outline.line_to(at(point)),
            Segment::Curve(a, b, point) => outline.curve_to(at(a), at(b), at(point)),
            Segment::Close => outline.close_path(),
        }
    }
    outline
}

/// Turns the subpaths that are thinner than a line into lines. Many tables
/// are drawn as filled rectangles with almost no height.
fn thicken(outline: BezPath) -> BezPath {
    let is_start = |element: &PathEl| matches!(element, PathEl::MoveTo(_));
    let subpaths = || outline.elements().chunk_by(|_, next| !is_start(next));
    if !subpaths().any(|subpath| thin_box(subpath).is_some()) {
        return outline;
    }
    let mut result = BezPath::new();
    for subpath in subpaths() {
        match thin_box(subpath) {
            Some(line) => result.extend(line.path_elements(0.0)),
            None => result.extend(subpath.iter().copied()),
        }
    }
    result
}

/// The line that shows a subpath too thin to be seen, or `None` if it is
/// thick enough, or only a dot.
fn thin_box(subpath: &[PathEl]) -> Option<Rect> {
    let bounds = bounds(subpath)?;
    let missing_width = (MIN_THICKNESS - bounds.width()) / 2.0;
    let missing_height = (MIN_THICKNESS - bounds.height()) / 2.0;
    match (missing_width > 0.0, missing_height > 0.0) {
        (true, false) => Some(bounds.inflate(missing_width, 0.0)),
        (false, true) => Some(bounds.inflate(0.0, missing_height)),
        _ => None,
    }
}

/// The box around the points of a subpath, also those that control curves.
fn bounds(subpath: &[PathEl]) -> Option<Rect> {
    let start = subpath.first()?.end_point()?;
    let points = subpath.iter().flat_map(|element| match *element {
        PathEl::MoveTo(point) | PathEl::LineTo(point) => [point; 3],
        PathEl::QuadTo(a, point) => [a, point, point],
        PathEl::CurveTo(a, b, point) => [a, b, point],
        PathEl::ClosePath => [start; 3],
    });
    Some(
        points.fold(Rect::from_points(start, start), |bounds, point| {
            bounds.union_pt(point)
        }),
    )
}

/// The length of the lines and of the control lines of the curves: never
/// less than the real length.
fn path_length(path: &Path) -> f64 {
    let distance = |a: Point, b: Point| (b.x - a.x).hypot(b.y - a.y);
    let mut length = 0.0;
    let mut start = Point::new(0.0, 0.0);
    let mut pen = start;
    for segment in path.segments() {
        let end = match *segment {
            Segment::Move(point) => {
                start = point;
                pen = point;
                point
            }
            Segment::Line(point) => point,
            Segment::Curve(a, b, point) => {
                length += distance(pen, a) + distance(a, b);
                pen = b;
                point
            }
            Segment::Close => start,
        };
        length += distance(pen, end);
        pen = end;
    }
    length
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::display_list::{Color, FillRule, Item, LineCap, Shape, StrokeStyle};
    use crate::geometry::{Matrix, Path, Point};
    use crate::picture::{Colors, Picture, Raster};

    fn page(items: Vec<Item>) -> DisplayList {
        DisplayList {
            width: 20.0,
            height: 10.0,
            items,
            skipped: Default::default(),
        }
    }

    fn render(items: Vec<Item>, scale: f64) -> Image {
        VelloCpu::default()
            .render(&page(items), scale)
            .expect("small image")
    }

    /// Red, green and blue at column `x` and row `y`.
    fn pixel(image: &Image, x: usize, y: usize) -> [u8; 3] {
        let start = (y * usize::from(image.width) + x) * 4;
        let [red, green, blue, 255] = image.rgba[start..start + 4] else {
            panic!("not opaque at {x},{y}");
        };
        [red, green, blue]
    }

    const BLACK: Color = Color {
        red: 0.0,
        green: 0.0,
        blue: 0.0,
        alpha: 1.0,
    };
    const WHITE_PIXEL: [u8; 3] = [255; 3];
    const BLACK_PIXEL: [u8; 3] = [0; 3];

    fn shape(draw: impl FnOnce(&mut Path)) -> Shape {
        let mut path = Path::default();
        draw(&mut path);
        Shape {
            path: Arc::new(path),
            transform: Matrix::IDENTITY,
        }
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Shape {
        shape(|path| path.rectangle(Point::new(x, y), width, height))
    }

    fn line(from: (f64, f64), to: (f64, f64)) -> Shape {
        shape(|path| {
            path.move_to(Point::new(from.0, from.1));
            path.line_to(Point::new(to.0, to.1));
        })
    }

    fn fill(shape: Shape, color: Color) -> Item {
        Item::Fill {
            shape,
            rule: FillRule::NonZero,
            color,
        }
    }

    fn stroke(shape: Shape, style: StrokeStyle) -> Item {
        Item::Stroke {
            shape,
            style: Arc::new(style),
            color: BLACK,
        }
    }

    fn wide(width: f64) -> StrokeStyle {
        StrokeStyle {
            width,
            ..StrokeStyle::default()
        }
    }

    fn assert_near(found: [u8; 3], expected: [u8; 3]) {
        let near = |(a, b): (&u8, &u8)| a.abs_diff(*b) <= 2;
        let all_near = found.iter().zip(&expected).all(near);
        assert!(all_near, "{found:?} is not {expected:?}");
    }

    #[test]
    fn fills_go_where_they_should_at_any_scale() {
        let color = Color {
            red: 1.0,
            green: 0.5,
            blue: 0.0,
            alpha: 1.0,
        };
        let image = render(vec![fill(rect(2.0, 3.0, 4.0, 5.0), color)], 2.0);
        assert_eq!((image.width, image.height), (40, 20));
        assert_near(pixel(&image, 4, 6), [255, 128, 0]);
        assert_near(pixel(&image, 11, 15), [255, 128, 0]);
        for (x, y) in [(3, 6), (4, 5), (12, 15), (11, 16)] {
            assert_eq!(pixel(&image, x, y), WHITE_PIXEL);
        }
    }

    #[test]
    fn one_rasterizer_draws_pages_of_different_sizes() {
        let list = page(vec![
            fill(rect(0.0, 0.0, 1.0, 1.0), BLACK),
            fill(rect(19.0, 9.0, 1.0, 1.0), BLACK),
        ]);
        let mut rasterizer = VelloCpu::default();
        for scale in [3.0, 1.0, 5.0, 5.0] {
            let image = rasterizer.render(&list, scale).expect("small image");
            assert_eq!(f64::from(image.width), 20.0 * scale);
            assert_eq!(pixel(&image, 0, 0), BLACK_PIXEL);
            assert_eq!(pixel(&image, 6, 0), WHITE_PIXEL);
            let (right, bottom) = (image.width - 1, image.height - 1);
            let corner = pixel(&image, right.into(), bottom.into());
            assert_eq!(corner, BLACK_PIXEL);
        }
        let too_large = rasterizer.render(&list, 1e9);
        assert_eq!(too_large, Err(ImageTooLarge));
    }

    #[test]
    fn the_fill_rule_decides_what_is_a_hole() {
        let twice = || {
            shape(|path| {
                path.rectangle(Point::new(0.0, 0.0), 10.0, 10.0);
                path.rectangle(Point::new(2.0, 2.0), 6.0, 6.0);
            })
        };
        for (rule, middle) in [
            (FillRule::NonZero, BLACK_PIXEL),
            (FillRule::EvenOdd, WHITE_PIXEL),
        ] {
            let filled = Item::Fill {
                shape: twice(),
                rule,
                color: BLACK,
            };
            let shape = twice();
            let clipped = vec![
                Item::Clip { shape, rule },
                fill(rect(0.0, 0.0, 20.0, 10.0), BLACK),
                Item::Unclip,
            ];
            for items in [vec![filled], clipped] {
                let image = render(items, 1.0);
                assert_eq!(pixel(&image, 0, 0), BLACK_PIXEL);
                assert_eq!(pixel(&image, 5, 5), middle, "{rule:?}");
                assert_eq!(pixel(&image, 15, 5), WHITE_PIXEL);
            }
        }
    }

    #[test]
    fn clips_add_up_until_they_are_removed() {
        let clip = |shape| Item::Clip {
            shape,
            rule: FillRule::NonZero,
        };
        let everything = || fill(rect(0.0, 0.0, 20.0, 10.0), BLACK);
        let image = render(
            vec![
                clip(rect(0.0, 0.0, 10.0, 10.0)),
                clip(rect(5.0, 0.0, 10.0, 5.0)),
                everything(),
                Item::Unclip,
                clip(shape(|_| {})),
                everything(),
                Item::Unclip,
                fill(rect(0.0, 8.0, 20.0, 2.0), BLACK),
                Item::Unclip,
                fill(rect(18.0, 0.0, 2.0, 1.0), BLACK),
            ],
            1.0,
        );
        for (x, y) in [(5, 0), (9, 4), (0, 9), (9, 9), (18, 0)] {
            assert_eq!(pixel(&image, x, y), BLACK_PIXEL, "{x},{y}");
        }
        for (x, y) in [(4, 0), (10, 0), (5, 5), (10, 9), (17, 0)] {
            assert_eq!(pixel(&image, x, y), WHITE_PIXEL, "{x},{y}");
        }
    }

    #[test]
    fn a_group_is_translucent_as_a_whole() {
        let half = Color {
            alpha: 0.5,
            ..BLACK
        };
        let overlapped = |color| {
            vec![
                fill(rect(0.0, 0.0, 6.0, 6.0), color),
                fill(rect(4.0, 0.0, 6.0, 6.0), color),
            ]
        };
        let image = render(overlapped(half), 1.0);
        assert_near(pixel(&image, 1, 1), [128; 3]);
        assert_near(pixel(&image, 5, 1), [64; 3]);
        let mut items = vec![
            Item::Clip {
                shape: rect(0.0, 0.0, 20.0, 5.0),
                rule: FillRule::NonZero,
            },
            Item::Group { alpha: 0.5 },
        ];
        items.extend(overlapped(BLACK));
        items.extend([Item::EndGroup, Item::Unclip]);
        let image = render(items, 1.0);
        assert_near(pixel(&image, 1, 1), [128; 3]);
        assert_near(pixel(&image, 5, 1), [128; 3]);
        assert_eq!(pixel(&image, 5, 5), WHITE_PIXEL);
    }

    #[test]
    fn strokes_grow_with_the_scale_but_never_vanish() {
        let horizontal = || line((0.0, 5.0), (20.0, 5.0));
        let image = render(vec![stroke(horizontal(), wide(2.0))], 2.0);
        assert_eq!(pixel(&image, 5, 8), BLACK_PIXEL);
        assert_eq!(pixel(&image, 5, 11), BLACK_PIXEL);
        assert_eq!(pixel(&image, 5, 7), WHITE_PIXEL);
        assert_eq!(pixel(&image, 5, 12), WHITE_PIXEL);
        // One pixel of ink, whatever rows it falls on.
        for width in [0.0, 0.01] {
            let image = render(vec![stroke(horizontal(), wide(width))], 1.0);
            let ink: i32 = (0..10)
                .map(|y| 255 - i32::from(pixel(&image, 5, y)[0]))
                .sum();
            assert!((250..=260).contains(&ink), "{ink}");
        }
    }

    #[test]
    fn the_matrix_deforms_the_line_of_a_stroke() {
        let stretched = |from, to| Shape {
            transform: Matrix([1.0, 0.0, 0.0, 4.0, 0.0, 0.0]),
            ..line(from, to)
        };
        let image = render(
            vec![
                stroke(stretched((0.0, 1.0), (10.0, 1.0)), wide(1.0)),
                stroke(stretched((15.0, 0.0), (15.0, 9.0)), wide(2.0)),
            ],
            1.0,
        );
        let black = |x, y| pixel(&image, x, y) == BLACK_PIXEL;
        assert_eq!(
            (0..10).filter(|y| black(5, *y)).collect::<Vec<_>>(),
            [2, 3, 4, 5]
        );
        assert_eq!(
            (11..20).filter(|x| black(*x, 5)).collect::<Vec<_>>(),
            [14, 15]
        );
    }

    #[test]
    fn curves_are_as_smooth_on_a_turned_page() {
        let scale = 40.0;
        let arc = |transform| Shape {
            transform,
            ..shape(|path| {
                path.move_to(Point::new(0.02, 0.0));
                path.curve_to(
                    Point::new(0.02, 0.2),
                    Point::new(0.2, 0.2),
                    Point::new(0.2, 0.02),
                );
            })
        };
        let draw = |matrix| render(vec![stroke(arc(Matrix(matrix)), wide(0.01))], scale);
        let straight = draw([40.0, 0.0, 0.0, 40.0, 0.0, 0.0]);
        let turned = draw([0.0, 40.0, 40.0, 0.0, 0.0, 0.0]);
        for y in 0..400 {
            for x in 0..400 {
                let (a, b) = (pixel(&straight, x, y)[0], pixel(&turned, y, x)[0]);
                assert!(a.abs_diff(b) < 40, "{x},{y}: {a} and {b}");
            }
        }
    }

    fn dashed(dashes: &[f64], dash_phase: f64) -> StrokeStyle {
        StrokeStyle {
            dashes: dashes.to_vec(),
            dash_phase,
            ..wide(10.0)
        }
    }

    #[test]
    fn dashes_follow_their_lengths_and_phase() {
        let ink = |style| {
            let image = render(vec![stroke(line((0.0, 5.0), (12.0, 5.0)), style)], 1.0);
            (0..12)
                .map(|x| match pixel(&image, x, 5) {
                    BLACK_PIXEL => '#',
                    WHITE_PIXEL => '.',
                    other => panic!("neither black nor white: {other:?}"),
                })
                .collect::<String>()
        };
        assert_eq!(ink(dashed(&[3.0, 1.0], 0.0)), "###.###.###.");
        assert_eq!(ink(dashed(&[3.0, 1.0], 2.0)), "#.###.###.##");
        assert_eq!(ink(dashed(&[3.0, 1.0], 4002.0)), "#.###.###.##");
        assert_eq!(ink(dashed(&[3.0, 1.0], -1.0)), ".###.###.###");
        assert_eq!(ink(dashed(&[2.0], 0.0)), "##..##..##..");
        assert_eq!(ink(dashed(&[2.0], 2.0)), "..##..##..##");
    }

    #[test]
    fn dashes_too_small_to_see_become_their_average() {
        let start = Instant::now();
        let shade = |style, end| {
            let image = render(vec![stroke(line((0.0, 5.0), (end, 5.0)), style)], 1.0);
            pixel(&image, 5, 5)
        };
        assert_near(shade(dashed(&[1e-6, 3e-6], 0.0), 20.0), [191; 3]);
        assert_near(shade(dashed(&[1e-6], 0.0), 20.0), [128; 3]);
        let round = StrokeStyle {
            cap: LineCap::Round,
            ..dashed(&[0.0, 1e-6], 0.0)
        };
        assert_eq!(shade(round, 20.0), BLACK_PIXEL);
        // Visible dashes, but too many: the line goes far beyond the page.
        assert_near(shade(dashed(&[1.0, 1.0], 0.0), 1e12), [128; 3]);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn extreme_coordinates_neither_hang_nor_crash() {
        let start = Instant::now();
        let round = StrokeStyle {
            cap: LineCap::Round,
            ..wide(10.0)
        };
        let needle = Shape {
            transform: Matrix([1e30, 0.0, 0.0, 1e-20, 0.0, 0.0]),
            ..shape(|path| {
                path.move_to(Point::new(-1.0, 0.0));
                path.curve_to(
                    Point::new(1.0, 1e20),
                    Point::new(-1.0, 2e20),
                    Point::new(1.0, 3e20),
                );
            })
        };
        render(vec![stroke(needle, round)], 1.0);
        for size in [1e5, 1e9, 1e20, 1e38, 1e200, 1e308] {
            let curve = || {
                shape(|path| {
                    path.move_to(Point::new(-size, -size));
                    path.curve_to(
                        Point::new(size, -size),
                        Point::new(-size, size),
                        Point::new(size, size),
                    );
                })
            };
            let grown = Shape {
                transform: Matrix([size, 0.0, 0.0, size, 0.0, 0.0]),
                ..curve()
            };
            let flat = Shape {
                transform: Matrix([0.0; 6]),
                ..curve()
            };
            for shape in [curve(), grown, flat] {
                for style in [wide(1.0), wide(size), dashed(&[size, 1.0], size)] {
                    render(
                        vec![fill(shape.clone(), BLACK), stroke(shape.clone(), style)],
                        1.0,
                    );
                }
            }
        }
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_thin_line_is_as_thin_in_every_direction() {
        let stretched = |from, to| Shape {
            transform: Matrix([1.0, 0.0, 0.0, 0.01, 0.0, 0.0]),
            ..line(from, to)
        };
        let image = render(
            vec![
                stroke(stretched((5.0, 0.0), (5.0, 1000.0)), wide(1.0)),
                stroke(stretched((8.0, 550.0), (20.0, 550.0)), wide(1.0)),
            ],
            1.0,
        );
        let ink = |pixels: &mut dyn Iterator<Item = (usize, usize)>| -> i32 {
            pixels
                .map(|(x, y)| 255 - i32::from(pixel(&image, x, y)[0]))
                .sum()
        };
        let across = ink(&mut (0..8).map(|x| (x, 2)));
        let down = ink(&mut (0..10).map(|y| (12, y)));
        assert!((250..=260).contains(&across), "{across}");
        assert!((250..=260).contains(&down), "{down}");
    }

    #[test]
    fn a_line_of_one_pixel_is_not_deformed() {
        let stretched = Shape {
            transform: Matrix([4.0, 0.0, 0.0, 0.25, 0.0, 0.0]),
            ..line((2.625, 0.0), (2.625, 40.0))
        };
        let image = render(vec![stroke(stretched, wide(1.0))], 1.0);
        assert_eq!(pixel(&image, 10, 5), BLACK_PIXEL);
        assert_eq!(pixel(&image, 9, 5), WHITE_PIXEL);
        assert_eq!(pixel(&image, 11, 5), WHITE_PIXEL);
    }

    #[test]
    fn dashes_are_counted_in_pixels() {
        let shade = |dash: f64, length: f64| {
            let scale = 1e4;
            let line = Shape {
                transform: Matrix([scale, 0.0, 0.0, scale, 0.0, 0.0]),
                ..line((0.0, 5.0 / scale), (length / scale, 5.0 / scale))
            };
            let style = StrokeStyle {
                width: 10.0 / scale,
                ..dashed(&[dash / scale], 0.0)
            };
            pixel(&render(vec![stroke(line, style)], 1.0), 5, 5)
        };
        assert_near(shade(1.0, 1e8), [128; 3]);
        assert_eq!(shade(5e3, 1e7), BLACK_PIXEL);
    }

    #[test]
    fn a_line_squeezed_until_flat_is_still_drawn() {
        let flat = Shape {
            transform: Matrix([1.0, 0.0, 0.0, 0.0, 0.0, 5.5]),
            ..line((0.0, 0.0), (20.0, 9.0))
        };
        for style in [wide(1.0), dashed(&[1.0], 0.0)] {
            let image = render(vec![stroke(flat.clone(), style)], 1.0);
            assert_eq!(pixel(&image, 9, 5), BLACK_PIXEL);
            assert_eq!(pixel(&image, 9, 7), WHITE_PIXEL);
        }
    }

    #[test]
    fn fills_without_thickness_are_drawn_as_lines() {
        let grid = shape(|path| {
            path.rectangle(Point::new(2.0, 3.5), 10.0, 0.0);
            path.rectangle(Point::new(15.5, 0.0), 0.0, 9.0);
            path.rectangle(Point::new(0.0, 6.0), 4.0, 4.0);
        });
        let image = render(vec![fill(grid, BLACK)], 1.0);
        for (x, y) in [(2, 3), (11, 3), (15, 0), (15, 8), (0, 6), (3, 9)] {
            assert_eq!(pixel(&image, x, y), BLACK_PIXEL, "{x},{y}");
        }
        for (x, y) in [(1, 3), (12, 3), (5, 2), (5, 4), (14, 5), (16, 5), (4, 7)] {
            assert_eq!(pixel(&image, x, y), WHITE_PIXEL, "{x},{y}");
        }
    }

    #[test]
    fn a_curve_is_as_thick_as_it_bulges() {
        let moon = shape(|path| {
            path.move_to(Point::new(2.0, 9.0));
            path.curve_to(
                Point::new(2.0, 0.0),
                Point::new(18.0, 0.0),
                Point::new(18.0, 9.0),
            );
        });
        let image = render(vec![fill(moon, BLACK)], 1.0);
        assert_eq!(pixel(&image, 10, 5), BLACK_PIXEL);
    }

    fn picture(size: (usize, usize), rgb: Vec<u8>, alpha: Option<Vec<u8>>) -> Arc<Picture> {
        let raster = Raster::new(size.0, size.1, rgb).expect("whole pixels");
        Arc::new(Picture {
            colors: Colors::Rgb(raster),
            alpha: alpha.map(|bytes| Raster::new(size.0, size.1, bytes).expect("whole pixels")),
        })
    }

    fn show(picture: Arc<Picture>, transform: [f64; 6], alpha: f32) -> Item {
        Item::Picture {
            picture,
            transform: Matrix(transform),
            alpha,
        }
    }

    const RED: [u8; 3] = [255, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 255];

    #[test]
    fn pictures_go_where_they_should_in_any_direction() {
        let halves = picture((2, 1), [RED, BLUE].concat(), None);
        let draw = |transform| render(vec![show(halves.clone(), transform, 1.0)], 2.0);
        let image = draw([10.0, 0.0, 0.0, 4.0, 5.0, 3.0]);
        assert_eq!(pixel(&image, 10, 6), RED);
        assert_eq!(pixel(&image, 29, 13), BLUE);
        for (x, y) in [(9, 6), (30, 6), (10, 5), (10, 14)] {
            assert_eq!(pixel(&image, x, y), WHITE_PIXEL, "{x},{y}");
        }
        // Mirrored, and turned with the left side up.
        let image = draw([-10.0, 0.0, 0.0, 4.0, 15.0, 3.0]);
        assert_eq!((pixel(&image, 10, 6), pixel(&image, 29, 6)), (BLUE, RED));
        let image = draw([0.0, 8.0, -4.0, 0.0, 10.0, 1.0]);
        assert_eq!((pixel(&image, 12, 2), pixel(&image, 19, 17)), (RED, BLUE));
        assert_eq!(pixel(&image, 11, 2), WHITE_PIXEL);
    }

    #[test]
    fn very_enlarged_pictures_show_their_pixels() {
        let halves = picture((2, 1), [RED, BLUE].concat(), None);
        let image = render(
            vec![show(halves, [20.0, 0.0, 0.0, 10.0, 0.0, 0.0], 1.0)],
            1.0,
        );
        assert_eq!((pixel(&image, 9, 5), pixel(&image, 10, 5)), (RED, BLUE));
        // Photos made a bit larger look smooth.
        let columns = (0..10).flat_map(|x| if x < 5 { RED } else { BLUE });
        let photo = picture((10, 1), columns.collect(), None);
        let image = render(
            vec![show(photo, [20.0, 0.0, 0.0, 10.0, 0.0, 0.0], 1.0)],
            1.0,
        );
        let [red, _, blue] = pixel(&image, 9, 5);
        assert!(red > blue && blue > 0, "{red} {blue}");
    }

    #[test]
    fn pictures_mix_with_what_is_below() {
        let see_through = picture((2, 1), [RED, BLUE].concat(), Some(vec![0, 51]));
        let whole = [20.0, 0.0, 0.0, 10.0, 0.0, 0.0];
        let image = render(vec![show(see_through, whole, 1.0)], 1.0);
        assert_eq!(pixel(&image, 0, 0), WHITE_PIXEL);
        assert_near(pixel(&image, 19, 9), [204, 204, 255]);
        let opaque = picture((1, 1), RED.to_vec(), None);
        let image = render(vec![show(opaque, whole, 0.2)], 1.0);
        assert_near(pixel(&image, 5, 5), [255, 204, 204]);
    }

    #[test]
    fn small_pictures_average_their_detail() {
        // Black and white columns, ten for each pixel.
        let stripes = (0..200 * 3).map(|i| if i / 3 % 2 == 0 { 0 } else { 255 });
        let stripes = picture((200, 1), stripes.collect(), None);
        let image = render(
            vec![show(stripes, [20.0, 0.0, 0.0, 10.0, 0.0, 0.0], 1.0)],
            1.0,
        );
        for x in 0..20 {
            assert_near(pixel(&image, x, 5), [128; 3]);
        }
    }

    #[test]
    fn pictures_side_by_side_leave_no_gap() {
        let black = picture((1, 1), vec![0; 3], None);
        let strip = |y| show(black.clone(), [20.0, 0.0, 0.0, 2.5, 0.0, y], 1.0);
        let image = render(vec![strip(0.0), strip(2.5), strip(5.0), strip(7.5)], 1.0);
        for y in 0..10 {
            assert_eq!(pixel(&image, 5, y), BLACK_PIXEL, "{y}");
        }
        // One that is thinner than a pixel can still be seen.
        let thin = show(black.clone(), [20.0, 0.0, 0.0, 0.01, 0.0, 4.5], 1.0);
        let image = render(vec![thin], 1.0);
        assert_eq!(pixel(&image, 5, 4), BLACK_PIXEL);
    }

    #[test]
    fn stencils_paint_with_a_color() {
        let stencil = Raster::new(2, 1, vec![255, 0]).expect("two pixels");
        let color = Color {
            red: 1.0,
            alpha: 0.2,
            ..BLACK
        };
        let item = Item::Stencil {
            stencil: Arc::new(stencil),
            transform: Matrix([20.0, 0.0, 0.0, 10.0, 0.0, 0.0]),
            color,
        };
        let image = render(vec![item], 1.0);
        assert_near(pixel(&image, 2, 5), [255, 204, 204]);
        assert_eq!(pixel(&image, 17, 5), WHITE_PIXEL);
    }

    #[test]
    fn pictures_of_any_size_can_be_drawn() {
        let dot = picture((1, 1), RED.to_vec(), None);
        let long = picture((70_000, 1), vec![0; 210_000], None);
        for transform in [
            [1e12, 0.0, 0.0, 1e12, -1e11, -1e11],
            [0.0, 0.0, 0.0, 0.0, 5.0, 5.0],
            [1e-9, 1e-9, 1e-9, 1e-9, 5.0, 5.0],
            [1e300, 1e300, -1e300, 1e300, 0.0, 0.0],
            [70_000.0, 1.0, -1.0, 9.0, -10.0, 0.0],
        ] {
            let items = vec![
                show(dot.clone(), transform, 1.0),
                show(long.clone(), transform, 1.0),
            ];
            render(items, 1.0);
        }
        let image = render(vec![show(dot, [1e6, 0.0, 0.0, 1e6, -1e5, -1e5], 1.0)], 1.0);
        assert_eq!(pixel(&image, 5, 5), RED);
    }

    #[test]
    fn a_part_of_a_page_is_the_same_as_in_the_whole() {
        let picture = Picture {
            colors: Colors::Gray(Raster::new(2, 2, vec![0, 90, 180, 40]).expect("four pixels")),
            alpha: None,
        };
        let list = page(vec![
            Item::Picture {
                picture: Arc::new(picture),
                transform: Matrix([7.3, 0.0, 0.0, 6.1, 1.2, 2.7]),
                alpha: 1.0,
            },
            fill(rect(3.1, 1.3, 9.7, 4.9), BLACK),
            stroke(line((0.0, 9.0), (20.0, 1.0)), wide(0.7)),
            stroke(line((0.0, 5.0), (20.0, 5.0)), wide(0.0)),
        ]);
        let mut rasterizer = VelloCpu::default();
        let whole = rasterizer.render(&list, 9.7).expect("small image");
        let area = Area {
            left: 37,
            top: 21,
            width: 110,
            height: 53,
        };
        let part = rasterizer.render_area(&list, 9.7, area);
        let part = part.expect("small image");
        assert_eq!((part.width, part.height), (110, 53));
        for y in 0..53 {
            for x in 0..110 {
                assert_near(pixel(&part, x, y), pixel(&whole, x + 37, y + 21));
            }
        }
        let empty = Area { width: 0, ..area };
        assert_eq!(
            rasterizer.render_area(&list, 1.0, empty),
            Err(ImageTooLarge)
        );
    }
}
