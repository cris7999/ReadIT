//! Runs the operators of a page and writes down what they draw
//! (ISO 32000-2 §8 and Annex A).

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use readit_core::annotations::appearances;
use readit_core::content::Content;
use readit_core::document::Document;
use readit_core::error::Result;
use readit_core::object::{Dictionary, Object, ObjectId, Stream};
use readit_core::page::{Page, Rect, Rotation};

use crate::color::ColorSpace;
use crate::dict::{entry, number, number_array};
use crate::display_list::{Blend, Color, DisplayList, FillRule, Item, Shape, Skipped};
use crate::font::{Font, Meanings};
use crate::geometry::{Matrix, Path, Point};
use crate::image::{Image, read_ahead};
use crate::kept::Kept;
use crate::layers::Layers;
use crate::page_text::{Area, PageText, TextReader};
use crate::resources::{FontEntry, Form, Group, Resources, XObject};
use crate::state::{Side, State};
use crate::text::TextObject;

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

/// The operators that paint a path: whether they close it first, how they
/// fill it and whether they stroke it.
const PAINTING: [(&[u8], bool, Option<FillRule>, bool); 10] = [
    (b"f", false, Some(FillRule::NonZero), false),
    (b"F", false, Some(FillRule::NonZero), false),
    (b"f*", false, Some(FillRule::EvenOdd), false),
    (b"S", false, None, true),
    (b"s", true, None, true),
    (b"B", false, Some(FillRule::NonZero), true),
    (b"B*", false, Some(FillRule::EvenOdd), true),
    (b"b", true, Some(FillRule::NonZero), true),
    (b"b*", true, Some(FillRule::EvenOdd), true),
    (b"n", false, None, false),
];

/// What `page` draws. Operators that cannot be understood are ignored, as
/// other readers do; a page over the limits is cut short.
pub fn display_list(doc: &Document, page: &Page) -> Result<DisplayList> {
    Cache::default().display_list(doc, page)
}

/// What the pages of a document share, kept to read it only once. Each
/// document needs its own.
#[derive(Default)]
pub struct Cache {
    pub(crate) images: Kept<Image>,
    pub(crate) fonts: Kept<Option<Rc<Font>>>,
    pub(crate) meanings: Kept<Rc<Meanings>>,
}

impl Cache {
    /// The same as [`display_list`], but faster if the page has something that
    /// was in others.
    pub fn display_list(&mut self, doc: &Document, page: &Page) -> Result<DisplayList> {
        self.display_list_within(doc, page, MAX_PARTS)
    }

    fn display_list_within(
        &mut self,
        doc: &Document,
        page: &Page,
        max_parts: usize,
    ) -> Result<DisplayList> {
        let interpreter = self.run_page(doc, page, max_parts, None)?;
        let (width, height) = page_size(page);
        Ok(DisplayList {
            width,
            height,
            items: interpreter.items,
            skipped: interpreter.skipped,
        })
    }

    /// The same as [`page_text`], but faster if the page has fonts that were
    /// in others.
    pub fn page_text(&mut self, doc: &Document, page: &Page) -> Result<PageText> {
        let reader = Some(TextReader::default());
        let interpreter = self.run_page(doc, page, MAX_PARTS, reader)?;
        Ok(interpreter.reader.unwrap_or_default().finish())
    }

    /// Runs the whole content of `page`: to read it if there is a `reader`,
    /// or else to draw it.
    fn run_page<'a>(
        &mut self,
        doc: &'a Document,
        page: &Page,
        max_parts: usize,
        reader: Option<TextReader>,
    ) -> Result<Interpreter<'a>> {
        let content = doc.page_content(page)?;
        let layers = Layers::read(doc);
        let resources = Resources::read(doc, &layers, &page.resources);
        let (_, _, matrix) = page_space(page);
        let mut interpreter = Interpreter::new(doc, layers, matrix, max_parts);
        interpreter.reader = reader;
        interpreter.cache = std::mem::take(self);
        interpreter.run(&content, &resources);
        interpreter.close_clips(0);
        if interpreter.reader.is_none() {
            interpreter.draw_annotations(page, matrix);
        }
        *self = std::mem::take(&mut interpreter.cache);
        // They weigh more now, with the letters of this page.
        for (id, font) in interpreter.fonts.drain() {
            self.fonts.keep(id, font);
        }
        for (id, meanings) in interpreter.meanings.drain() {
            self.meanings.keep(id, meanings);
        }
        Ok(interpreter)
    }
}

/// The text of `page`, also what cannot be seen, such as that of scanned
/// pages.
pub fn page_text(doc: &Document, page: &Page) -> Result<PageText> {
    Cache::default().page_text(doc, page)
}

/// Where a box of `page` is once the page is shown.
pub fn shown_area(page: &Page, area: &Rect) -> Area {
    let (_, _, matrix) = page_space(page);
    let corner = |x, y| matrix.apply(Point::new(x, y));
    Area::new([
        corner(area.left(), area.bottom()),
        corner(area.right(), area.bottom()),
        corner(area.right(), area.top()),
        corner(area.left(), area.top()),
    ])
}

/// The box of `page` that is seen in `area`: what [`shown_area`] undoes.
pub fn area_in_page(page: &Page, area: &Area) -> Option<Rect> {
    let (_, _, matrix) = page_space(page);
    let matrix = matrix.inverse()?;
    let corner = |x: f32, y: f32| matrix.apply(Point::new(f64::from(x), f64::from(y)));
    let (from, to) = (corner(area.left, area.top), corner(area.right, area.bottom));
    Rect::from_corners(from.x, from.y, to.x, to.y)
}

/// The width and height of `page` as shown, in points.
pub fn page_size(page: &Page) -> (f64, f64) {
    let (width, height, _) = page_space(page);
    (width, height)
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

/// Undoes the rotation of a page around `corner`.
fn turn_back(rotation: Rotation, Point { x, y }: Point) -> Matrix {
    match rotation {
        Rotation::Deg0 => Matrix::IDENTITY,
        Rotation::Deg90 => Matrix([0.0, 1.0, -1.0, 0.0, x + y, y - x]),
        Rotation::Deg180 => Matrix([-1.0, 0.0, 0.0, -1.0, 2.0 * x, 2.0 * y]),
        Rotation::Deg270 => Matrix([0.0, -1.0, 1.0, 0.0, x - y, x + y]),
    }
}

pub(crate) struct Interpreter<'a> {
    pub(crate) doc: &'a Document,
    pub(crate) layers: Layers,
    /// The marked parts of the content that are open, and whether each is in
    /// a layer that is not drawn.
    marks: Vec<bool>,
    items: Vec<Item>,
    /// If there is one, the page is read and not drawn.
    pub(crate) reader: Option<TextReader>,
    pub(crate) meanings: HashMap<ObjectId, Rc<Meanings>>,
    pub(crate) skipped: BTreeSet<Skipped>,
    pub(crate) state: State,
    saved: Vec<State>,
    /// The saved states that belong to the content being run start here.
    first_saved: usize,
    path: Path,
    /// Set by `W`: the path also clips once it is painted.
    pending_clip: Option<FillRule>,
    pub(crate) text: TextObject,
    /// The content is a letter painted with the color of the text.
    pub(crate) keeps_color: bool,
    pub(crate) fonts: HashMap<ObjectId, Option<Rc<Font>>>,
    xobjects: HashMap<ObjectId, XObject>,
    /// Images read before they are drawn.
    images_ahead: HashMap<ObjectId, Image>,
    /// What this page may share with others.
    pub(crate) cache: Cache,
    /// The forms being drawn, each inside the one before.
    open_forms: Vec<ObjectId>,
    work_left: usize,
    parts_left: usize,
    /// How many items have been mixed with what is below.
    mixed: usize,
    /// Set when a limit is reached: nothing else is drawn.
    pub(crate) stopped: bool,
}

