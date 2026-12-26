//! How much of each pixel a path covers, reading the path little by little.
//! `vello_cpu` keeps every place where a line crosses the page, and a path of
//! many lines would exhaust the memory. Here it only depends on the pixels.

use vello_cpu::Mask;
use vello_cpu::kurbo::{
    self, Affine, BezPath, Cap, ParamCurve, ParamCurveDeriv, PathEl, PathSeg, Point, Rect, Stroke,
    StrokeCtx, StrokeOpts,
};
use vello_cpu::peniko::Fill;

use crate::rasterizer::Stop;

/// How far, in pixels, a curve may be from its lines: as in vello_cpu.
const TOLERANCE: f64 = 0.25;
/// The line of a longer path is found in pieces of about this many segments.
const PIECE: usize = 256;

/// The pixels of a band, before the rule that says what is inside.
pub(super) struct Coverage<'a> {
    size: (u16, u16),
    /// How much each pixel adds to the ones on its right, by rows, with two
    /// more at the end of each one for what is out.
    changes: Vec<f32>,
    /// Once it is on, nothing else is added.
    stop: &'a Stop<'a>,
}

impl<'a> Coverage<'a> {
    pub(super) fn new(size: (u16, u16), stop: &'a Stop) -> Self {
        Self {
            size,
            changes: vec![0.0; (usize::from(size.0) + 2) * usize::from(size.1)],
            stop,
        }
    }

    /// Adds what is inside of `path`, already in the pixels of the band.
    pub(super) fn fill(&mut self, path: impl IntoIterator<Item = PathEl>) {
        let mut start = Point::ZERO;
        let mut pen = start;
        for element in path {
            if self.stop.is_on() {
                return;
            }
            let end = match element {
                PathEl::MoveTo(point) => {
                    self.line(pen, start);
                    start = point;
                    point
                }
                PathEl::LineTo(point) => {
                    self.line(pen, point);
                    point
                }
                PathEl::ClosePath => {
                    self.line(pen, start);
                    start
                }
                PathEl::QuadTo(a, point) => {
                    self.curve(pen, element, &[pen, a, point], point);
                    point
                }
                PathEl::CurveTo(a, b, point) => {
                    self.curve(pen, element, &[pen, a, b, point], point);
                    point
                }
            };
            pen = end;
        }
        self.line(pen, start);
    }

    fn curve(&mut self, start: Point, curve: PathEl, points: &[Point], end: Point) {
        let bounds = Rect::from_points(start, end);
        let bounds = points
            .iter()
            .fold(bounds, |bounds, point| bounds.union_pt(*point));
        if !self.is_seen(&bounds) {
            return;
        }
        let mut pen = start;
        kurbo::flatten([PathEl::MoveTo(start), curve], TOLERANCE, |element| {
            if let PathEl::LineTo(point) = element {
                self.line(pen, point);
                pen = point;
            }
        });
    }

    /// Whether what is inside `bounds` changes some pixel. What is on the left
    /// does.
    fn is_seen(&self, bounds: &Rect) -> bool {
        bounds.y1 > 0.0 && bounds.y0 < f64::from(self.size.1) && bounds.x0 < f64::from(self.size.0)
    }

    /// Adds what is on the right of a line, or takes it away if it goes up.
    fn line(&mut self, from: Point, to: Point) {
        let (sign, top, bottom) = if from.y < to.y {
            (1.0, from, to)
        } else {
            (-1.0, to, from)
        };
        let (width, height) = (f64::from(self.size.0), f64::from(self.size.1));
        let (first, last) = (top.y.max(0.0), bottom.y.min(height));
        // What is not a number is not seen.
        let is_seen = first < last && top.x.min(bottom.x) < width;
        if !is_seen {
            return;
        }
        let slope = (bottom.x - top.x) / (bottom.y - top.y);
        let (low, high) = (top.x.min(bottom.x), top.x.max(bottom.x));
        let x = |y: f64| (top.x + (y - top.y) * slope).clamp(low, high);
        // Where it crosses the sides of the page.
        let crossing = |side: f64| {
            let y = top.y + (side - top.x) / slope;
            if y.is_finite() {
                y.clamp(first, last)
            } else {
                first
            }
        };
        let (a, b) = (crossing(0.0), crossing(width));
        let mut start = first;
        for end in [a.min(b), a.max(b), last] {
            if start < end {
                let side = |y: f64| x(y).clamp(0.0, width);
                let middle = x((start + end) / 2.0);
                if middle <= 0.0 {
                    self.inner_line((0.0, start), (0.0, end), sign);
                } else if middle < width {
                    self.inner_line((side(start), start), (side(end), end), sign);
                }
            }
            start = start.max(end);
        }
    }

