//! Points, matrices and paths.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// The PDF matrix `[a b c d e f]`: `(x, y)` goes to
/// `(a·x + c·y + e, b·x + d·y + f)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matrix(pub [f64; 6]);

impl Matrix {
    pub const IDENTITY: Matrix = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    /// The matrix that applies `self` first and `next` to the result.
    pub fn then(&self, next: &Matrix) -> Matrix {
        let [a, b, c, d, e, f] = self.0;
        let [na, nb, nc, nd, _, _] = next.0;
        let origin = next.apply(Point::new(e, f));
        Matrix([
            a * na + b * nc,
            a * nb + b * nd,
            c * na + d * nc,
            c * nb + d * nd,
            origin.x,
            origin.y,
        ])
    }

    pub fn apply(&self, point: Point) -> Point {
        let [a, b, c, d, e, f] = self.0;
        Point::new(a * point.x + c * point.y + e, b * point.x + d * point.y + f)
    }

    /// The matrix that undoes this one; `None` if it flattens everything.
    pub fn inverse(&self) -> Option<Matrix> {
        let [a, b, c, d, e, f] = self.0;
        let area = a * d - b * c;
        let inverse = Matrix([d, -b, -c, a, c * f - d * e, b * e - a * f].map(|n| n / area));
        inverse.is_finite().then_some(inverse)
    }

    /// How much lengths grow, on average over all directions.
    pub fn scale(&self) -> f64 {
        let [a, b, c, d, _, _] = self.0;
        (a * d - b * c).abs().sqrt()
    }

    pub fn is_finite(&self) -> bool {
        self.0.iter().all(|value| value.is_finite())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Segment {
    Move(Point),
    Line(Point),
    /// A cubic Bézier curve: two control points and the end.
    Curve(Point, Point, Point),
    /// A line back to the start of the subpath.
    Close,
}

/// Subpaths, each starting with a [`Segment::Move`]. Built only with the
/// methods below, so no segment can lack a starting point.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Path {
    segments: Vec<Segment>,
    /// Where the current subpath started and where the pen is.
    pen: Option<(Point, Point)>,
}

impl Path {
    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// Where the next segment would start.
    pub fn current_point(&self) -> Option<Point> {
        self.pen.map(|(_, point)| point)
    }

    pub fn move_to(&mut self, point: Point) {
        self.pen = Some((point, point));
        self.segments.push(Segment::Move(point));
    }

    /// Ignored, like the methods below, if no subpath was started.
    pub fn line_to(&mut self, point: Point) {
        self.draw(point, Segment::Line(point));
    }

    pub fn curve_to(&mut self, control1: Point, control2: Point, point: Point) {
        self.draw(point, Segment::Curve(control1, control2, point));
    }

    /// A curve with one control point.
    pub fn quad_to(&mut self, control: Point, point: Point) {
        let Some(start) = self.current_point() else {
            return;
        };
        let near = |end: Point| {
            let part = |end: f64, control: f64| end + (control - end) * 2.0 / 3.0;
            Point::new(part(end.x, control.x), part(end.y, control.y))
        };
        self.curve_to(near(start), near(point), point);
    }

    /// Adds the subpaths of `other`, moved by `matrix`.
    pub fn append(&mut self, other: &Path, matrix: &Matrix) {
        let at = |point: &Point| matrix.apply(*point);
        self.segments
            .extend(other.segments.iter().map(|segment| match segment {
                Segment::Move(point) => Segment::Move(at(point)),
                Segment::Line(point) => Segment::Line(at(point)),
                Segment::Curve(a, b, point) => Segment::Curve(at(a), at(b), at(point)),
                Segment::Close => Segment::Close,
            }));
        if let Some((start, point)) = &other.pen {
            self.pen = Some((at(start), at(point)));
        }
    }

    pub fn close(&mut self) {
        if let Some((start, point)) = &mut self.pen
            && self.segments.last() != Some(&Segment::Close)
        {
            *point = *start;
            self.segments.push(Segment::Close);
        }
    }

    pub fn rectangle(&mut self, corner: Point, width: f64, height: f64) {
        self.move_to(corner);
        self.line_to(Point::new(corner.x + width, corner.y));
        self.line_to(Point::new(corner.x + width, corner.y + height));
        self.line_to(Point::new(corner.x, corner.y + height));
        self.close();
    }

    fn draw(&mut self, end: Point, segment: Segment) {
        let Some((start, point)) = &mut self.pen else {
            return;
        };
        if self.segments.last() == Some(&Segment::Close) {
            // Drawing after a close starts another subpath at the same point.
            self.segments.push(Segment::Move(*start));
        }
        *point = end;
        self.segments.push(segment);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn p(x: f64, y: f64) -> Point {
        Point::new(x, y)
    }

    #[test]
    fn then_applies_the_matrices_in_order() {
        let double = Matrix([2.0, 0.0, 0.0, 3.0, 1.0, 1.0]);
        let turn = Matrix([0.0, 1.0, -1.0, 0.0, 10.0, 20.0]);
        let point = p(5.0, 7.0);
        let one_by_one = turn.apply(double.apply(point));
        assert_eq!(double.then(&turn).apply(point), one_by_one);
        assert_eq!(one_by_one, p(-12.0, 31.0));
        assert_ne!(turn.then(&double).apply(point), one_by_one);
        assert_eq!(double.then(&Matrix::IDENTITY), double);
    }

    #[test]
    fn scale_is_the_growth_of_lengths() {
        assert_eq!(Matrix([2.0, 0.0, 0.0, 8.0, 5.0, 5.0]).scale(), 4.0);
        assert_eq!(Matrix([0.0, -3.0, 3.0, 0.0, 0.0, 0.0]).scale(), 3.0);
        assert_eq!(Matrix([1.0, 2.0, 1.0, 2.0, 0.0, 0.0]).scale(), 0.0);
        assert!(!Matrix([f64::INFINITY, 0.0, 0.0, 1.0, 0.0, 0.0]).is_finite());
        assert!(Matrix::IDENTITY.is_finite());
    }

    #[test]
    fn nothing_is_drawn_without_a_starting_point() {
        let mut path = Path::default();
        path.line_to(p(1.0, 1.0));
        path.curve_to(p(1.0, 1.0), p(2.0, 2.0), p(3.0, 3.0));
        path.close();
        assert!(path.is_empty());
        assert_eq!(path.current_point(), None);
    }

    #[test]
    fn drawing_after_a_close_starts_a_new_subpath() {
        let mut path = Path::default();
        path.rectangle(p(1.0, 2.0), 10.0, 20.0);
        path.close();
        assert_eq!(path.current_point(), Some(p(1.0, 2.0)));
        path.line_to(p(5.0, 5.0));
        assert_eq!(path.current_point(), Some(p(5.0, 5.0)));
        assert_eq!(
            path.segments(),
            [
                Segment::Move(p(1.0, 2.0)),
                Segment::Line(p(11.0, 2.0)),
                Segment::Line(p(11.0, 22.0)),
                Segment::Line(p(1.0, 22.0)),
                Segment::Close,
                Segment::Move(p(1.0, 2.0)),
                Segment::Line(p(5.0, 5.0)),
            ]
        );
    }
}
