//! Runs the operators of a page and writes down what they draw
//! (ISO 32000-2 §8 and Annex A).

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use readit_core::content::Content;
use readit_core::document::Document;
use readit_core::error::Result;
use readit_core::object::{Dictionary, Object, ObjectId};
use readit_core::page::{Page, Rotation};

use crate::color::ColorSpace;
use crate::dict::{entry, number, number_array};
use crate::display_list::{Color, DisplayList, FillRule, Item, Shape, Skipped};
use crate::geometry::{Matrix, Path, Point};
use crate::resources::{Form, Resources, XObject};
use crate::state::{Side, State};

/// Most bytes of content run for one page, counting a form each time it is
/// drawn: a small file may draw the same form millions of times.
const MAX_WORK: usize = 256 << 20;
/// What drawing a form costs apart from its content.
const FORM_WORK: usize = 64;
/// Most path segments, items and dashes of a display list: up to about 1 GB.
const MAX_PARTS: usize = 8 << 20;
/// Most states saved at the same time.
const MAX_SAVED: usize = 100_000;
/// Most forms inside forms, so that a hostile file cannot overflow the stack.
const MAX_FORM_DEPTH: usize = 64;

/// What `page` draws. Operators that cannot be understood are ignored, as
/// other readers do; a page over the limits is cut short.
pub fn display_list(doc: &Document, page: &Page) -> Result<DisplayList> {
    let content = doc.page_content(page)?;
    let resources = Resources::read(doc, &page.resources);
    let (width, height, matrix) = page_space(page);
    let mut interpreter = Interpreter::new(doc, matrix);
    interpreter.run(&content, &resources);
    interpreter.close_clips(0);
    Ok(DisplayList {
        width,
        height,
        items: interpreter.items,
        skipped: interpreter.skipped,
    })
}

/// The size of the page as shown, and the matrix that takes its coordinates
/// there: crop box corner at the origin, `y` downwards, rotation applied.
fn page_space(page: &Page) -> (f64, f64, Matrix) {
    let crop = &page.crop_box;
    let (left, bottom, right, top) = (crop.left(), crop.bottom(), crop.right(), crop.top());
    let (width, height) = (crop.width(), crop.height());
    match page.rotation {
        Rotation::Deg0 => (width, height, Matrix([1.0, 0.0, 0.0, -1.0, -left, top])),
        Rotation::Deg90 => (height, width, Matrix([0.0, 1.0, 1.0, 0.0, -bottom, -left])),
        Rotation::Deg180 => (width, height, Matrix([-1.0, 0.0, 0.0, 1.0, right, -bottom])),
        Rotation::Deg270 => (height, width, Matrix([0.0, -1.0, -1.0, 0.0, top, right])),
    }
}

struct Interpreter<'a> {
    doc: &'a Document,
    items: Vec<Item>,
    skipped: BTreeSet<Skipped>,
    state: State,
    saved: Vec<State>,
    /// The saved states that belong to the content being run start here.
    first_saved: usize,
    path: Path,
    /// Set by `W`: the path also clips once it is painted.
    pending_clip: Option<FillRule>,
    xobjects: HashMap<ObjectId, XObject>,
    /// The forms being drawn, each inside the one before.
    open_forms: Vec<ObjectId>,
    work_left: usize,
    parts_left: usize,
    /// Set when a limit is reached: nothing else is drawn.
    stopped: bool,
}

impl<'a> Interpreter<'a> {
    fn new(doc: &'a Document, matrix: Matrix) -> Self {
        Self {
            doc,
            items: Vec::new(),
            skipped: BTreeSet::new(),
            state: State::new(matrix),
            saved: Vec::new(),
            first_saved: 0,
            path: Path::default(),
            pending_clip: None,
            xobjects: HashMap::new(),
            open_forms: Vec::new(),
            work_left: MAX_WORK,
            parts_left: MAX_PARTS,
            stopped: false,
        }
    }

    /// Runs `content` and leaves the state as it was, except for what the
    /// content changed without `q`.
    fn run(&mut self, content: &[u8], resources: &Resources) {
        let outer = std::mem::replace(&mut self.first_saved, self.saved.len());
        self.spend_work(content.len());
        let mut reader = Content::new(content);
        let mut operands = Vec::new();
        while !self.stopped
            && let Some(operator) = reader.next_operator(&mut operands)
        {
            self.operator(operator, &operands, resources);
        }
        while self.saved.len() > self.first_saved {
            self.restore();
        }
        self.first_saved = outer;
        self.path = Path::default();
        self.pending_clip = None;
    }