impl<'a> Interpreter<'a> {
    fn new(doc: &'a Document, layers: Layers, matrix: Matrix, max_parts: usize) -> Self {
        Self {
            doc,
            layers,
            marks: Vec::new(),
            items: Vec::new(),
            reader: None,
            meanings: HashMap::new(),
            skipped: BTreeSet::new(),
            state: State::new(matrix),
            saved: Vec::new(),
            first_saved: 0,
            path: Path::default(),
            pending_clip: None,
            text: TextObject::default(),
            keeps_color: false,
            fonts: HashMap::new(),
            xobjects: HashMap::new(),
            images_ahead: HashMap::new(),
            cache: Cache::default(),
            open_forms: Vec::new(),
            work_left: MAX_WORK,
            parts_left: max_parts,
            mixed: 0,
            stopped: false,
        }
    }

    /// Runs `content` and leaves the state as it was, except for what the
    /// content changed without `q`.
    pub(crate) fn run(&mut self, content: &[u8], resources: &Resources) {
        let outer = std::mem::replace(&mut self.first_saved, self.saved.len());
        let outer_marks = std::mem::take(&mut self.marks);
        let outer_text = std::mem::take(&mut self.text);
        let outer_keeps_color = std::mem::take(&mut self.keeps_color);
        self.spend(content.len(), 0);
        if self.reader.is_none() && !self.stopped {
            let keeps = !resources.color_spaces.change_devices();
            let known = |id: &ObjectId| {
                self.xobjects.contains_key(id) || (keeps && self.cache.images.contains(id))
            };
            let images = read_ahead(self.doc, content, resources, self.work_left, known);
            self.images_ahead.extend(images);
        }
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
        self.marks = outer_marks;
        self.text = outer_text;
        self.keeps_color = outer_keeps_color;
        self.path = Path::default();
        self.pending_clip = None;
    }

    fn operator(&mut self, operator: &[u8], operands: &[Object], resources: &Resources) {
        // The groups are disjoint; the first that knows the operator runs it.
        let _known = self.path_operator(operator, operands)
            || self.painting_operator(operator)
            || self.mark_operator(operator, operands, resources)
            || self.state_operator(operator, operands)
            || self.style_operator(operator, operands)
            || self.text_operator(operator, operands, resources)
            || self.any_color_operator(operator, operands, resources)
            || self.resource_operator(operator, operands, resources)
            || self.skipped_operator(operator);
    }

    // Limits.

    fn stop(&mut self) {
        self.stopped = true;
        self.skipped.insert(Skipped::Rest);
    }

    /// Counts `work` and `parts` against the limits of the page.
    pub(crate) fn spend(&mut self, work: usize, parts: usize) {
        let work_left = self.work_left.checked_sub(work);
        let parts_left = self.parts_left.checked_sub(parts);
        if let (Some(work_left), Some(parts_left)) = (work_left, parts_left) {
            self.work_left = work_left;
            self.parts_left = parts_left;
        } else {
            self.stop();
        }
    }

    pub(crate) fn push(&mut self, item: Item) {
        self.spend(0, 1);
        if self.reader.is_none() {
            self.items.push(item);
        }
    }

    /// Adds an item that leaves color on the page.
    pub(crate) fn push_paint(&mut self, item: Item) {
        let blend = self.state.blend;
        if blend == Blend::Normal {
            return self.push(item);
        }
        self.mixed += 1;
        self.push(Item::Group { alpha: 1.0, blend });
        self.push(item);
        self.push(Item::EndGroup);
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
        self.spend(0, self.path.segments().len() - before);
    }

    fn painting_operator(&mut self, operator: &[u8]) -> bool {
        let known = PAINTING.iter().find(|(name, ..)| *name == operator);
        let Some(&(_, close, fill, stroke)) = known else {
            return false;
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
        if !shape.path.is_empty() && !self.is_hidden() {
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
            self.push_paint(Item::Fill { shape, rule, color });
        }
    }

    pub(crate) fn stroke(&mut self, shape: Shape) {
        if let Some(color) = self.visible_color(Side::Stroke) {
            let style = self.state.style.clone();
            self.spend(0, style.dashes.len());
            self.push_paint(Item::Stroke {
                shape,
                style,
                color,
            });
        }
    }

    /// The color to paint with, noting down what is not exact.
    pub(crate) fn visible_color(&mut self, side: Side) -> Option<Color> {
        let ink = self.state.ink(side);
        let Some(color) = ink.color else {
            self.skipped.insert(Skipped::Patterns);
            return None;
        };
        let color = Color {
            alpha: ink.alpha,
            ..color
        };
        if ink.space.is_approximate() {
            self.skipped.insert(Skipped::Colors);
        }
        Some(color)
    }

    pub(crate) fn clip(&mut self, shape: Shape, rule: FillRule) {
        self.push(Item::Clip { shape, rule });
        self.state.clips += 1;
    }

    /// Closes the newest clips until `clips` are left.
    fn close_clips(&mut self, clips: usize) {
        for _ in clips..self.state.clips {
            self.push(Item::Unclip);
        }
    }

    // Layers.

    fn mark_operator(
        &mut self,
        operator: &[u8],
        operands: &[Object],
        resources: &Resources,
    ) -> bool {
        match operator {
            b"BMC" => self.marks.push(self.is_hidden()),
            b"BDC" => {
                let hides = match operands {
                    [.., Object::Name(kind), Object::Name(layer)] => {
                        kind.as_bytes() == b"OC" && resources.hidden_layers.contains(layer)
                    }
                    _ => false,
                };
                self.marks.push(hides || self.is_hidden());
            }
            b"EMC" => {
                self.marks.pop();
            }
            _ => return false,
        }
        true
    }

    pub(crate) fn is_hidden(&self) -> bool {
        self.marks.last() == Some(&true)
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

    pub(crate) fn save(&mut self) {
        self.saved.push(self.state.clone());
        if self.saved.len() > MAX_SAVED {
            self.stop();
        }
    }

    pub(crate) fn restore(&mut self) {
        if let Some(state) = self.saved.pop() {
            self.close_clips(state.clips);
            self.state = state;
        }
    }

    /// Applies `matrix` before the current one, unless numbers overflow.
    pub(crate) fn concatenate(&mut self, matrix: Matrix) {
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
            self.spend(0, dashes.len());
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
        if let Object::Array(font) = entry(doc, dict, "Font")
            && let [font, size] = &font[..]
        {
            let size = number(size).unwrap_or(0.0);
            self.set_font(Some(&FontEntry::new(font)), size);
        }
        self.state.set_blend(&entry(doc, dict, "BM"));
        if let Object::Dictionary(_) = entry(doc, dict, "SMask") {
            self.skipped.insert(Skipped::SoftMasks);
        }
    }

    // Colors.

    fn any_color_operator(
        &mut self,
        operator: &[u8],
        operands: &[Object],
        resources: &Resources,
    ) -> bool {
        (self.keeps_color && is_color_operator(operator))
            || self.device_color_operator(operator, operands)
            || self.color_operator(operator, operands, resources)
    }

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
            .set_components(&space, &numbers(operands));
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
            let space = resources.color_spaces.named(name);
            self.state.ink(side).set_space(space);
        }
    }

    fn set_color(&mut self, side: Side, operands: &[Object]) {
        let ink = self.state.ink(side);
        if let [.., Object::Name(_)] = operands {
            ink.set_space(ColorSpace::Pattern);
        } else {
            let space = ink.space.clone();
            ink.set_components(&space, &numbers(operands));
        }
    }

    // Resources and what they contain.

    fn resource_operator(
        &mut self,
        operator: &[u8],
        operands: &[Object],
        resources: &Resources,
    ) -> bool {
        if operator == b"BI" {
            if !self.is_hidden() && self.reader.is_none() {
                self.draw_inline_image(operands, resources);
            }
            return true;
        }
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
                if let Some(id) = resources.xobjects.get(name)
                    && !self.is_hidden()
                {
                    self.draw_xobject(*id, resources);
                }
            }

