//! The rasterizer that draws with `vello_cpu`.

use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, BezPath, Cap, Join, Stroke};
use vello_cpu::peniko::{Fill, ImageAlphaType};
use vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};

use crate::display_list::{
    Color, DisplayList, FillRule, Item, LineCap, LineJoin, Shape, StrokeStyle,
};
use crate::geometry::{Matrix, Path, Point, Segment};
use crate::rasterizer::{Image, ImageTooLarge, Rasterizer, image_size};

/// Strokes are never thinner than this, in pixels, so that they do not
/// fade away when the page is small.
const MIN_STROKE_WIDTH: f64 = 1.0;
/// Dashes that repeat in less than this, in pixels, cannot be told apart.
const MIN_DASH_PERIOD: f64 = 0.25;
/// Most dashes drawn one by one in a page.
const MAX_DASHES: f64 = 1e6;
/// A curve that goes farther than this, in pixels, is drawn as a line:
/// vello_cpu runs out of memory splitting it, and its numbers, of 32 bits,
/// have lost the shape of the curve anyway.
const MAX_CURVE: f64 = 1e7;
/// Points stay within this distance, in pixels.
const MAX_COORDINATE: f64 = 1e9;
/// Strokes stretched more than this times are flat, and not drawn.
const MAX_STRETCH: f64 = 1e4;

/// Keeps its threads and memory from one page to the next.
#[derive(Default)]
pub struct VelloCpu {
    context: Option<RenderContext>,
    resources: Resources,
}

impl Rasterizer for VelloCpu {
    fn render(&mut self, list: &DisplayList, scale: f64) -> Result<Image, ImageTooLarge> {
        let (width, height) = image_size(list.width, list.height, scale)?;
        let context = match &mut self.context {
            Some(context) if (context.width(), context.height()) == (width, height) => {
                context.reset();
                context
            }
            // Other sizes start again.
            context => context.insert(RenderContext::new(width, height)),
        };
        let mut painter = Painter {
            context,
            page: Matrix([scale, 0.0, 0.0, scale, 0.0, 0.0]),
            dashes_left: MAX_DASHES,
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
}

impl Painter<'_> {
    fn draw(&mut self, item: &Item) {
        match item {
            Item::Fill { shape, rule, color } => {
                let outline = self.outline(shape, *rule);
                self.context.set_paint(paint(*color));
                self.context.fill_path(&outline);
            }
            Item::Stroke {
                shape,
                style,
                color,
            } => self.stroke(shape, style, *color),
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
        // The path grows to the size it has in pixels and the matrix only
        // turns and deforms it: vello_cpu takes the precision of the line
        // from the numbers a and d, which are 0 in a page turned 90 degrees.
        let [a, b, c, d, e, f] = matrix.0;
        let turn = [a / scale, b / scale, c / scale, d / scale];
        // Also false for a scale of 0, which gives no numbers.
        if !turn.iter().all(|number| number.abs() <= MAX_STRETCH) {
            return;
        }
        let width = (style.width * scale).clamp(MIN_STROKE_WIDTH, MAX_CURVE);
        let mut stroke = Stroke::new(width)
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
            .with_miter_limit(style.miter_limit);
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
        let [a, b, c, d] = turn;
        self.context.set_transform(Affine::new([a, b, c, d, e, f]));
        self.context.set_stroke(stroke);
        self.context.set_paint(paint(color));
        let grow = Matrix([scale, 0.0, 0.0, scale, 0.0, 0.0]);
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
    /// `None` for a solid line.
    fn new(style: &StrokeStyle, scale: f64) -> Option<Self> {
        if style.dashes.is_empty() {
            return None;
        }
        let mut lengths: Vec<f64> = style.dashes.iter().map(|length| length * scale).collect();
        if lengths.len() % 2 == 1 {
            lengths.extend_from_within(..);
        }
        let period: f64 = lengths.iter().sum();
        let ink: f64 = lengths.iter().step_by(2).sum();
        Some(Self {
            lengths,
            period,
            phase: (style.dash_phase * scale).rem_euclid(period),
            ink: ink / period,
        })
    }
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
    let is_far = |(x, y): (f64, f64)| x.abs().max(y.abs()) > MAX_CURVE;
    let mut outline = BezPath::with_capacity(path.segments().len());
    for segment in path.segments() {
        match *segment {
            Segment::Move(point) => outline.move_to(at(point)),
            Segment::Line(point) => outline.line_to(at(point)),
            Segment::Curve(a, b, point) => {
                let (a, b, point) = (at(a), at(b), at(point));
                if is_far(a) || is_far(b) || is_far(point) {
                    outline.line_to(point);
                } else {
                    outline.curve_to(a, b, point);
                }
            }
            Segment::Close => outline.close_path(),
        }
    }
    outline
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
#[path = "vello_tests.rs"]
mod tests;