    fn operator(&mut self, operator: &[u8], operands: &[Object], resources: &Resources) {
        // The groups are disjoint; the first that knows the operator runs it.
        let _known = self.path_operator(operator, operands)
            || self.painting_operator(operator)
            || self.state_operator(operator, operands)
            || self.style_operator(operator, operands)
            || self.device_color_operator(operator, operands)
            || self.color_operator(operator, operands, resources)
            || self.resource_operator(operator, operands, resources)
            || self.skipped_operator(operator);
    }

    // Limits.

    fn stop(&mut self) {
        self.stopped = true;
        self.skipped.insert(Skipped::Rest);
    }

    fn spend_work(&mut self, bytes: usize) {
        match self.work_left.checked_sub(bytes) {
            Some(left) => self.work_left = left,
            None => self.stop(),
        }
    }

    fn spend_parts(&mut self, parts: usize) {
        match self.parts_left.checked_sub(parts) {
            Some(left) => self.parts_left = left,
            None => self.stop(),
        }
    }

    fn push(&mut self, item: Item) {
        self.spend_parts(1);
        self.items.push(item);
    }

    // Paths.

    fn path_operator(&mut self, operator: &[u8], operands: &[Object]) -> bool {
        match operator {
            b"m" => self.with_points(operands, |path, [p]| path.move_to(p)),
            b"l" => self.with_points(operands, |path, [p]| path.line_to(p)),
            b"c" => self.with_points(operands, |path, [a, b, p]| path.curve_to(a, b, p)),
            b"v" => self.with_points(operands, |path, [b, p]| {
                let start = path.current_point().unwrap_or(b);
                path.curve_to(start, b, p);
            }),
            b"y" => self.with_points(operands, |path, [a, p]| path.curve_to(a, p, p)),
            b"re" => self.with_points(operands, |path, [corner, size]| {
                path.rectangle(corner, size.x, size.y);
            }),
            b"h" => self.with_points(operands, |path, []| path.close()),
            _ => return false,
        }
        true
    }

    /// Adds to the path what `draw` makes of the last `N` pairs of numbers.
    fn with_points<const N: usize>(
        &mut self,
        operands: &[Object],
        draw: impl FnOnce(&mut Path, [Point; N]),
    ) {
        let Some(first) = operands.len().checked_sub(2 * N) else {
            return;
        };
        let mut points = [Point::new(0.0, 0.0); N];
        for (point, pair) in points.iter_mut().zip(operands[first..].chunks(2)) {
            let (Some(x), Some(y)) = (number(&pair[0]), number(&pair[1])) else {
                return;
            };
            *point = Point::new(x, y);
        }
        let before = self.path.segments().len();
        draw(&mut self.path, points);
        self.spend_parts(self.path.segments().len() - before);
    }

    fn painting_operator(&mut self, operator: &[u8]) -> bool {
        use FillRule::{EvenOdd, NonZero};
        let (close, fill, stroke) = match operator {
            b"f" | b"F" => (false, Some(NonZero), false),
            b"f*" => (false, Some(EvenOdd), false),
            b"S" => (false, None, true),
            b"s" => (true, None, true),
            b"B" => (false, Some(NonZero), true),
            b"B*" => (false, Some(EvenOdd), true),
            b"b" => (true, Some(NonZero), true),
            b"b*" => (true, Some(EvenOdd), true),
            b"n" => (false, None, false),
            _ => return false,
        };
        if close {
            self.path.close();
        }
        self.paint(fill, stroke);
        true
    }

    /// Paints the path and forgets it, clipping with it if `W` said so.
    fn paint(&mut self, fill: Option<FillRule>, stroke: bool) {
        let shape = Shape {
            path: Arc::new(std::mem::take(&mut self.path)),
            transform: self.state.matrix,
        };
        if !shape.path.is_empty() {
            if let Some(rule) = fill {
                self.fill(shape.clone(), rule);
            }
            if stroke {
                self.stroke(shape.clone());
            }
        }
        if let Some(rule) = self.pending_clip.take() {
            self.clip(shape, rule);
        }
    }

    fn fill(&mut self, shape: Shape, rule: FillRule) {
        if let Some(color) = self.visible_color(Side::Fill) {
            self.push(Item::Fill { shape, rule, color });
        }
    }

    fn stroke(&mut self, shape: Shape) {
        if let Some(color) = self.visible_color(Side::Stroke) {
            let style = self.state.style.clone();
            self.spend_parts(style.dashes.len());
            self.push(Item::Stroke {
                shape,
                style,
                color,
            });
        }
    }

    /// The color to paint with, noting down what is not exact.
    fn visible_color(&mut self, side: Side) -> Option<Color> {
        let ink = *self.state.ink(side);
        let Some(color) = ink.color else {
            self.skipped.insert(Skipped::Patterns);
            return None;
        };
        if ink.space.is_approximate() {
            self.skipped.insert(Skipped::Colors);
        }
        Some(Color {
            alpha: ink.alpha,
            ..color
        })
    }