            _ => return false,
        }
        true
    }

    fn draw_xobject(&mut self, id: ObjectId, resources: &Resources) {
        match self.xobject(id, resources) {
            XObject::Form(form) => self.nest(id, |inner| inner.draw_form(&form, resources)),
            XObject::Image(image) => self.draw_image(image),
            XObject::BrokenImage => {
                self.skipped.insert(Skipped::Images);
            }
            XObject::Nothing => {}
        }
    }

    /// The object `id`, read only the first time.
    fn xobject(&mut self, id: ObjectId, resources: &Resources) -> XObject {
        if let Some(known) = self.xobjects.get(&id) {
            return known.clone();
        }
        if self.reader.is_some() && self.is_image(id) {
            return XObject::Nothing;
        }
        let xobject = self.read_xobject(id, resources);
        let work = match &xobject {
            XObject::Form(form) => form.resources.as_ref().map_or(0, Resources::len) * FORM_WORK,
            XObject::Image(image) => image.len(),
            XObject::BrokenImage | XObject::Nothing => 0,
        };
        self.spend(work, 0);
        self.xobjects.insert(id, xobject.clone());
        xobject
    }

    /// Reads the object `id`, unless it is an image that another page had.
    fn read_xobject(&mut self, id: ObjectId, resources: &Resources) -> XObject {
        let keeps = !resources.color_spaces.change_devices();
        if keeps
            && let Some(image) = self.cache.images.get(id)
            && image.len() <= self.work_left
        {
            return XObject::Image(image);
        }
        let ahead = self.images_ahead.remove(&id).map(XObject::Image);
        let xobject = ahead.unwrap_or_else(|| {
            XObject::read(self.doc, &self.layers, id, resources, self.work_left)
        });
        if let XObject::Image(image) = &xobject
            && keeps
            && image.is_same_everywhere()
        {
            self.cache.images.keep(id, image.clone());
        }
        xobject
    }

    fn is_image(&self, id: ObjectId) -> bool {
        let stream = self.doc.stream(&Object::Reference(id));
        let Ok(Some(stream)) = stream else {
            return false;
        };
        matches!(entry(self.doc, &stream.dict, "Subtype"), Object::Name(kind) if kind.as_bytes() == b"Image")
    }

    /// The operator `BI`: an image written in the content.
    fn draw_inline_image(&mut self, operands: &[Object], resources: &Resources) {
        let [Object::Dictionary(dict), Object::String(data)] = operands else {
            return;
        };
        let stream = Stream {
            dict: dict.clone(),
            data: data.as_bytes().to_vec(),
        };
        match Image::read(self.doc, &stream, &resources.color_spaces, self.work_left) {
            Some(image) => {
                self.spend(image.len(), 0);
                self.draw_image(image);
            }
            None => {
                self.skipped.insert(Skipped::Images);
            }
        }
    }

    fn draw_image(&mut self, image: Image) {
        // Images have their top at 1, and the page grows downwards.
        let transform = Matrix([1.0, 0.0, 0.0, -1.0, 0.0, 1.0]).then(&self.state.matrix);
        if !transform.is_finite() {
            return;
        }
        match image {
            Image::Stencil(stencil) => {
                if let Some(color) = self.visible_color(Side::Fill) {
                    self.push_paint(Item::Stencil {
                        stencil,
                        transform,
                        color,
                    });
                }
            }
            Image::Picture {
                picture,
                is_approximate,
                ..
            } => {
                if is_approximate {
                    self.skipped.insert(Skipped::Colors);
                }
                self.push_paint(Item::Picture {
                    picture,
                    transform,
                    alpha: self.state.fill.alpha,
                });
            }
        }
    }

    /// Lets `draw` run the content `id`, inside of what is being drawn.
    pub(crate) fn nest(&mut self, id: ObjectId, draw: impl FnOnce(&mut Self)) {
        // Content that draws itself would never end.
        if self.open_forms.contains(&id) {
            return;
        }
        if self.open_forms.len() == MAX_FORM_DEPTH {
            self.skipped.insert(Skipped::Rest);
            return;
        }
        self.open_forms.push(id);
        self.spend(FORM_WORK, 0);
        draw(self);
        self.open_forms.pop();
    }

    /// Draws what is over `page`, whose content has ended.
    fn draw_annotations(&mut self, page: &Page, matrix: Matrix) {
        let resources = Resources::read(self.doc, &self.layers, &Dictionary::new());
        for annotation in appearances(self.doc, page) {
            let layer = annotation.layer.as_ref();
            if layer.is_some_and(|layer| !self.layers.shows(self.doc, layer)) {
                continue;
            }
            let XObject::Form(form) = self.xobject(annotation.form, &resources) else {
                continue;
            };
            let Some(place) = form.fit(&annotation.area) else {
                continue;
            };
            // The content may have left it in any way.
            self.state = State::new(matrix);
            if annotation.is_upright {
                let corner = Point::new(annotation.area.left(), annotation.area.top());
                self.concatenate(turn_back(page.rotation, corner));
            }
            self.concatenate(place);
            if annotation.is_highlight {
                self.push(Item::Group {
                    alpha: 1.0,
                    blend: Blend::Multiply,
                });
            }
            self.nest(annotation.form, |inner| inner.draw_form(&form, &resources));
            if annotation.is_highlight {
                self.push(Item::EndGroup);
            }
        }
    }

    fn draw_form(&mut self, form: &Form, outer: &Resources) {
        let (alpha, blend) = (self.state.fill.alpha, self.state.blend);
        let is_plain = alpha == 1.0 && blend == Blend::Normal;
        let (start, mixed) = (self.items.len(), self.mixed);
        if form.group.is_some() && !is_plain {
            self.push(Item::Group { alpha, blend });
        }
        self.save();
        if form.group.is_some() {
            self.state.fill.alpha = 1.0;
            self.state.stroke.alpha = 1.0;
            self.state.blend = Blend::Normal;
        }
        self.concatenate(form.matrix);
        self.clip_to_box(form);
        self.run(&form.content, form.resources.as_ref().unwrap_or(outer));
        self.restore();
        match form.group {
            Some(_) if !is_plain => self.push(Item::EndGroup),
            // Drawing it apart costs, and only shows if something is mixed.
            Some(Group { is_isolated: true }) if self.mixed > mixed && self.reader.is_none() => {
                self.items.insert(start, Item::Group { alpha, blend });
                self.push(Item::EndGroup);
            }
            _ => {}
        }
    }

    fn clip_to_box(&mut self, form: &Form) {
        let Some(bbox) = form.bbox else {
            return;
        };
        let mut path = Path::default();
        let corner = Point::new(bbox.left(), bbox.bottom());
        path.rectangle(corner, bbox.width(), bbox.height());
        self.spend(0, path.segments().len());
        let shape = Shape {
            path: Arc::new(path),
            transform: self.state.matrix,
        };
        self.clip(shape, FillRule::NonZero);
    }

    fn skipped_operator(&mut self, operator: &[u8]) -> bool {
        if operator != b"sh" {
            return false;
        }
        if !self.is_hidden() {
            self.skipped.insert(Skipped::Shadings);
        }
        true
    }
}

fn is_color_operator(operator: &[u8]) -> bool {
    let operator = operator.to_ascii_lowercase();
    [&b"g"[..], b"rg", b"k", b"cs", b"sc", b"scn"].contains(&&operator[..])
}

fn numbers(operands: &[Object]) -> Vec<f64> {
    operands.iter().filter_map(number).collect()
}