    /// The same for a line inside of the band, from top to bottom.
    fn inner_line(&mut self, (x0, y0): (f64, f64), (x1, y1): (f64, f64), sign: f64) {
        let row = usize::from(self.size.0) + 2;
        let slope = (x1 - x0) / (y1 - y0);
        let (low, high) = (x0.min(x1), x0.max(x1));
        let x = |y: f64| (x0 + (y - y0) * slope).clamp(low, high);
        let mut start = (y0, x0);
        for y in y0 as usize..(y1.ceil() as usize).min(self.size.1.into()) {
            let bottom = y1.min(y as f64 + 1.0);
            let end = (bottom, x(bottom));
            let amount = (end.0 - start.0) * sign;
            let (left, right) = (start.1.min(end.1), start.1.max(end.1));
            self.part(&(y * row..(y + 1) * row), left, right, amount);
            start = end;
        }
    }

    /// The part of a line in a row, from the column `left` to `right`.
    fn part(&mut self, row: &std::ops::Range<usize>, left: f64, right: f64, amount: f64) {
        let Some(row) = self.changes.get_mut(row.clone()) else {
            return;
        };
        let first = left as usize;
        // What is covered of each pixel is what is on the right of the line.
        // All the pixels before have none, and all those after have it all.
        let mut before = 0.0;
        if right <= first as f64 + 1.0 {
            let covered = 1.0 - ((left + right) / 2.0 - first as f64);
            before = amount * covered;
            row[first] += before as f32;
            row[first + 1] += (amount - before) as f32;
            return;
        }
        let density = amount / (right - left);
        // The area on the right of the line in the pixels until `x`.
        let area = |x: f64| {
            let inside = (x.min(right) - left).max(0.0);
            density * (inside * inside / 2.0 + inside * (x - x.min(right)))
        };
        let last = right.ceil() as usize;
        let mut total = 0.0;
        for (i, change) in row[first..=last].iter_mut().enumerate() {
            let next = area((first + i + 1) as f64);
            let covered = next - total;
            *change += (covered - before) as f32;
            (total, before) = (next, covered);
        }
    }

    /// Adds the line of `path` with the shape of `stroke`; `place` goes after
    /// it has its width.
    pub(super) fn stroke(&mut self, path: &BezPath, stroke: &Stroke, place: Affine) {
        let [a, _, _, d, ..] = place.as_coeffs();
        let solid = Stroke {
            dash_pattern: Default::default(),
            ..stroke.clone()
        };
        let mut pieces = Pieces {
            coverage: self,
            stroke: &solid,
            place,
            tolerance: TOLERANCE / a.abs().max(d.abs()).max(1.0),
            context: StrokeCtx::default(),
            head: None,
            piece: BezPath::new(),
            subpath: 0,
            start: Point::ZERO,
            pen: Point::ZERO,
        };
        let elements = path.iter();
        if stroke.dash_pattern.is_empty() {
            elements.for_each(|element| pieces.add(element));
        } else {
            kurbo::dash(elements, stroke.dash_offset, &stroke.dash_pattern)
                .for_each(|element| pieces.add(element));
        }
        pieces.end_subpath();
        pieces.draw_whole();
    }

    /// The part of each pixel that is inside, and also inside of `other`.
    /// `None` if there is nothing.
    pub(super) fn mask(self, rule: Fill, other: Option<&Mask>) -> Option<Mask> {
        let (width, height) = self.size;
        let mut mask = Vec::with_capacity(usize::from(width) * usize::from(height));
        let rows = self.changes.chunks_exact(usize::from(width) + 2);
        for (y, row) in (0..height).zip(rows) {
            let mut area = 0.0;
            for (x, change) in (0..width).zip(row) {
                area += change;
                let covered = match rule {
                    Fill::NonZero => area.abs().min(1.0),
                    Fill::EvenOdd => (area - 2.0 * (area * 0.5 + 0.5).floor()).abs(),
                };
                let covered = (covered * 255.0 + 0.5) as u8;
                let below = other.map_or(u8::MAX, |other| other.sample(x, y));
                mask.push(both(covered, below));
            }
        }
        let is_seen = mask.iter().any(|part| *part > 0);
        is_seen.then(|| Mask::from_parts(mask, width, height))
    }
}

/// One part of the other, from 0 to 255. It rounds like vello_cpu, since with
/// many clips a small difference grows.
fn both(a: u8, b: u8) -> u8 {
    ((u16::from(a) * u16::from(b) + 255) >> 8) as u8
}