    fn clip(&mut self, shape: Shape, rule: FillRule) {
        self.push(Item::Clip { shape, rule });
        self.state.clips += 1;
    }

    /// Closes the newest clips until `clips` are left.
    fn close_clips(&mut self, clips: usize) {
        for _ in clips..self.state.clips {
            self.push(Item::Unclip);
        }
    }

    // State.

    fn state_operator(&mut self, operator: &[u8], operands: &[Object]) -> bool {
        match operator {
            b"q" => self.save(),
            b"Q" if self.saved.len() > self.first_saved => self.restore(),
            b"cm" => {
                if let Some(matrix) = last_numbers(operands) {
                    self.concatenate(Matrix(matrix));
                }
            }
            b"W" => self.pending_clip = Some(FillRule::NonZero),
            b"W*" => self.pending_clip = Some(FillRule::EvenOdd),
            _ => return false,
        }
        true
    }

    fn save(&mut self) {
        self.saved.push(self.state.clone());
        if self.saved.len() > MAX_SAVED {
            self.stop();
        }
    }

    fn restore(&mut self) {
        if let Some(state) = self.saved.pop() {
            self.close_clips(state.clips);
            self.state = state;
        }
    }

    /// Applies `matrix` before the current one, unless numbers overflow.
    fn concatenate(&mut self, matrix: Matrix) {
        let matrix = matrix.then(&self.state.matrix);
        if matrix.is_finite() {
            self.state.matrix = matrix;
        }
    }

    fn style_operator(&mut self, operator: &[u8], operands: &[Object]) -> bool {
        let set = match operator {
            b"w" => State::set_line_width,
            b"J" => State::set_line_cap,
            b"j" => State::set_line_join,
            b"M" => State::set_miter_limit,
            b"d" => {
                self.set_dashes(operands);
                return true;
            }
            _ => return false,
        };
        if let Some([value]) = last_numbers(operands) {
            set(&mut self.state, value);
        }
        true
    }

    /// `[dashes] phase`, as in the operator `d` and in `/D`.
    fn set_dashes(&mut self, operands: &[Object]) {
        let [.., dashes, phase] = operands else {
            return;
        };
        if let (Some(dashes), Some(phase)) = (number_array(self.doc, dashes), number(phase)) {
            self.spend_parts(dashes.len());
            self.state.set_dashes(dashes, phase);
        }
    }

    /// The operator `gs`: many parameters at once (ISO 32000-2 §8.4.5).
    fn apply_state(&mut self, dict: &Dictionary) {
        let doc = self.doc;
        let value = |key| number(&entry(doc, dict, key));
        let style = [
            ("LW", State::set_line_width as fn(&mut State, f64)),
            ("LC", State::set_line_cap),
            ("LJ", State::set_line_join),
            ("ML", State::set_miter_limit),
            ("ca", |state, alpha| state.fill.set_alpha(alpha)),
            ("CA", |state, alpha| state.stroke.set_alpha(alpha)),
        ];
        for (key, set) in style {
            if let Some(value) = value(key) {
                set(&mut self.state, value);
            }
        }
        if let Object::Array(dash) = entry(doc, dict, "D") {
            let dash: Vec<_> = dash.iter().filter_map(|o| doc.resolve(o).ok()).collect();
            self.set_dashes(&dash);
        }
        if !is_normal_blend(&entry(doc, dict, "BM")) {
            self.skipped.insert(Skipped::BlendModes);
        }
        if let Object::Dictionary(_) = entry(doc, dict, "SMask") {
            self.skipped.insert(Skipped::SoftMasks);
        }
    }

    // Colors.

    fn device_color_operator(&mut self, operator: &[u8], operands: &[Object]) -> bool {
        let (side, space) = match operator {
            b"g" => (Side::Fill, ColorSpace::Gray),
            b"G" => (Side::Stroke, ColorSpace::Gray),
            b"rg" => (Side::Fill, ColorSpace::Rgb),
            b"RG" => (Side::Stroke, ColorSpace::Rgb),
            b"k" => (Side::Fill, ColorSpace::Cmyk),
            b"K" => (Side::Stroke, ColorSpace::Cmyk),
            _ => return false,
        };
        self.state
            .ink(side)
            .set_components(space, &numbers(operands));
        true
    }

    fn color_operator(
        &mut self,
        operator: &[u8],
        operands: &[Object],
        resources: &Resources,
    ) -> bool {
        match operator {
            b"cs" => self.set_color_space(Side::Fill, operands, resources),
            b"CS" => self.set_color_space(Side::Stroke, operands, resources),
            b"sc" | b"scn" => self.set_color(Side::Fill, operands),
            b"SC" | b"SCN" => self.set_color(Side::Stroke, operands),
            _ => return false,
        }
        true
    }