/// The last `N` operands, if all are numbers.
pub(crate) fn last_numbers<const N: usize>(operands: &[Object]) -> Option<[f64; N]> {
    let first = operands.len().checked_sub(N)?;
    let mut values = [0.0; N];
    for (value, operand) in values.iter_mut().zip(&operands[first..]) {
        *value = number(operand)?;
    }
    Some(values)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::display_list::{
        Blend, Color, FillRule, Item, LineCap, LineJoin, Shape, Skipped, StrokeStyle,
    };
    use crate::geometry::Segment;
    use crate::picture::Picture;
    use readit_core::test_pdf::pdf;

    /// The drawing of a 100 × 200 page. `others` are objects 5, 6...
    pub(crate) fn draw_page(page: &str, content: &str, others: &[&str]) -> DisplayList {
        draw_file("<< /Type /Catalog /Pages 2 0 R >>", page, content, others)
    }

    fn draw_file(catalog: &str, page: &str, content: &str, others: &[&str]) -> DisplayList {
        draw_within(MAX_PARTS, catalog, page, content, others)
    }

    pub(crate) fn page_document(page: &str, content: &str, others: &[&str]) -> Document {
        document("<< /Type /Catalog /Pages 2 0 R >>", page, content, others)
    }

    fn document(catalog: &str, page: &str, content: &str, others: &[&str]) -> Document {
        let page = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] /Contents 4 0 R {page} >>"
        );
        let content = stream("", content);
        let mut objects = vec![
            catalog,
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            &page,
            &content,
        ];
        objects.extend(others);
        Document::from_bytes(pdf(&objects)).expect("should open")
    }

    fn draw_within(
        max_parts: usize,
        catalog: &str,
        page: &str,
        content: &str,
        others: &[&str],
    ) -> DisplayList {
        let doc = document(catalog, page, content, others);
        let pages = doc.pages().expect("should have a page");
        let list = Cache::default().display_list_within(&doc, &pages[0], max_parts);
        list.expect("should be drawn")
    }

    pub(crate) fn stream(entries: &str, data: &str) -> String {
        let length = data.len();
        format!("<< {entries} /Length {length} >>\nstream\n{data}\nendstream")
    }

    pub(crate) fn draw(content: &str) -> DisplayList {
        draw_page("", content, &[])
    }

    /// The items, with their points on the page, as short texts.
    pub(crate) fn sketch(list: &DisplayList) -> Vec<String> {
        list.items.iter().map(sketch_item).collect()
    }

    fn sketch_item(item: &Item) -> String {
        match item {
            Item::Fill { shape, rule, color } => {
                format!("fill{} {} {}", mark(*rule), paint(color), points(shape))
            }
            Item::Stroke { shape, color, .. } => {
                format!("stroke {} {}", paint(color), points(shape))
            }
            Item::Glyph { shape, color } => format!("glyph {} {}", paint(color), points(shape)),
            Item::Clip { shape, rule } => format!("clip{} {}", mark(*rule), points(shape)),
            Item::Picture {
                picture,
                transform,
                alpha,
            } => {
                let (width, height) = picture.size();
                format!(
                    "picture {width}x{height} {alpha} {}",
                    unit_square(transform)
                )
            }
            Item::Stencil {
                stencil,
                transform,
                color,
            } => {
                let bytes = stencil.bytes();
                format!(
                    "stencil {bytes:?} {} {}",
                    paint(color),
                    unit_square(transform)
                )
            }
            Item::Unclip => "unclip".into(),
            Item::Group { alpha, blend } => match blend {
                Blend::Normal => format!("group {alpha}"),
                blend => format!("group {alpha} {blend:?}").to_lowercase(),
            },
            Item::EndGroup => "end".into(),
        }
    }

    /// Where the top left and the bottom right corners of an image go.
    fn unit_square(transform: &Matrix) -> String {
        let [from, to] = [0.0, 1.0].map(|side| transform.apply(Point::new(side, side)));
        format!("{},{} {},{}", from.x, from.y, to.x, to.y)
    }

    fn mark(rule: FillRule) -> &'static str {
        match rule {
            FillRule::NonZero => "",
            FillRule::EvenOdd => "*",
        }
    }

    fn paint(color: &Color) -> String {
        let Color {
            red,
            green,
            blue,
            alpha,
        } = color;
        format!("{red},{green},{blue},{alpha}")
    }

    fn points(shape: &Shape) -> String {
        let at = |point| {
            let point = shape.transform.apply(point);
            format!("{},{}", point.x, point.y)
        };
        let segments = shape.path.segments().iter().map(|segment| match segment {
            Segment::Move(p) => format!("M{}", at(*p)),
            Segment::Line(p) => format!("L{}", at(*p)),
            Segment::Curve(a, b, c) => format!("C{} {} {}", at(*a), at(*b), at(*c)),
            Segment::Close => "Z".into(),
        });
        segments.collect::<Vec<_>>().join(" ")
    }

    const BLACK: &str = "0,0,0,1";
    const BLACK_INK: &str = "0.13725491,0.12156863,0.1254902,1";
    const MAGENTA_INK: &str = "0.92941177,0.007843138,0.54901963,1";

    #[test]
    fn paths_are_placed_from_the_top_left_corner() {
        let list = draw("10 20 m 30 20 l 1 2 3 4 5 6 c 7 8 9 10 v 11 12 13 14 y h f");
        assert_eq!((list.width, list.height), (100.0, 200.0));
        assert_eq!(
            sketch(&list),
            [format!(
                "fill {BLACK} M10,180 L30,180 C1,198 3,196 5,194 C5,194 7,192 9,190 \
             C11,188 13,186 13,186 Z"
            )]
        );
        assert!(list.skipped.is_empty());
    }

    #[test]
    fn the_page_is_cropped_and_turned() {
        let corner = |rotate: i32| {
            let page = format!("/CropBox [10 20 90 180] /Rotate {rotate}");
            let list = draw_page(&page, "10 20 m 11 22 l S", &[]);
            ((list.width, list.height), sketch(&list)[0].clone())
        };
        let line = |points: &str| format!("stroke {BLACK} {points}");
        let doc = Document::from_bytes(pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /MediaBox [0 0 100 200] /Rotate 90 >>",
        ]))
        .expect("should open");
        assert_eq!(
            page_size(&doc.pages().expect("one page")[0]),
            (200.0, 100.0)
        );
        assert_eq!(corner(0), ((80.0, 160.0), line("M0,160 L1,158")));
        assert_eq!(corner(90), ((160.0, 80.0), line("M0,0 L2,1")));
        assert_eq!(corner(180), ((80.0, 160.0), line("M80,0 L79,2")));
        assert_eq!(corner(270), ((160.0, 80.0), line("M160,80 L158,79")));
    }

    #[test]
    fn each_painting_operator_fills_strokes_and_closes_as_it_should() {
        let open = "M1,199 L2,198";
        let closed = "M1,199 L2,198 Z";
        let cases = [
            ("f", vec![format!("fill {BLACK} {open}")]),
            ("F", vec![format!("fill {BLACK} {open}")]),
            ("f*", vec![format!("fill* {BLACK} {open}")]),
            ("S", vec![format!("stroke {BLACK} {open}")]),
            ("s", vec![format!("stroke {BLACK} {closed}")]),
            (
                "B",
                vec![
                    format!("fill {BLACK} {open}"),
                    format!("stroke {BLACK} {open}"),
                ],
            ),
            (
                "B*",
                vec![
                    format!("fill* {BLACK} {open}"),
                    format!("stroke {BLACK} {open}"),
                ],
            ),
            (
                "b",
                vec![
                    format!("fill {BLACK} {closed}"),
                    format!("stroke {BLACK} {closed}"),
                ],
            ),
            (
                "b*",
                vec![
                    format!("fill* {BLACK} {closed}"),
                    format!("stroke {BLACK} {closed}"),
                ],
            ),
            ("n", vec![]),
        ];
        for (operator, expected) in cases {
            // The second operator has no path left to paint.
            let list = draw(&format!("1 1 m 2 2 l {operator} {operator}"));
            assert_eq!(sketch(&list), expected, "{operator}");
        }
    }

    #[test]
    fn matrices_add_up_and_come_back_with_the_state() {
        let list = draw("q 2 0 0 2 10 10 cm 1 0 0 1 5 0 cm 0 0 m 1 1 l S Q Q 0 0 m 1 1 l S");
        assert_eq!(
            sketch(&list),
            [
                format!("stroke {BLACK} M20,190 L22,188"),
                format!("stroke {BLACK} M0,200 L1,199"),
            ]
        );
    }

    #[test]
    fn a_clip_works_after_its_path_is_painted_and_until_its_state_ends() {
        let list = draw("q 0 0 1 1 re W f q 0 0 2 1 re W* n Q 5 5 m S Q 0 0 m W");
        let rect = |right| format!("M0,200 L{right},200 L{right},199 L0,199 Z");
        assert_eq!(
            sketch(&list),
            [
                format!("fill {BLACK} {}", rect(1)),
                format!("clip {}", rect(1)),
                format!("clip* {}", rect(2)),
                "unclip".into(),
                format!("stroke {BLACK} M5,195"),
                "unclip".into(),
            ]
        );
    }

    #[test]
    fn clips_left_open_are_closed_at_the_end() {
        let list = draw("0 0 1 1 re W n q 0 0 1 1 re W n W n");
        let [first, second, third, rest @ ..] = &sketch(&list)[..] else {
            panic!("three clips");
        };
        assert!(first.starts_with("clip M") && second.starts_with("clip M"));
        assert_eq!(third, "clip ", "a clip without a path hides everything");
        assert_eq!(rest, ["unclip", "unclip", "unclip"]);
    }

    fn colors(resources: &str, content: &str, others: &[&str]) -> (Vec<String>, Vec<Skipped>) {
        let page = format!("/Resources << {resources} >>");
        let list = draw_page(&page, &format!("{content} 0 0 m 1 1 l B"), others);
        let color = |item: &Item| match item {
            Item::Fill { color, .. } | Item::Stroke { color, .. } => paint(color),
            other => panic!("not painted: {other:?}"),
        };
        (
            list.items.iter().map(color).collect(),
            list.skipped.into_iter().collect(),
        )
    }

    #[test]
    fn fill_and_stroke_have_their_own_color() {
        let cases = [
            ("0.5 g", ["0.5,0.5,0.5,1", BLACK]),
            ("0.5 G", [BLACK, "0.5,0.5,0.5,1"]),
            ("1 0 0.5 rg", ["1,0,0.5,1", BLACK]),
            ("1 0 0.5 RG", [BLACK, "1,0,0.5,1"]),
            ("0 1 0 0 k", [MAGENTA_INK, BLACK]),
            ("0 1 0 0 K", [BLACK, MAGENTA_INK]),
            ("/DeviceRGB cs 1 0 1 sc", ["1,0,1,1", BLACK]),
            ("/DeviceRGB CS 1 0 1 SC", [BLACK, "1,0,1,1"]),
            ("/Named cs 0 1 1 scn", ["0,1,1,1", BLACK]),
            ("/Named CS 0 1 1 SCN", [BLACK, "0,1,1,1"]),
            ("1 g /DeviceCMYK cs", [BLACK_INK, BLACK]),
            ("q 1 g Q", [BLACK, BLACK]),
            ("1 0 rg /Text g", [BLACK, BLACK]),
            ("1 g cs", ["1,1,1,1", BLACK]),
        ];
        for (content, expected) in cases {
            let resources = "/ColorSpace << /Named [/CalRGB << >>] >>";
            let (colors, skipped) = colors(resources, content, &[]);
            assert_eq!(colors, expected, "{content}");
            assert_eq!(skipped, [], "{content}");
        }
    }

    #[test]
    fn colors_that_are_not_exact_are_reported() {
        let resources = "/ColorSpace << /Gold [/Separation /Gold /DeviceCMYK 9 0 R] >>";
        let (colors_drawn, skipped) = colors(resources, "/Gold cs 0.25 scn", &[]);
        assert_eq!(colors_drawn, ["0.75,0.75,0.75,1", BLACK]);
        assert_eq!(skipped, [Skipped::Colors]);
        let (colors_drawn, _) = colors(resources, "1 g /Gold cs", &[]);
        assert_eq!(colors_drawn, [BLACK, BLACK], "full ink at first");
    }

    #[test]
    fn patterns_are_not_painted_but_reported() {
        for content in [
            "/Pattern cs /P1 scn",
            "/Pattern cs",
            "/DeviceRGB cs /P1 scn",
        ] {
            let (colors, skipped) = colors("", content, &[]);
            assert_eq!(colors, [BLACK], "only the stroke: {content}");
            assert_eq!(skipped, [Skipped::Patterns]);
        }
    }

    fn stroke_style(resources: &str, content: &str) -> StrokeStyle {
        let page = format!("/Resources << {resources} >>");
        let list = draw_page(&page, &format!("{content} 0 0 m 1 1 l S"), &["[3 4]"]);
        let [Item::Stroke { style, .. }] = &list.items[..] else {
            panic!("one stroke");
        };
        StrokeStyle::clone(style)
    }

    #[test]
    fn line_styles_are_read_from_operators() {
        let default = StrokeStyle::default();
        assert_eq!(stroke_style("", ""), default);
        let style = stroke_style("", "3 w 1 J 2 j 4 M [2 1] 5 d");
        let expected = StrokeStyle {
            width: 3.0,
            cap: LineCap::Round,
            join: LineJoin::Bevel,
            miter_limit: 4.0,
            dashes: vec![2.0, 1.0],
            dash_phase: 5.0,
        };
        assert_eq!(style, expected);
        let style = stroke_style("", "-3 w 2 J 1 j [2 1] 5 d [] 0 d");
        let expected = StrokeStyle {
            width: 3.0,
            cap: LineCap::Square,
            join: LineJoin::Round,
            ..default.clone()
        };
        assert_eq!(style, expected);
        assert_eq!(stroke_style("", "1 J 0 J 1 j 0 j 9 J 9 j q 7 w Q"), default);
        for bad_dash in ["[0 0]", "[-1 2]", "[/A]", "7"] {
            let style = stroke_style("", &format!("{bad_dash} 5 d"));
            assert_eq!(style, default, "{bad_dash}");
        }
        assert_eq!(stroke_style("", "[0 2] 0 d").dashes, [0.0, 2.0]);
    }

    #[test]
    fn line_styles_are_read_from_a_state_dictionary() {
        let state = "/ExtGState << /S << /LW 3 /LC 1 /LJ 2 /ML 4 /D [5 0 R 7] >> >>";
        let expected = StrokeStyle {
            width: 3.0,
            cap: LineCap::Round,
            join: LineJoin::Bevel,
            miter_limit: 4.0,
            dashes: vec![3.0, 4.0],
            dash_phase: 7.0,
        };
        assert_eq!(stroke_style(state, "/S gs"), expected);
        assert_eq!(stroke_style(state, "/Other gs gs"), StrokeStyle::default());
    }

    #[test]
    fn a_state_dictionary_sets_the_opacity() {
        let states = "/ExtGState << /S << /ca 0.5 /CA 7 /BM /Normal /SMask /None >> \
                  /T << /CA 0.25 /BM [/Compatible] >> >>";
        let (colors, skipped) = colors(states, "/S gs /T gs 1 g", &[]);
        assert_eq!(colors, ["1,1,1,0.5", "0,0,0,0.25"]);
        assert_eq!(skipped, []);
    }

    #[test]
    fn what_cannot_be_drawn_yet_is_reported() {
        let resources = "/ExtGState << /M << /SMask << >> >> >> \
                     /XObject << /I 5 0 R >>";
        let image = stream("/Subtype /Image", "");
        let page = format!("/Resources << {resources} >>");
        let cases = [
            ("(a) Tj", Skipped::Text),
            ("[(a)] TJ", Skipped::Text),
            ("(a) '", Skipped::Text),
            ("1 1 (a) \"", Skipped::Text),
            ("BI /W 1 ID a EI", Skipped::Images),
            ("/Sh sh", Skipped::Shadings),
            ("/M gs", Skipped::SoftMasks),
        ];
        for (content, expected) in cases {
            let list = draw_page(&page, content, &[&image]);
            assert_eq!(list.items, [], "{content}");
            assert_eq!(list.skipped.into_iter().collect::<Vec<_>>(), [expected]);
        }
        let list = draw_page(&page, "/Missing Do Do BT ET 5 Tr", &[&image]);
        assert!(list.skipped.is_empty());
    }

    #[test]
    fn a_form_draws_with_its_matrix_box_and_resources() {
        let form = stream(
            "/Subtype /Form /Matrix [2 0 0 2 0 0] /BBox [0 0 9 9] \
         /Resources << /ColorSpace << /C /DeviceRGB >> >>",
            "/C cs 1 0 0 sc 1 1 m 2 2 l f q q Q Q Q Q 0 0 m",
        );
        let page = "/Resources << /XObject << /F 5 0 R >> >>";
        let list = draw_page(page, "1 0 0 1 10 0 cm /F Do 0 0 m 1 1 l S", &[&form]);
        assert_eq!(
            sketch(&list),
            [
                "clip M10,200 L28,200 L28,182 L10,182 Z".to_string(),
                "fill 1,0,0,1 M12,198 L14,196".into(),
                "unclip".into(),
                format!("stroke {BLACK} M10,200 L11,199"),
            ]
        );
    }

    #[test]
    fn a_form_that_leaves_states_open_does_not_change_the_page() {
        let form = stream("/Subtype /Form", "2 0 0 2 0 0 cm q 3 0 0 3 0 0 cm q");
        let page = "/Resources << /XObject << /F 5 0 R >> >>";
        let list = draw_page(page, "/F Do 1 1 m f Q Q 1 1 m f", &[&form]);
        let point = format!("fill {BLACK} M1,199");
        assert_eq!(sketch(&list), [point.clone(), point]);
    }

    #[test]
    fn objects_of_other_kinds_draw_nothing() {
        let page = "/Resources << /XObject << /P 5 0 R /N 6 0 R >> >>";
        let others = [stream("/Subtype /PS", "1 1 m f"), stream("", "1 1 m f")];
        let list = draw_page(page, "/P Do /N Do", &[&others[0], &others[1]]);
        assert!(list.items.is_empty());
    }

    #[test]
    fn a_form_without_resources_uses_those_of_the_page() {
        let form = stream("/Subtype /Form", "/C cs 1 0 0 sc 1 1 m 2 2 l f");
        let page = "/Resources << /XObject << /F 5 0 R >> /ColorSpace << /C /DeviceRGB >> >>";
        let list = draw_page(page, "/F Do", &[&form]);
        assert_eq!(sketch(&list), ["fill 1,0,0,1 M1,199 L2,198"]);
    }

    #[test]
    fn what_is_painted_mixes_with_what_is_below() {
        let page = "/Resources << /ExtGState << /M << /BM /Multiply >> /A << /BM [/New /Screen] >> \
                    /W << /LW 2 >> /N << /BM /Normal >> /U << /BM /New >> >> >>";
        let line = "stroke 0,0,0,1 M0,200 L1,199";
        let cases = [
            ("/M gs", Some("group 1 multiply")),
            ("/M gs /W gs", Some("group 1 multiply")),
            ("/A gs", Some("group 1 screen")),
            ("/M gs /N gs", None),
            ("/M gs /U gs", None),
            ("q /M gs Q", None),
        ];
        for (content, group) in cases {
            let list = draw_page(page, &format!("{content} 0 0 m 1 1 l S"), &[]);
            let expected = match group {
                Some(group) => vec![group, line, "end"],
                None => vec![line],
            };
            assert_eq!(sketch(&list), expected, "{content}");
            assert!(list.skipped.is_empty());
        }
    }

    #[test]
    fn a_transparency_group_mixes_as_a_whole() {
        let page = "/Resources << /ExtGState << /M << /BM /Multiply >> >> \
                    /XObject << /F 5 0 R >> >>";
        let kinds = [
            "",
            "/Group << /S /Transparency >>",
            "/Group << /S /Transparency /I true >>",
        ];
        let draw = |kind: &str, content: &str, inner: &str| {
            let form = stream(&format!("/Subtype /Form {kind}"), inner);
            sketch(&draw_page(page, content, &[&form]))
        };
        let line = "stroke 0,0,0,1 M0,200 L1,199";
        let mixed = ["group 1 multiply", line, "end"];
        for kind in kinds {
            assert_eq!(draw(kind, "/M gs /F Do", "0 0 m 1 1 l S"), mixed, "{kind}");
            assert_eq!(draw(kind, "/F Do", "0 0 m 1 1 l S"), [line], "{kind}");
            // What an isolated group has below is nothing.
            let apart = draw(kind, "/F Do", "/M gs 0 0 m 1 1 l S");
            if kind.contains("/I") {
                assert_eq!(apart, [&["group 1"], &mixed[..], &["end"]].concat());
            } else {
                assert_eq!(apart, mixed, "{kind}");
            }
        }
    }

    #[test]
    fn a_transparency_group_gets_its_opacity_as_a_whole() {
        let group = stream("/Subtype /Form /Group << /S /Transparency >>", "1 1 m f");
        let plain = stream("/Subtype /Form", "1 1 m f");
        let page = "/Resources << /XObject << /G 5 0 R /F 6 0 R >> \
                /ExtGState << /Half << /ca 0.5 >> >> >>";
        let list = draw_page(page, "/G Do /Half gs /G Do /F Do", &[&group, &plain]);
        assert_eq!(
            sketch(&list),
            [
                "fill 0,0,0,1 M1,199",
                "group 0.5",
                "fill 0,0,0,1 M1,199",
                "end",
                "fill 0,0,0,0.5 M1,199",
            ]
        );
    }

    #[test]
    fn annotations_are_drawn_over_the_page_in_their_place() {
        // Turned to the left, its box goes from (-4, 0) to (0, 2).
        let form = "/Subtype /Form /BBox [0 0 2 4] /Matrix [0 1 -1 0 0 0]";
        let form = stream(form, "0 0 m 2 4 l S");
        let page = "/Annots [<< /Subtype /Stamp /Rect [10 100 50 120] /AP << /N 5 0 R >> >> \
            << /Subtype /Highlight /Rect [10 100 50 120] /AP << /N 5 0 R >> /OC 6 0 R >>]";
        // What the content leaves does not matter.
        let content = "1 1 m f 5 0 0 5 9 9 cm 1 0 0 RG";
        let layer = "<< /Type /OCG >>";
        let list = draw_page(page, content, &[&form, layer]);
        let drawing = [
            "clip M50,100 L50,80 L10,80 L10,100 Z",
            "stroke 0,0,0,1 M50,100 L10,80",
            "unclip",
        ];
        let mut expected = vec!["fill 0,0,0,1 M1,199"];
        expected.extend(drawing);
        expected.push("group 1 multiply");
        expected.extend(drawing);
        expected.push("end");
        assert_eq!(sketch(&list), expected);
        let hidden = "<< /Type /Catalog /Pages 2 0 R /OCProperties << /D << /OFF [6 0 R] >> >> >>";
        let list = draw_file(hidden, page, content, &[&form, layer]);
        assert_eq!(sketch(&list), expected[..4]);
        // They are not part of the text.
        let doc = page_document(page, content, &[&form, layer]);
        let pages = doc.pages().expect("pages");
        assert!(page_text(&doc, &pages[0]).is_ok());
    }

    #[test]
    fn an_annotation_may_stay_upright_in_a_turned_page() {
        let form = stream("/Subtype /Form /BBox [0 0 20 10]", "0 0 m 20 10 l S");
        for (degrees, corner) in [
            (0, "50,90"),
            (90, "110,50"),
            (180, "50,110"),
            (270, "90,50"),
        ] {
            let page = format!(
                "/Rotate {degrees} /Annots [<< /Subtype /Text /F 16 /Rect [50 100 70 110] \
                 /AP << /N 5 0 R >> >>]"
            );
            let list = draw_page(&page, "", &[&form]);
            let (x, y) = corner.split_once(',').expect("two numbers");
            let (x, y): (f64, f64) = (x.parse().expect("x"), y.parse().expect("y"));
            // From its bottom left corner to its top right one.
            let line = format!("stroke 0,0,0,1 M{x},{} L{},{y}", y + 10.0, x + 20.0);
            assert_eq!(sketch(&list)[1], line, "{degrees}");
        }
    }

    #[test]
    fn places_come_back_from_the_window_to_the_page() {
        for degrees in [0, 90, 180, 270] {
            let page = format!("/CropBox [10 20 90 180] /Rotate {degrees}");
            let doc = page_document(&page, "", &[]);
            let pages = doc.pages().expect("pages");
            let area = Rect::from_corners(20.0, 30.0, 50.0, 40.0).expect("finite");
            let shown = shown_area(&pages[0], &area);
            assert!(shown.left >= 0.0 && shown.top >= 0.0, "{degrees}");
            assert_eq!(area_in_page(&pages[0], &shown), Some(area), "{degrees}");
        }
    }

    #[test]
    fn forms_that_draw_themselves_end() {
        let form = stream(
            "/Subtype /Form /Resources << /XObject << /F 5 0 R >> >>",
            "/F Do /F Do 1 1 m f",
        );
        let list = draw_page(
            "/Resources << /XObject << /F 5 0 R >> >>",
            "/F Do",
            &[&form],
        );
        assert_eq!(sketch(&list), [format!("fill {BLACK} M1,199")]);
    }

    #[test]
    fn a_page_that_draws_too_much_is_cut_and_says_so() {
        // Each level draws the next one ten times: 10^9 lines in all.
        let forms: Vec<String> = (5..14)
            .map(|n| {
                let next = format!(
                    "/Subtype /Form /Resources << /XObject << /F {} 0 R >> >>",
                    n + 1
                );
                stream(&next, &"/F Do ".repeat(10))
            })
            .chain([stream("/Subtype /Form", "0 0 1 1 re W n 1 1 m 2 2 l S")])
            .collect();
        let forms: Vec<&str> = forms.iter().map(String::as_str).collect();
        let list = draw_within(
            10_000,
            "<< /Type /Catalog /Pages 2 0 R >>",
            "/Resources << /XObject << /F 5 0 R >> >>",
            "/F Do",
            &forms,
        );
        assert_eq!(list.skipped.iter().collect::<Vec<_>>(), [&Skipped::Rest]);
        let count =
            |wanted: fn(&Item) -> bool| list.items.iter().filter(|item| wanted(item)).count();
        assert!(count(|item| matches!(item, Item::Stroke { .. })) > 900);
        let clips = count(|item| matches!(item, Item::Clip { .. }));
        assert_eq!(clips, count(|item| matches!(item, Item::Unclip)));
    }

    #[test]
    fn numbers_that_are_missing_or_too_large_are_ignored() {
        let huge = "9".repeat(400);
        let list = draw(&format!(
            "1 m {huge}.0 1 m 1 1 m {huge}.0 0 l 2 l 2 2 l \
         1e300 cm 9 0 0 9 0 cm S"
        ));
        assert_eq!(sketch(&list), [format!("stroke {BLACK} M1,199 L2,198")]);
    }

    #[test]
    fn forms_inside_forms_have_a_limit() {
        let chain = |forms: usize| {
            let mut objects: Vec<String> = (6..5 + forms)
                .map(|next| {
                    let resources = format!("/Resources << /XObject << /F {next} 0 R >> >>");
                    stream(&format!("/Subtype /Form {resources}"), "/F Do")
                })
                .collect();
            objects.push(stream("/Subtype /Form", "1 1 m f"));
            let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
            let list = draw_page(
                "/Resources << /XObject << /F 5 0 R >> >>",
                "/F Do",
                &objects,
            );
            (list.items.len(), list.skipped.contains(&Skipped::Rest))
        };
        assert_eq!(chain(MAX_FORM_DEPTH), (1, false));
        assert_eq!(chain(MAX_FORM_DEPTH + 1), (0, true));
    }

    #[test]
    fn saved_states_have_a_limit() {
        let nested = |states: usize| {
            let list = draw(&("q ".repeat(states) + "1 1 m f"));
            (list.items.len(), list.skipped.contains(&Skipped::Rest))
        };
        assert_eq!(nested(MAX_SAVED), (1, false));
        assert_eq!(nested(MAX_SAVED + 1), (0, true));
    }

    /// Whether a line inside the layer `properties` is drawn, in a file where
    /// object 5 is a layer that is on and object 6 one that is off.
    fn layer_is_drawn(config: &str, properties: &str) -> bool {
        let layer = "<< /Type /OCG /Name (Layer) >>";
        let catalog = format!(
            "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] /D {config} >> >>"
        );
        let page = format!("/Resources << /Properties << /P {properties} >> >>");
        let list = draw_file(&catalog, &page, "/OC /P BDC 1 1 m f EMC", &[layer, layer]);
        !list.items.is_empty()
    }

    #[test]
    fn layers_are_drawn_when_they_are_on() {
        let off = "<< /OFF [6 0 R] >>";
        assert!(layer_is_drawn(off, "5 0 R"));
        assert!(!layer_is_drawn(off, "6 0 R"));
        assert!(layer_is_drawn("<< >>", "6 0 R"));
        let base_off = "<< /BaseState /OFF /ON [5 0 R] >>";
        assert!(layer_is_drawn(base_off, "5 0 R"));
        assert!(!layer_is_drawn(base_off, "6 0 R"));
        assert!(layer_is_drawn(off, "<< /Type /Other >>"));
        assert!(layer_is_drawn(off, "7 0 R"));
    }

    #[test]
    fn a_group_of_layers_has_a_rule() {
        let drawn = |membership: &str| {
            let properties = format!("<< /Type /OCMD {membership} >>");
            layer_is_drawn("<< /OFF [6 0 R] >>", &properties)
        };
        assert!(drawn("/OCGs 5 0 R"));
        assert!(!drawn("/OCGs 6 0 R"));
        assert!(drawn("/OCGs []"));
        assert!(drawn(""));
        for (policy, [on, off, both]) in [
            ("", [true, false, true]),
            ("/P /AnyOn", [true, false, true]),
            ("/P /AllOn", [true, false, false]),
            ("/P /AnyOff", [false, true, true]),
            ("/P /AllOff", [false, true, false]),
        ] {
            assert_eq!(drawn(&format!("{policy} /OCGs [5 0 R]")), on, "{policy}");
            assert_eq!(drawn(&format!("{policy} /OCGs [6 0 R]")), off, "{policy}");
            let mixed = drawn(&format!("{policy} /OCGs [5 0 R null 6 0 R]"));
            assert_eq!(mixed, both, "{policy}");
        }
    }

    #[test]
    fn what_is_in_a_hidden_layer_changes_the_state_but_draws_nothing() {
        let catalog = "<< /Type /Catalog /Pages 2 0 R /OCProperties << /D << /OFF [5 0 R] >> >> >>";
        let page = "/Resources << /Properties << /Off 5 0 R >> \
                /XObject << /Hidden 6 0 R /Image 7 0 R /Form 8 0 R /Open 9 0 R >> >>";
        let hidden = stream("/Subtype /Form /OC 5 0 R", "9 9 m f");
        let image = stream("/Subtype /Image", "");
        let form = stream("/Subtype /Form", "8 8 m f EMC EMC");
        let open = stream(
            "/Subtype /Form /Resources << /Properties << /Off 5 0 R >> >>",
            "/OC /Off BDC",
        );
        let draw = |content: &str| {
            let others = ["<< /Type /OCG >>", &hidden, &image, &form, &open];
            draw_file(catalog, page, content, &others)
        };
        let list = draw(
            "/OC /Off BDC 1 0 0 rg /Span BMC 1 1 m B EMC (a) Tj /Image Do BI ID EI /Sh sh /Form Do \
         0 0 1 1 re W f EMC 2 2 m f EMC 3 3 m f /Hidden Do",
        );
        assert_eq!(
            sketch(&list),
            [
                "clip M0,200 L1,200 L1,199 L0,199 Z",
                "fill 1,0,0,1 M2,198",
                "fill 1,0,0,1 M3,197",
                "unclip",
            ]
        );
        assert!(list.skipped.is_empty(), "{:?}", list.skipped);
        // Layers begin and end inside their own content.
        assert_eq!(draw("/Open Do 1 1 m f").items.len(), 1);
        let kept = draw("/OC /Off BDC /Form Do 1 1 m f EMC /Off /Off BDC 1 1 m f");
        assert_eq!(kept.items.len(), 1);
    }

    const GRAYS: &str = "/Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace /G";

    fn draw_image(entries: &str, content: &str) -> DisplayList {
        let resources = "/Resources << /XObject << /I 5 0 R >> >>";
        draw_page(resources, content, &[&stream(entries, "ab")])
    }

    #[test]
    fn images_fill_the_unit_square() {
        let list = draw_image(GRAYS, "20 0 0 10 30 50 cm /I Do");
        // The first row is the top one.
        assert_eq!(sketch(&list), ["picture 2x1 1 30,140 50,150"]);
        assert!(list.skipped.is_empty());
    }

    #[test]
    fn images_take_the_opacity_of_fills() {
        let resources =
            "/Resources << /XObject << /I 5 0 R >> /ExtGState << /H << /ca 0.5 >> >> >>";
        let list = draw_page(resources, "/H gs /I Do /I Do", &[&stream(GRAYS, "ab")]);
        assert_eq!(sketch(&list), ["picture 2x1 0.5 0,199 1,200"; 2]);
        // It is read only once.
        let [
            Item::Picture { picture: a, .. },
            Item::Picture { picture: b, .. },
        ] = &list.items[..]
        else {
            panic!("should be two pictures");
        };
        assert!(Arc::ptr_eq(a, b));
    }

    #[test]
    fn stencils_take_the_color_of_fills() {
        let entries = "/Subtype /Image /ImageMask true /Width 1 /Height 1";
        let list = draw_image(entries, "1 0 0 rg /I Do");
        assert_eq!(sketch(&list), ["stencil [255] 1,0,0,1 0,199 1,200"]);
        // A pattern cannot be painted yet.
        let list = draw_image(entries, "/P scn /I Do");
        assert_eq!(sketch(&list), Vec::<String>::new());
        assert!(list.skipped.contains(&Skipped::Patterns));
    }

    #[test]
    fn images_may_be_written_in_the_content() {
        let resources = "/Resources << /ColorSpace << /Two [/Indexed /RGB 1 <000000FF0000>] >> >>";
        let content = "BI /W 1 /H 1 /BPC 8 /CS /Two ID \x01 EI 1 0 0 1 5 0 cm \
            BI /W 1 /H 1 /IM true /D [1 0] ID \x7F EI";
        let list = draw_page(resources, content, &[]);
        assert_eq!(
            sketch(&list),
            [
                "picture 1x1 1 0,199 1,200",
                "stencil [0] 0,0,0,1 5,199 6,200"
            ]
        );
        let Item::Picture { picture, .. } = &list.items[0] else {
            panic!("should be a picture");
        };
        let red = crate::picture::Raster::new(1, 1, vec![255, 0, 0]).expect("one pixel");
        assert_eq!(picture.colors, crate::picture::Colors::Rgb(red));
    }

    #[test]
    fn what_images_lack_is_noted_down() {
        let list = draw_image("/Subtype /Image", "/I Do");
        assert_eq!(list.items, []);
        assert_eq!(list.skipped, BTreeSet::from([Skipped::Images]));
        let spot = GRAYS.replace("/G", "[/Separation /Gold /DeviceCMYK 9 0 R]");
        let list = draw_image(&spot, "/I Do");
        assert_eq!(list.items.len(), 1);
        assert_eq!(list.skipped, BTreeSet::from([Skipped::Colors]));
    }

    #[test]
    fn images_that_do_not_fit_in_the_limit_are_left_out() {
        let huge = "/Subtype /Image /Width 20000 /Height 20000 /BitsPerComponent 1 /ColorSpace /G";
        let list = draw_image(huge, "/I Do 0 0 1 1 re f");
        assert_eq!(list.items.len(), 1);
        assert_eq!(list.skipped, BTreeSet::from([Skipped::Images]));
    }
    /// The pictures of two pages with these resources, that draw the image 7.
    fn pictures_of_two_pages(resources: [&str; 2], image: &str) -> [Arc<Picture>; 2] {
        let page = |resources| {
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] /Contents 5 0 R \
                 /Resources << /XObject << /I 7 0 R >> {resources} >> >>"
            )
        };
        let image =
            format!("/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /Filter /AHx {image}");
        let doc = Document::from_bytes(pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
            &page(resources[0]),
            &page(resources[1]),
            &stream("", "/I Do"),
            &stream(
                "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /Own",
                "A",
            ),
            &stream(&image, "10"),
        ]))
        .expect("should open");
        let pages = doc.pages().expect("should have pages");
        let mut cache = Cache::default();
        [0, 1].map(|page| {
            let list = cache.display_list(&doc, &pages[page]).expect("a page");
            let alone = display_list(&doc, &pages[page]).expect("a page");
            assert_eq!(list.items, alone.items);
            match &list.items[..] {
                [Item::Picture { picture, .. }] => picture.clone(),
                items => panic!("should be a picture: {items:?}"),
            }
        })
    }

    #[test]
    fn an_image_of_two_pages_is_read_once() {
        let [first, second] = pictures_of_two_pages(["", ""], "/ColorSpace /DeviceGray");
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn an_image_is_read_again_if_its_colors_depend_on_the_page() {
        let inverted = "[/Indexed /DeviceGray 16 <FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF77>]";
        let spaces = |name| {
            ["/DeviceGray", inverted].map(|space| format!("/ColorSpace << /{name} {space} >>"))
        };
        for (name, image) in [
            ("Own", "/ColorSpace /Own"),
            ("DeviceGray", "/ColorSpace /DeviceGray"),
        ] {
            let [plain, other] = spaces(name);
            let [first, second] = pictures_of_two_pages([&other, &plain], image);
            assert_ne!(first, second, "{name}");
            let [first, second] = pictures_of_two_pages([&plain, &other], image);
            assert_ne!(first, second, "{name}");
        }
        // Its mask counts too.
        let image = "/ColorSpace /DeviceGray /SMask 6 0 R";
        let [plain, other] = spaces("Own");
        let [first, second] = pictures_of_two_pages([&plain, &other], image);
        assert!(!Arc::ptr_eq(&first, &second));
    }
    #[test]
    fn pages_that_share_fonts_and_images_read_them_once() {
        let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] /Contents 5 0 R \
             /Resources << /Font << /F 6 0 R /T 7 0 R >> /XObject << /I 9 0 R >> >> >>";
        let image =
            "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray";
        let doc = Document::from_bytes(pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
            page,
            page,
            &stream("", "BT /F 9 Tf (A) Tj /T 9 Tf (A) Tj ET /I Do"),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
            "<< /Type /Font /Subtype /Type3 /FontMatrix [1 0 0 1 0 0] /FirstChar 65 \
             /Widths [1] /Encoding << /Differences [65 /A] >> /CharProcs << /A 8 0 R >> >>",
            &stream("", "1 0 d0 0 0 1 1 re f"),
            &stream(image, "A"),
        ]))
        .expect("should open");
        let pages = doc.pages().expect("should have pages");
        let mut cache = Cache::default();
        for is_text in [false, true] {
            let reader = || is_text.then(TextReader::default);
            let run = |cache: &mut Cache, page: usize| {
                let result = cache.run_page(&doc, &pages[page], MAX_PARTS, reader());
                result.expect("a good page")
            };
            let first = run(&mut cache, 0);
            let second = run(&mut cache, 1);
            let alone = run(&mut Cache::default(), 1);
            assert_eq!(second.items, alone.items);
            // The limits of a page do not depend on those seen before.
            assert_eq!(second.work_left, alone.work_left);
            assert_eq!(second.parts_left, alone.parts_left);
            let letter = |page: &Interpreter| match page.items.first() {
                Some(Item::Glyph { shape, .. }) => shape.path.clone(),
                other => panic!("should be a letter: {other:?}"),
            };
            if !is_text {
                assert!(Arc::ptr_eq(&letter(&first), &letter(&second)));
                assert!(!Arc::ptr_eq(&letter(&first), &letter(&alone)));
            }
        }
        for id in [6, 7].map(|number| ObjectId::new(number, 0)) {
            assert!(cache.fonts.contains(&id));
            assert!(cache.meanings.contains(&id));
        }
    }
}