/// Finds the shape of a line in pieces. They are cut in the middle of a
/// segment, without a cap: there, the end of a piece and the start of the next
/// one go through the same points in opposite directions, and add nothing.
struct Pieces<'a, 'b> {
    coverage: &'a mut Coverage<'b>,
    /// Without dashes.
    stroke: &'a Stroke,
    place: Affine,
    tolerance: f64,
    context: StrokeCtx,
    /// The first piece of the subpath once it is cut. It waits, since it goes
    /// after the last one if the subpath is closed.
    head: Option<BezPath>,
    /// Whole subpaths and the last one, or its last piece if it is cut.
    piece: BezPath,
    /// Where the last subpath starts in `piece`.
    subpath: usize,
    start: Point,
    pen: Point,
}

impl Pieces<'_, '_> {
    fn add(&mut self, element: PathEl) {
        let segment = match element {
            PathEl::MoveTo(point) => {
                self.end_subpath();
                self.move_to(point);
                return;
            }
            PathEl::ClosePath => {
                self.close();
                return;
            }
            PathEl::LineTo(point) => PathSeg::Line(kurbo::Line::new(self.pen, point)),
            PathEl::QuadTo(a, point) => PathSeg::Quad(kurbo::QuadBez::new(self.pen, a, point)),
            PathEl::CurveTo(a, b, point) => {
                PathSeg::Cubic(kurbo::CubicBez::new(self.pen, a, b, point))
            }
        };
        self.pen = segment.end();
        if self.piece.elements().len() - self.subpath < PIECE || !can_be_cut(&segment) {
            self.piece.push(element);
            return;
        }
        let (before, after) = (segment.subsegment(0.0..0.5), segment.subsegment(0.5..1.0));
        self.piece.push(before.as_path_el());
        if self.head.is_some() {
            self.draw(Cap::Butt, Cap::Butt);
        } else {
            let head = self.piece.elements()[self.subpath..].to_vec();
            self.piece.truncate(self.subpath);
            self.draw_whole();
            self.head = Some(BezPath::from_vec(head));
        }
        self.piece.move_to(after.start());
        self.piece.push(after.as_path_el());
    }

    fn move_to(&mut self, point: Point) {
        if self.piece.elements().len() >= PIECE {
            self.draw_whole();
        }
        self.subpath = self.piece.elements().len();
        self.piece.move_to(point);
        (self.start, self.pen) = (point, point);
    }

    fn close(&mut self) {
        if let Some(head) = self.head.take() {
            if self.pen != self.start {
                self.piece.line_to(self.start);
            }
            self.piece.extend(head.into_iter().skip(1));
            self.draw(Cap::Butt, Cap::Butt);
        } else {
            self.piece.close_path();
        }
        // What follows starts there, if it is not another subpath.
        self.move_to(self.start);
    }

    fn end_subpath(&mut self) {
        if let Some(head) = self.head.take() {
            self.draw(Cap::Butt, self.stroke.end_cap);
            self.piece = head;
            self.draw(self.stroke.start_cap, Cap::Butt);
        } else if self.piece.elements().len() == self.subpath + 1 {
            // Nothing was drawn from that point.
            self.piece.truncate(self.subpath);
        }
        self.subpath = self.piece.elements().len();
    }

    /// Draws the subpaths of the piece, that are not cut.
    fn draw_whole(&mut self) {
        self.draw(self.stroke.start_cap, self.stroke.end_cap);
    }

    /// Draws the piece and leaves it empty.
    fn draw(&mut self, start_cap: Cap, end_cap: Cap) {
        let piece = std::mem::take(&mut self.piece);
        self.subpath = 0;
        // The farthest that a corner or an end goes.
        let reach = self.stroke.width * self.stroke.miter_limit.max(2.0);
        let bounds = piece.control_box().inflate(reach, reach);
        let bounds = self.place.transform_rect_bbox(bounds);
        if piece.is_empty() || !self.coverage.is_seen(&bounds) || self.coverage.stop.is_on() {
            return;
        }
        let stroke = Stroke {
            start_cap,
            end_cap,
            ..self.stroke.clone()
        };
        let (tolerance, options) = (self.tolerance, StrokeOpts::default());
        kurbo::stroke_with(&piece, &stroke, &options, tolerance, &mut self.context);
        let place = self.place;
        let shape = self.context.output().iter();
        self.coverage.fill(shape.map(|element| place * element));
    }
}

/// Whether its halves have the same direction where they meet.
fn can_be_cut(segment: &PathSeg) -> bool {
    let middle = segment.eval(0.5);
    let direction = match segment {
        PathSeg::Line(line) => line.p1 - line.p0,
        PathSeg::Quad(curve) => curve.deriv().eval(0.5).to_vec2(),
        PathSeg::Cubic(curve) => curve.deriv().eval(0.5).to_vec2(),
    };
    middle != segment.start() && middle != segment.end() && direction.hypot() > 1e-6
}