    fn set_color_space(&mut self, side: Side, operands: &[Object], resources: &Resources) {
        if let [.., Object::Name(name)] = operands {
            let space = resources.color_space(name);
            self.state.ink(side).set_space(space);
        }
    }

    fn set_color(&mut self, side: Side, operands: &[Object]) {
        let ink = self.state.ink(side);
        if let [.., Object::Name(_)] = operands {
            ink.set_space(ColorSpace::Pattern);
        } else {
            ink.set_components(ink.space, &numbers(operands));
        }
    }

    // Resources and what they contain.

    fn resource_operator(
        &mut self,
        operator: &[u8],
        operands: &[Object],
        resources: &Resources,
    ) -> bool {
        let [.., Object::Name(name)] = operands else {
            return false;
        };
        match operator {
            b"gs" => {
                if let Some(state) = resources.states.get(name) {
                    self.apply_state(state);
                }
            }
            b"Do" => {
                if let Some(id) = resources.xobjects.get(name) {
                    self.draw_xobject(*id, resources);
                }
            }
            _ => return false,
        }
        true
    }

    fn draw_xobject(&mut self, id: ObjectId, resources: &Resources) {
        match self.xobject(id) {
            XObject::Form(form) => self.draw_form(id, &form, resources),
            XObject::Image => {
                self.skipped.insert(Skipped::Images);
            }
            XObject::Nothing => {}
        }
    }

    /// The object `id`, read only the first time.
    fn xobject(&mut self, id: ObjectId) -> XObject {
        if let Some(known) = self.xobjects.get(&id) {
            return known.clone();
        }
        let xobject = XObject::read(self.doc, id);
        if let XObject::Form(form) = &xobject {
            let resources = form.resources.as_ref().map_or(0, Resources::len);
            self.spend_work(resources * FORM_WORK);
        }
        self.xobjects.insert(id, xobject.clone());
        xobject
    }

    fn draw_form(&mut self, id: ObjectId, form: &Form, outer: &Resources) {
        // A form that draws itself would never end.
        if self.open_forms.contains(&id) {
            return;
        }
        if self.open_forms.len() == MAX_FORM_DEPTH {
            self.skipped.insert(Skipped::Rest);
            return;
        }
        self.open_forms.push(id);
        self.spend_work(FORM_WORK);
        let alpha = self.state.fill.alpha;
        let group = form.is_group && alpha < 1.0;
        if group {
            self.push(Item::Group { alpha });
        }
        self.save();
        if form.is_group {
            self.state.fill.alpha = 1.0;
            self.state.stroke.alpha = 1.0;
        }
        self.concatenate(form.matrix);
        self.clip_to_box(form);
        self.run(&form.content, form.resources.as_ref().unwrap_or(outer));
        self.restore();
        if group {
            self.push(Item::EndGroup);
        }
        self.open_forms.pop();
    }

    fn clip_to_box(&mut self, form: &Form) {
        let Some(bbox) = form.bbox else {
            return;
        };
        let mut path = Path::default();
        let corner = Point::new(bbox.left(), bbox.bottom());
        path.rectangle(corner, bbox.width(), bbox.height());
        self.spend_parts(path.segments().len());
        let shape = Shape {
            path: Arc::new(path),
            transform: self.state.matrix,
        };
        self.clip(shape, FillRule::NonZero);
    }

    fn skipped_operator(&mut self, operator: &[u8]) -> bool {
        let skipped = match operator {
            b"Tj" | b"TJ" | b"'" | b"\"" => Skipped::Text,
            b"BI" => Skipped::Images,
            b"sh" => Skipped::Shadings,
            _ => return false,
        };
        self.skipped.insert(skipped);
        true
    }
}

fn numbers(operands: &[Object]) -> Vec<f64> {
    operands.iter().filter_map(number).collect()
}

/// The last `N` operands, if all are numbers.
fn last_numbers<const N: usize>(operands: &[Object]) -> Option<[f64; N]> {
    let first = operands.len().checked_sub(N)?;
    let mut values = [0.0; N];
    for (value, operand) in values.iter_mut().zip(&operands[first..]) {
        *value = number(operand)?;
    }
    Some(values)
}

/// Whether `/BM` paints over what is below, as when it is missing. In an
/// array, the first mode counts.
fn is_normal_blend(mode: &Object) -> bool {
    match mode {
        Object::Name(name) => matches!(name.as_bytes(), b"Normal" | b"Compatible"),
        Object::Array(modes) => modes.first().is_none_or(is_normal_blend),
        _ => true,
    }
}

#[cfg(test)]
#[path = "interpreter_tests.rs"]
mod tests;
