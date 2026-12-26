//! Text: the operators that place and show it (ISO 32000-2 §9).

use std::rc::Rc;
use std::sync::Arc;

use readit_core::object::{Object, ObjectId};

use crate::dict::number;
use crate::display_list::{FillRule, Item, Shape, Skipped};
use crate::font::{DrawnFont, Font, Letter, Meanings, OutlinedFont};
use crate::geometry::{Matrix, Path};
use crate::interpreter::{Interpreter, last_numbers};
use crate::resources::{FontEntry, Resources};
use crate::state::Side;

/// What reading a font costs apart from its file.
const FONT_WORK: usize = 64 << 10;

/// The part of the graphics state about text (ISO 32000-2 §9.3).
#[derive(Clone)]
pub(crate) struct TextStyle {
    font: Option<Rc<Font>>,
    /// Only to read text.
    meanings: Option<Rc<Meanings>>,
    size: f64,
    letter_space: f64,
    word_space: f64,
    /// How much wider to show the text.
    stretch: f64,
    leading: f64,
    rise: f64,
    mode: Mode,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            font: None,
            meanings: None,
            size: 0.0,
            letter_space: 0.0,
            word_space: 0.0,
            stretch: 1.0,
            leading: 0.0,
            rise: 0.0,
            mode: Mode::MODES[0],
        }
    }
}

/// How letters are painted.
#[derive(Clone, Copy)]
struct Mode {
    fill: bool,
    stroke: bool,
    clip: bool,
}

impl Mode {
    /// By their number in a file.
    const MODES: [Mode; 8] = [
        Mode::new(true, false, false),
        Mode::new(false, true, false),
        Mode::new(true, true, false),
        Mode::new(false, false, false),
        Mode::new(true, false, true),
        Mode::new(false, true, true),
        Mode::new(true, true, true),
        Mode::new(false, false, true),
    ];

    const fn new(fill: bool, stroke: bool, clip: bool) -> Self {
        Self { fill, stroke, clip }
    }
}

/// What lasts from `BT` to `ET`.
pub(crate) struct TextObject {
    /// Where the next letter goes.
    matrix: Matrix,
    /// Where the line starts.
    line: Matrix,
    /// The letters to clip with, on the page.
    clip: Option<Path>,
}

impl Default for TextObject {
    fn default() -> Self {
        Self {
            matrix: Matrix::IDENTITY,
            line: Matrix::IDENTITY,
            clip: None,
        }
    }
}

impl TextObject {
    fn start_line(&mut self, matrix: Matrix) {
        if matrix.is_finite() {
            self.line = matrix;
            self.matrix = matrix;
        }
    }

    fn next_line(&mut self, x: f64, y: f64) {
        self.start_line(translation(x, y).then(&self.line));
    }

    fn advance(&mut self, x: f64, y: f64) {
        let matrix = translation(x, y).then(&self.matrix);
        if matrix.is_finite() {
            self.matrix = matrix;
        }
    }
}

fn translation(x: f64, y: f64) -> Matrix {
    Matrix([1.0, 0.0, 0.0, 1.0, x, y])
}

impl Interpreter<'_> {
    pub(crate) fn text_operator(
        &mut self,
        operator: &[u8],
        operands: &[Object],
        resources: &Resources,
    ) -> bool {
        self.text_style_operator(operator, operands)
            || self.font_operator(operator, operands, resources)
            || self.text_object_operator(operator)
            || self.text_place_operator(operator, operands)
            || self.text_showing_operator(operator, operands, resources)
    }

    fn text_style_operator(&mut self, operator: &[u8], operands: &[Object]) -> bool {
        let style = &mut self.state.text;
        let value = match operator {
            b"Tc" => &mut style.letter_space,
            b"Tw" => &mut style.word_space,
            b"TL" => &mut style.leading,
            b"Ts" => &mut style.rise,
            b"Tz" => &mut style.stretch,
            _ => return false,
        };
        if let Some(new) = operands.last().and_then(number) {
            // The only one in hundredths.
            *value = if operator == b"Tz" { new / 100.0 } else { new };
        }
        true
    }

    fn font_operator(
        &mut self,
        operator: &[u8],
        operands: &[Object],
        resources: &Resources,
    ) -> bool {
        match (operator, operands) {
            (b"Tf", [.., Object::Name(name), size]) => {
                let size = number(size).unwrap_or(0.0);
                self.set_font(resources.fonts.get(name), size);
            }
            (b"Tr", [.., mode]) => {
                let mode = number(mode).and_then(|mode| Mode::MODES.get(mode as usize));
                self.state.text.mode = mode.copied().unwrap_or(self.state.text.mode);
            }
            _ => return false,
        }
        true
    }

    fn text_object_operator(&mut self, operator: &[u8]) -> bool {
        match operator {
            b"BT" => self.text = TextObject::default(),
            b"ET" => self.end_text(),
            // At the start of a letter that is only a shape.
            b"d1" => self.keeps_color = true,
            _ => return false,
        }
        true
    }

    fn text_place_operator(&mut self, operator: &[u8], operands: &[Object]) -> bool {
        match operator {
            b"Td" | b"TD" => {
                if let Some([x, y]) = last_numbers(operands) {
                    if operator == b"TD" {
                        self.state.text.leading = -y;
                    }
                    self.text.next_line(x, y);
                }
            }
            b"Tm" => {
                if let Some(matrix) = last_numbers(operands) {
                    self.text.start_line(Matrix(matrix));
                }
            }
            b"T*" => self.next_line(),
            _ => return false,
        }
        true
    }

    fn next_line(&mut self) {
        self.text.next_line(0.0, -self.state.text.leading);
    }

    fn end_text(&mut self) {
        if let Some(path) = self.text.clip.take() {
            let shape = Shape {
                path: Arc::new(path),
                transform: Matrix::IDENTITY,
            };
            self.clip(shape, FillRule::NonZero);
        }
    }

    fn text_showing_operator(
        &mut self,
        operator: &[u8],
        operands: &[Object],
        resources: &Resources,
    ) -> bool {
        match operator {
            b"Tj" | b"TJ" => {}
            b"'" => self.next_line(),
            b"\"" => {
                self.set_spaces(operands);
                self.next_line();
            }
            _ => return false,
        }
        match operands.last() {
            Some(Object::Array(parts)) => {
                for part in parts {
                    self.show_part(part, resources);
                }
            }
            Some(part) => self.show_part(part, resources),
            None => {}
        }
        true
    }

    /// `word letter text`, as in the operator `"`.
    fn set_spaces(&mut self, operands: &[Object]) {
        if let [.., word, letter, _] = operands {
            let style = &mut self.state.text;
            style.word_space = number(word).unwrap_or(style.word_space);
            style.letter_space = number(letter).unwrap_or(style.letter_space);
        }
    }

    /// Shows a string, or moves back by a number.
    fn show_part(&mut self, part: &Object, resources: &Resources) {
        if let Object::String(text) = part {
            self.show(text.as_bytes(), resources);
        } else if let Some(back) = number(part) {
            let distance = -back / 1000.0 * self.state.text.size;
            self.move_pen(distance);
        }
    }

    /// Moves along the text, in the direction it is written.
    fn move_pen(&mut self, distance: f64) {
        let style = &self.state.text;
        let is_vertical = match style.font.as_deref() {
            Some(Font::Outlined(font)) => font.is_vertical(),
            _ => false,
        };
        if is_vertical {
            self.text.advance(0.0, distance);
        } else {
            self.text.advance(distance * style.stretch, 0.0);
        }
    }

    fn show(&mut self, text: &[u8], resources: &Resources) {
        let Some(font) = self.state.text.font.clone() else {
            if !self.is_hidden() {
                self.skipped.insert(Skipped::Text);
            }
            return;
        };
        self.spend(text.len(), 0);
        if self.state.text.mode.clip && !text.is_empty() && !self.is_hidden() {
            // Even if no letter can be drawn: then everything is clipped.
            self.text.clip.get_or_insert_default();
        }
        match &*font {
            Font::Outlined(font) => self.show_outlined(font, text),
            Font::Drawn(font) => self.show_drawn(font, text, resources),
        }
    }

    fn show_outlined(&mut self, font: &OutlinedFont, mut text: &[u8]) {
        while !self.stopped
            && let Some((letter, length)) = font.letter(text)
        {
            let (code, rest) = text.split_at(length);
            text = rest;
            if self.reader.is_some() {
                self.read_letter(code, letter.advance, font.is_vertical());
            } else if !self.is_hidden() {
                self.draw_letter(font, &letter);
            }
            self.finish_letter(letter.advance, letter.is_space);
        }
    }

    fn read_letter(&mut self, code: &[u8], advance: f64, is_vertical: bool) {
        let meanings = self.state.text.meanings.as_ref();
        let Some(text) = meanings.and_then(|meanings| meanings.text(code)) else {
            return;
        };
        if self.is_hidden() {
            return;
        }
        self.spend(0, 1);
        let matrix = self.letter_matrix().then(&self.state.matrix);
        if let Some(reader) = &mut self.reader {
            reader.add(&text, &matrix, advance, is_vertical);
        }
    }

    fn finish_letter(&mut self, advance: f64, is_space: bool) {
        let style = &self.state.text;
        let word_space = if is_space { style.word_space } else { 0.0 };
        self.move_pen(advance * style.size + style.letter_space + word_space);
    }

    /// From text of size 1 to the coordinates in use.
    fn letter_matrix(&self) -> Matrix {
        let style = &self.state.text;
        let size = Matrix([
            style.size * style.stretch,
            0.0,
            0.0,
            style.size,
            0.0,
            style.rise,
        ]);
        size.then(&self.text.matrix)
    }

    fn draw_letter(&mut self, font: &OutlinedFont, letter: &Letter) {
        let Some(glyph) = letter.glyph else {
            // Every font has the letters that its own file is meant to show.
            if !font.is_exact && !letter.is_space {
                self.skipped.insert(Skipped::Text);
            }
            return;
        };
        let path = font.outline(glyph);
        if path.is_empty() {
            return;
        }
        let stretch = letter.stretch;
        let place = Matrix([stretch, 0.0, 0.0, 1.0, -letter.origin.x, -letter.origin.y]);
        let place = place.then(&self.letter_matrix());
        let transform = place.then(&self.state.matrix);
        if !transform.is_finite() {
            return;
        }
        if !font.is_exact {
            self.skipped.insert(Skipped::Fonts);
        }
        self.spend(path.segments().len(), 0);
        self.paint_letter(path, place, transform);
    }

    /// `place` takes the letter to the coordinates in use, and `transform`
    /// to the page.
    fn paint_letter(&mut self, path: Arc<Path>, place: Matrix, transform: Matrix) {
        let mode = self.state.text.mode;
        if mode.fill
            && let Some(color) = self.visible_color(Side::Fill)
        {
            let path = path.clone();
            self.push_paint(Item::Glyph {
                shape: Shape { path, transform },
                color,
            });
        }
        if mode.stroke {
            self.spend(0, path.segments().len());
            // The line has its width in the coordinates in use.
            let mut placed = Path::default();
            placed.append(&path, &place);
            self.stroke(Shape {
                path: Arc::new(placed),
                transform: self.state.matrix,
            });
        }
        if mode.clip {
            self.spend(0, path.segments().len());
            let clip = self.text.clip.get_or_insert_default();
            clip.append(&path, &transform);
        }
    }

    fn show_drawn(&mut self, font: &DrawnFont, text: &[u8], outer: &Resources) {
        let resources = font.resources.as_ref().unwrap_or(outer);
        let mode = self.state.text.mode;
        for code in text {
            if self.stopped {
                return;
            }
            if self.reader.is_some() {
                self.read_letter(&[*code], font.advance(*code), false);
                self.finish_letter(font.advance(*code), *code == b' ');
                continue;
            }
            let is_visible = (mode.fill || mode.stroke) && !self.is_hidden();
            if is_visible && let Some((id, content)) = font.content(self.doc, *code) {
                self.nest(id, |inner| inner.draw_content(font, &content, resources));
            }
            self.finish_letter(font.advance(*code), *code == b' ');
        }
    }

    fn draw_content(&mut self, font: &DrawnFont, content: &[u8], resources: &Resources) {
        self.save();
        self.concatenate(font.matrix.then(&self.letter_matrix()));
        self.run(content, resources);
        self.restore();
    }

    /// The operator `Tf`; without `entry`, the font does not exist.
    pub(crate) fn set_font(&mut self, entry: Option<&FontEntry>, size: f64) {
        // No file has an object 0.
        let missing = FontEntry::Shared(ObjectId::new(0, 0));
        let entry = entry.unwrap_or(&missing);
        self.state.text.size = size;
        self.state.text.font = self.font(entry);
        if self.reader.is_some() {
            self.state.text.meanings = Some(self.meanings(entry));
        }
    }

    /// What the codes of a font mean, read only the first time.
    fn meanings(&mut self, entry: &FontEntry) -> Rc<Meanings> {
        let (id, object) = match entry {
            FontEntry::Shared(id) => (Some(*id), Object::Reference(*id)),
            FontEntry::Own(object, _) => (None, object.clone()),
        };
        if let Some(known) = id.and_then(|id| self.meanings.get(&id)) {
            return known.clone();
        }
        self.spend(FONT_WORK, 0);
        let kept = id.and_then(|id| self.cache.meanings.get(id));
        let meanings = kept.unwrap_or_else(|| Rc::new(Meanings::read(self.doc, &object)));
        if let Some(id) = id {
            self.meanings.insert(id, meanings.clone());
        }
        meanings
    }

    /// The font of `entry`, read only the first time.
    fn font(&mut self, entry: &FontEntry) -> Option<Rc<Font>> {
        match entry {
            FontEntry::Shared(id) => {
                if let Some(known) = self.fonts.get(id) {
                    return known.clone();
                }
                let kept = self.cache.fonts.get(*id);
                let font = kept.unwrap_or_else(|| self.read_font(&Object::Reference(*id)));
                self.spend_font(font.as_deref());
                self.fonts.insert(*id, font.clone());
                font
            }
            FontEntry::Own(object, own) => {
                if let Some(known) = own.get() {
                    return known.clone();
                }
                let font = own.get_or_init(|| self.read_font(object)).clone();
                self.spend_font(font.as_deref());
                font
            }
        }
    }

    fn read_font(&self, object: &Object) -> Option<Rc<Font>> {
        Font::read(self.doc, &self.layers, object).map(Rc::new)
    }

    /// Counts what reading a font costs, also if another page did it: a page
    /// must not look different because of those seen before.
    fn spend_font(&mut self, font: Option<&Font>) {
        let file_size = match font {
            Some(Font::Outlined(font)) => font.file_size,
            _ => 0,
        };
        self.spend(FONT_WORK + file_size, 0);
    }
}

#[cfg(test)]
mod tests {
    use crate::display_list::{DisplayList, Item, Shape, Skipped};
    use crate::geometry::{Matrix, Point};
    use crate::interpreter::Cache;
    use crate::interpreter::tests::{draw_page, page_document, sketch, stream};
    use crate::kept::Weigh;
    use readit_core::object::ObjectId;

    // In these fonts, made by scripts/make_test_fonts.py, A is a square half
    // as wide as the size and advances 0.6; B is a triangle and advances 0.7.
    const UNICODE: &[u8] = include_bytes!("../assets/test/unicode.ttf");
    const SYMBOL: &[u8] = include_bytes!("../assets/test/symbol.ttf");
    const OWN_CODES: &[u8] = include_bytes!("../assets/test/own_codes.ttf");
    const BARE: &[u8] = include_bytes!("../assets/test/bare.ttf");
    const NAMES: &[u8] = include_bytes!("../assets/test/names.cff");
    const CID: &[u8] = include_bytes!("../assets/test/cid.cff");

    fn file(entries: &str, bytes: &[u8]) -> String {
        let digits: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        stream(&format!("/Filter /ASCIIHexDecode {entries}"), &digits)
    }

    /// Draws `content` with `font` as `/F`. Objects 6, 7... are `others`.
    fn show(font: &str, others: &[&str], content: &str) -> DisplayList {
        let mut objects = vec![font];
        objects.extend(others);
        let resources = "/Resources << /Font << /F 5 0 R >> >>";
        draw_page(resources, content, &objects)
    }

    /// The same with a TrueType font that has the letters A and B.
    fn show_letters(content: &str) -> DisplayList {
        show(
            "<< /Type /Font /Subtype /TrueType /Encoding /WinAnsiEncoding \
             /FontDescriptor << /Flags 32 /FontFile2 6 0 R >> >>",
            &[&file("", UNICODE)],
            content,
        )
    }

    fn round(value: f64) -> f64 {
        (value * 1000.0).round() / 1000.0 + 0.0
    }

    /// Which letter a shape is, where, and how large in each direction.
    fn letter(shape: &Shape) -> String {
        let name = match shape.path.segments().len() {
            4 => "B",
            5 => "A",
            _ => "?",
        };
        let Matrix([a, b, c, d, ..]) = shape.transform;
        let at = shape.transform.apply(Point::new(0.0, 0.0));
        let [x, y, a, b, c, d] = [at.x, at.y, a, b, c, d].map(round);
        format!("{name} {x},{y} [{a} {b} {c} {d}]")
    }

    fn letters(list: &DisplayList) -> Vec<String> {
        let glyphs = list.items.iter().filter_map(|item| match item {
            Item::Glyph { shape, .. } => Some(letter(shape)),
            _ => None,
        });
        glyphs.collect()
    }

    /// The letters with where they are, without their size.
    fn places(list: &DisplayList) -> Vec<String> {
        let place = |letter: String| letter.split(" [").next().unwrap_or_default().to_string();
        letters(list).into_iter().map(place).collect()
    }

    #[test]
    fn letters_are_drawn_one_after_the_other() {
        let list = show_letters("1 0 0 rg BT /F 10 Tf 10 20 Td (AB) Tj (A) Tj ET");
        assert_eq!(
            letters(&list),
            [
                "A 10,180 [10 0 0 -10]",
                "B 16,180 [10 0 0 -10]",
                "A 23,180 [10 0 0 -10]"
            ]
        );
        assert_eq!(
            sketch(&list)[0],
            "glyph 1,0,0,1 M10,180 L10,175 L15,175 L15,180 Z"
        );
        assert!(list.skipped.is_empty());
    }

    #[test]
    fn spacing_scaling_and_rise_move_the_letters() {
        let cases = [
            ("2 Tc (AAA) Tj", ["A 0,200", "A 8,200", "A 16,200"]),
            // Only the space is a word; the font has none, so it draws nothing.
            ("3 Tw (A A) Tj (A) Tj", ["A 0,200", "A 10,200", "A 16,200"]),
            ("50 Tz 2 Tc (AAA) Tj", ["A 0,200", "A 4,200", "A 8,200"]),
            (
                "4 Ts (A) Tj 0 Ts (AA) Tj",
                ["A 0,196", "A 6,200", "A 12,200"],
            ),
            (
                "[(A) -100 (A) 200 (A)] TJ",
                ["A 0,200", "A 7,200", "A 11,200"],
            ),
        ];
        for (content, expected) in cases {
            let list = show_letters(&format!("BT /F 10 Tf {content} ET"));
            assert_eq!(places(&list), expected, "{content}");
        }
        let list = show_letters("BT /F 10 Tf 50 Tz (A) Tj ET");
        assert_eq!(letters(&list), ["A 0,200 [5 0 0 -10]"]);
    }

    #[test]
    fn lines_start_where_the_operators_say() {
        let cases = [
            ("10 20 Td (A) Tj 5 -6 Td (A) Tj", ["A 10,180", "A 15,186"]),
            ("10 20 TD (A) Tj 0 -6 TD (A) Tj", ["A 10,180", "A 10,186"]),
            ("0 50 Td 0 -6 TD (A) Tj T* (A) Tj", ["A 0,156", "A 0,162"]),
            ("7 TL 0 50 Td (A) Tj T* (A) Tj", ["A 0,150", "A 0,157"]),
            ("7 TL 0 50 Td (A) Tj (A) '", ["A 0,150", "A 0,157"]),
            ("7 TL (B) Tj 1 0 0 1 3 4 Tm (A) Tj", ["B 0,200", "A 3,196"]),
        ];
        for (content, expected) in cases {
            let list = show_letters(&format!("BT /F 10 Tf {content} ET"));
            assert_eq!(places(&list), expected, "{content}");
        }
        // The two numbers are the spaces between words and between letters.
        let list = show_letters("BT /F 10 Tf 7 TL 3 1 (A AA) \" (A) Tj ET");
        assert_eq!(
            places(&list),
            ["A 0,207", "A 12,207", "A 19,207", "A 26,207"]
        );
    }

    #[test]
    fn each_text_object_starts_at_the_origin() {
        let list = show_letters("2 0 0 2 0 0 cm BT /F 10 Tf 5 5 Td (A) Tj ET BT (A) Tj ET");
        assert_eq!(
            letters(&list),
            ["A 10,190 [20 0 0 -20]", "A 0,200 [20 0 0 -20]"]
        );
    }

    #[test]
    fn the_font_is_part_of_the_state() {
        let list = show_letters("/F 10 Tf q /F 20 Tf BT (A) Tj ET Q BT (A) Tj ET");
        assert_eq!(
            letters(&list),
            ["A 0,200 [20 0 0 -20]", "A 0,200 [10 0 0 -10]"]
        );
    }

    #[test]
    fn a_state_dictionary_can_set_the_font() {
        let font = "<< /Subtype /TrueType /FontDescriptor << /FontFile2 6 0 R >> >>";
        let resources = "/Resources << /ExtGState << /G << /Font [5 0 R 10] >> >> >>";
        let list = draw_page(resources, "/G gs BT (A) Tj ET", &[font, &file("", UNICODE)]);
        assert_eq!(letters(&list), ["A 0,200 [10 0 0 -10]"]);
    }

    #[test]
    fn the_mode_says_how_letters_are_painted() {
        let kinds = |mode: u8| {
            let list = show_letters(&format!("BT /F 10 Tf {mode} Tr (A) Tj ET 0 0 1 1 re f"));
            let kind = |line: String| line.split(' ').next().unwrap_or_default().to_string();
            let kinds: Vec<String> = sketch(&list).into_iter().map(kind).collect();
            kinds.join(" ")
        };
        assert_eq!(kinds(0), "glyph fill");
        assert_eq!(kinds(1), "stroke fill");
        assert_eq!(kinds(2), "glyph stroke fill");
        assert_eq!(kinds(3), "fill");
        assert_eq!(kinds(4), "glyph clip fill unclip");
        assert_eq!(kinds(5), "stroke clip fill unclip");
        assert_eq!(kinds(6), "glyph stroke clip fill unclip");
        assert_eq!(kinds(7), "clip fill unclip");
    }

    #[test]
    fn stroked_and_clipping_letters_are_where_they_should() {
        let list = show_letters("BT /F 10 Tf 5 Tr 10 20 Td (AA) Tj ET");
        let square = "M10,180 L10,175 L15,175 L15,180 Z";
        let next = "M16,180 L16,175 L21,175 L21,180 Z";
        assert_eq!(
            sketch(&list),
            [
                format!("stroke 0,0,0,1 {square}"),
                format!("stroke 0,0,0,1 {next}"),
                format!("clip {square} {next}"),
                "unclip".into()
            ]
        );
        // Without letters to clip with, nothing else is seen.
        let list = show_letters("BT /F 10 Tf 7 Tr (zz) Tj ET");
        assert_eq!(sketch(&list), ["clip ", "unclip"]);
        let list = show_letters("BT /F 10 Tf 7 Tr () Tj ET");
        assert_eq!(list.items, []);
    }

    #[test]
    fn the_line_of_a_letter_does_not_grow_with_its_size() {
        let list = show_letters("BT /F 10 Tf 1 Tr (A) Tj ET");
        let Item::Stroke { shape, .. } = &list.items[0] else {
            panic!("should be a stroke");
        };
        assert_eq!(shape.transform.scale(), 1.0);
    }

    #[test]
    fn invisible_text_moves_the_pen_without_drawing() {
        let list = show_letters("BT /F 10 Tf 3 Tr (A) Tj 0 Tr (A) Tj ET");
        assert_eq!(places(&list), ["A 6,200"]);
    }

    #[test]
    fn widths_of_the_file_win_over_those_of_the_font() {
        let font = "<< /Subtype /TrueType /FirstChar 65 /Widths [900 8 0 R] \
            /FontDescriptor << /MissingWidth 300 /FontFile2 6 0 R >> >>";
        let others = [&file("", UNICODE), "null", "400"];
        let list = show(font, &others, "BT /F 10 Tf (ABA A) Tj ET");
        assert_eq!(
            places(&list),
            ["A 0,200", "B 9,200", "A 13,200", "A 25,200"]
        );
        // Without /MissingWidth, the codes out of the list have no width.
        let font = "<< /Subtype /TrueType /FirstChar 66 /Widths [400] \
            /FontDescriptor << /FontFile2 6 0 R >> >>";
        let list = show(font, &others[..1], "BT /F 10 Tf (AB) Tj ET");
        assert_eq!(places(&list), ["A 0,200", "B 0,200"]);
    }

    #[test]
    fn a_symbolic_font_is_read_by_code() {
        let font = "<< /Subtype /TrueType /FontDescriptor << /Flags 4 /FontFile2 6 0 R >> >>";
        let list = show(font, &[&file("", SYMBOL)], "BT /F 10 Tf (AB) Tj ET");
        assert_eq!(places(&list), ["B 0,200", "A 7,200"]);
    }

    #[test]
    fn names_do_not_change_the_codes_of_a_symbolic_font() {
        let shown = |encoding: &str| {
            let font = format!(
                "<< /Subtype /TrueType {encoding} \
                 /FontDescriptor << /Flags 4 /FontFile2 6 0 R >> >>"
            );
            let list = show(&font, &[&file("", OWN_CODES)], "BT /F 10 Tf (AB) Tj ET");
            places(&list)
        };
        // The code 65 is the letter B, whatever its number in other fonts.
        let expected = ["B 0,200", "A 7,200"];
        assert_eq!(shown(""), expected);
        assert_eq!(
            shown("/Encoding << /BaseEncoding /WinAnsiEncoding /Differences [65 /B /A] >>"),
            expected
        );
        assert_eq!(
            shown("/Encoding << /BaseEncoding /MacRomanEncoding /Differences [65 /B /space] >>"),
            expected
        );
    }

    #[test]
    fn a_font_with_names_follows_the_encoding() {
        let shown = |encoding: &str| {
            let font =
                format!("<< /Subtype /Type1 {encoding} /FontDescriptor << /FontFile3 6 0 R >> >>");
            let program = file("/Subtype /Type1C", NAMES);
            places(&show(&font, &[&program], "BT /F 10 Tf (Ab\\001) Tj ET"))
        };
        assert_eq!(shown(""), ["A 0,200"]);
        assert_eq!(shown("/Encoding /WinAnsiEncoding"), ["A 0,200"]);
        let differences = "/Encoding << /Differences [1 /A 65 /B 98 /A] >>";
        assert_eq!(shown(differences), ["B 0,200", "A 7,200", "A 13,200"]);
        // Names may also say the character.
        let differences = "/Encoding << /Differences [65 /uni0042 98 /u0041] >>";
        assert_eq!(shown(differences), ["B 0,200", "A 7,200"]);
    }

    #[test]
    fn a_font_without_names_or_numbers_has_the_usual_order() {
        let shown = |encoding: &str| {
            let font = format!(
                "<< /Subtype /TrueType {encoding} \
                 /FontDescriptor << /Flags 32 /FontFile2 6 0 R >> >>"
            );
            places(&show(&font, &[&file("", BARE)], "BT /F 10 Tf (AB) Tj ET"))
        };
        assert_eq!(shown("/Encoding /WinAnsiEncoding"), ["A 0,200", "B 6,200"]);
        // Some names are the number of the glyph.
        let differences = "/Encoding << /Differences [65 /g37 /glyph36] >>";
        assert_eq!(shown(differences), ["B 0,200", "A 7,200"]);
        // Not in a symbolic font that knows the code, where they mean nothing.
        let font = "<< /Subtype /TrueType /FontDescriptor << /Flags 4 /FontFile2 6 0 R >> \
            /Encoding << /BaseEncoding /WinAnsiEncoding /Differences [65 /g1] >> >>";
        let list = show(font, &[&file("", SYMBOL)], "BT /F 10 Tf (A) Tj ET");
        assert_eq!(places(&list), ["B 0,200"]);
    }

    fn composite(entries: &str, descendant: &str, others: &[&str], content: &str) -> DisplayList {
        let font = format!("<< /Subtype /Type0 {entries} /DescendantFonts [6 0 R] >>");
        let mut objects = vec![descendant];
        objects.extend(others);
        show(&font, &objects, content)
    }

    #[test]
    fn a_composite_font_goes_through_character_identifiers() {
        let descendant = "<< /Subtype /CIDFontType0 /DW 800 /W [5 [300] 8 9 400] \
            /FontDescriptor << /FontFile3 7 0 R >> >>";
        let program = file("/Subtype /CIDFontType0C", CID);
        let list = composite(
            "/Encoding /Identity-H",
            descendant,
            &[&program],
            "BT /F 10 Tf 1 Tw <0005000900050007 0005> Tj ET",
        );
        // 7 is not in the font: it takes its place and draws nothing.
        let expected = ["A 0,200", "B 3,200", "A 7,200", "A 18,200"];
        assert_eq!(places(&list), expected);
        assert!(list.skipped.is_empty());
        // 0 is what the font draws for what it does not have.
        let content = "BT /F 10 Tf <0000> Tj ET";
        let list = composite("/Encoding /Identity-H", descendant, &[&program], content);
        assert_eq!(list.items.len(), 1);
    }

    #[test]
    fn widths_may_overlap() {
        let descendant = "<< /Subtype /CIDFontType0 /W [6 [100] 0 8 700 7 [100]] \
            /FontDescriptor << /FontFile3 7 0 R >> >>";
        let program = file("/Subtype /CIDFontType0C", CID);
        let content = "BT /F 10 Tf <0005000800090005> Tj ET";
        let list = composite("/Encoding /Identity-H", descendant, &[&program], content);
        assert_eq!(places(&list), ["A 0,200", "B 14,200", "A 24,200"]);
    }

    #[test]
    fn a_composite_truetype_font_maps_identifiers_to_glyphs() {
        let shown = |map: &str| {
            let descendant = format!(
                "<< /Subtype /CIDFontType2 /DW 1000 {map} \
                 /FontDescriptor << /FontFile2 7 0 R >> >>"
            );
            let others = [&file("", UNICODE), &file("", &[0, 0, 0, 2, 0, 1])];
            let content = "BT /F 10 Tf <00010002> Tj ET";
            places(&composite(
                "/Encoding /Identity-H",
                &descendant,
                &[others[0], others[1]],
                content,
            ))
        };
        assert_eq!(shown(""), ["A 0,200", "B 10,200"]);
        assert_eq!(shown("/CIDToGIDMap /Identity"), ["A 0,200", "B 10,200"]);
        assert_eq!(shown("/CIDToGIDMap 8 0 R"), ["B 0,200", "A 10,200"]);
    }

    #[test]
    fn an_encoding_in_the_file_can_mix_codes_of_several_lengths() {
        let map = stream(
            "/Type /CMap",
            "/WMode 0 def 2 begincodespacerange <00> <7F> <8000> <FFFF> endcodespacerange \
             1 begincidchar <41> 5 endcidchar 1 begincidrange <8000> <8010> 9 endcidrange",
        );
        let descendant = "<< /Subtype /CIDFontType0 /FontDescriptor << /FontFile3 7 0 R >> >>";
        let program = file("/Subtype /CIDFontType0C", CID);
        let list = composite(
            "/Encoding 8 0 R",
            descendant,
            &[&program, &map],
            "BT /F 10 Tf <4180004141> Tj ET",
        );
        // Without /DW, everything advances by one size.
        assert_eq!(
            places(&list),
            ["A 0,200", "B 10,200", "A 20,200", "A 30,200"]
        );
    }

    #[test]
    fn vertical_text_goes_down_from_the_top_center() {
        let shown = |entries: &str| {
            let descendant = format!(
                "<< /Subtype /CIDFontType0 /DW 600 {entries} \
                 /FontDescriptor << /FontFile3 7 0 R >> >>"
            );
            let program = file("/Subtype /CIDFontType0C", CID);
            let content = "BT /F 10 Tf 50 100 Td <00050009> Tj ET";
            places(&composite(
                "/Encoding /Identity-V",
                &descendant,
                &[&program],
                content,
            ))
        };
        assert_eq!(shown(""), ["A 47,108.8", "B 47,118.8"]);
        assert_eq!(shown("/DW2 [500 -700]"), ["A 47,105", "B 47,112"]);
        assert_eq!(
            shown("/W2 [5 [-900 100 200] 9 9 -1 0 0]"),
            ["A 49,102", "B 50,109"]
        );
    }

    #[test]
    fn a_narrowed_letter_is_centered_in_vertical_text() {
        let descendant = "<< /Subtype /CIDFontType2 /BaseFont /Arial /DW 333 >>";
        let content = "BT /F 10 Tf 50 100 Td <0024> Tj ET";
        let list = composite("/Encoding /Identity-V", descendant, &[], content);
        let [Item::Glyph { shape, .. }] = &list.items[..] else {
            panic!("should draw one letter");
        };
        // Half of its width to the left of the line.
        assert_eq!(round(shape.transform.0[4]), 48.335);
    }

    #[test]
    fn standard_fonts_need_no_file() {
        let shown = |name: &str| {
            let font = format!("<< /Subtype /Type1 /BaseFont /{name} >>");
            show(&font, &[], "BT /F 1000 Tf (AAA) Tj ET")
        };
        let advance = |list: &DisplayList| {
            let Item::Glyph { shape, .. } = &list.items[1] else {
                panic!("should be a letter");
            };
            round(shape.transform.0[4])
        };
        let widths = [
            ("Helvetica", 667.0),
            ("Helvetica-Bold", 722.0),
            ("Times-Roman", 722.0),
            ("Times-Italic", 611.0),
            ("Courier-Bold", 600.0),
            ("Symbol", 722.0),
            ("ZapfDingbats", 692.0),
        ];
        for (name, width) in widths {
            let list = shown(name);
            assert_eq!(list.items.len(), 3, "{name}");
            assert_eq!(advance(&list), width, "{name}");
            assert!(list.skipped.is_empty(), "{name}");
        }
    }

    #[test]
    fn a_font_that_is_missing_is_replaced_by_a_similar_one() {
        let shape = |font: &str| {
            let list = show(font, &[], "BT /F 1000 Tf (A) Tj ET");
            let [Item::Glyph { shape, .. }] = &list.items[..] else {
                panic!("should draw one letter: {font}");
            };
            (shape.path.clone(), list.skipped.clone())
        };
        let standard = |name: &str| shape(&format!("<< /Subtype /Type1 /BaseFont /{name} >>")).0;
        let cases = [
            (
                "/BaseFont /ABCDEF+Garamond-BoldItalic",
                2,
                "Times-BoldItalic",
            ),
            ("/BaseFont /Verdana,Bold", 32, "Helvetica-Bold"),
            ("/BaseFont /Mono", 1, "Courier"),
            ("/BaseFont /Other", 32 + 64, "Helvetica-Oblique"),
            ("/BaseFont /Heavy", 1 << 18, "Helvetica-Bold"),
            ("/BaseFont /Lucida-Demi", 32, "Helvetica-Bold"),
            ("", 32, "Helvetica"),
        ];
        for (name, flags, similar) in cases {
            let font =
                format!("<< /Subtype /TrueType {name} /FontDescriptor << /Flags {flags} >> >>");
            let (path, skipped) = shape(&font);
            assert_eq!(path, standard(similar), "{name}");
            assert_eq!(skipped.into_iter().collect::<Vec<_>>(), [Skipped::Fonts]);
        }
        // These are the standard ones with other names.
        for (name, same) in [
            ("Arial,Bold", "Helvetica-Bold"),
            ("TimesNewRoman", "Times-Roman"),
        ] {
            let (path, skipped) = shape(&format!("<< /Subtype /TrueType /BaseFont /{name} >>"));
            assert_eq!(path, standard(same), "{name}");
            assert!(skipped.is_empty(), "{name}");
        }
    }

    #[test]
    fn a_similar_font_is_narrowed_to_fit() {
        let shown = |width: u32| {
            let font =
                format!("<< /Subtype /Type1 /BaseFont /Slim /FirstChar 65 /Widths [{width}] >>");
            let list = show(&font, &[], "BT /F 1000 Tf (A) Tj ET");
            let Item::Glyph { shape, .. } = &list.items[0] else {
                panic!("should draw a letter");
            };
            round(shape.transform.0[0])
        };
        assert_eq!(shown(800), 1000.0);
        assert_eq!(shown(333), round(1000.0 * 333.0 / 667.0));
    }

    #[test]
    fn a_composite_font_that_is_missing_is_replaced_if_letters_are_known() {
        let descendant = "<< /Subtype /CIDFontType0 /BaseFont /Ryumin \
            /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 2 >> >>";
        // 34 is A in Adobe-Japan1, and 1200 a Japanese character.
        let shown = |code: &str| {
            let content = format!("BT /F 10 Tf <{code}> Tj ET");
            let list = composite("/Encoding /Identity-H", descendant, &[], &content);
            (
                list.items.len(),
                list.skipped.into_iter().collect::<Vec<_>>(),
            )
        };
        assert_eq!(shown("0022"), (1, vec![Skipped::Fonts]));
        assert_eq!(shown("04B0"), (0, vec![Skipped::Text]));
        let map = stream("", "1 beginbfchar <0007> <0041> endbfchar");
        let list = composite(
            "/Encoding /Identity-H /ToUnicode 7 0 R",
            "<< /Subtype /CIDFontType2 /BaseFont /Arial >>",
            &[&map],
            "BT /F 10 Tf <0007> Tj ET",
        );
        assert_eq!(list.items.len(), 1);
    }

    #[test]
    fn the_identifiers_of_a_missing_truetype_font_may_be_known() {
        let shape = |entries: &str, code: &str| {
            let descendant = "<< /Subtype /CIDFontType2 /BaseFont /Arial \
                /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) >> >>";
            let content = format!("BT /F 10 Tf <{code}> Tj ET");
            let entries = format!("/Encoding /Identity-H {entries}");
            let list = composite(&entries, descendant, &[], &content);
            let [Item::Glyph { shape, .. }] = &list.items[..] else {
                panic!("should draw one letter: {entries}");
            };
            shape.path.clone()
        };
        // A is the glyph 36 of Arial, and of most fonts made for Windows.
        let by_character = shape("/ToUnicode /Identity-H", "0041");
        assert_eq!(shape("", "0024"), by_character);
        assert_ne!(shape("", "0025"), by_character);
    }

    #[test]
    fn a_predefined_encoding_gives_the_identifiers() {
        let descendant = "<< /Subtype /CIDFontType0 /BaseFont /Ryumin /W [34 34 500] \
            /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 2 >> >>";
        let content = "BT /F 10 Tf <00410041> Tj ET";
        let list = composite("/Encoding /UniJIS-UCS2-H", descendant, &[], content);
        assert_eq!(list.items.len(), 2);
        let Item::Glyph { shape, .. } = &list.items[1] else {
            panic!("should be a letter");
        };
        assert_eq!(shape.transform.0[4], 5.0);
    }

    fn drawn_font(entries: &str, others: &[&str], content: &str) -> DisplayList {
        let font = format!(
            "<< /Subtype /Type3 /FontMatrix [0.01 0 0 0.01 0 0] /FirstChar 97 /Widths [80 50] \
             /Encoding << /Differences [97 /box /line] >> \
             /CharProcs << /box 6 0 R /line 7 0 R >> {entries} >>"
        );
        show(&font, others, content)
    }

    #[test]
    fn the_letters_of_a_drawn_font_are_content() {
        // The box says that its color is that of the text; the line, its own.
        let square = stream("", "80 0 0 0 50 50 d1 0 1 0 rg 0 0 50 50 re f");
        let line = stream("", "50 0 d0 0 0 1 rg 0 0 10 50 re f");
        let list = drawn_font(
            "",
            &[&square, &line],
            "1 0 0 rg BT /F 10 Tf 10 20 Td (abzb) Tj ET 0 0 1 1 re f",
        );
        assert_eq!(
            sketch(&list),
            [
                "fill 1,0,0,1 M10,180 L15,180 L15,175 L10,175 Z",
                "fill 0,0,1,1 M18,180 L19,180 L19,175 L18,175 Z",
                "fill 0,0,1,1 M23,180 L24,180 L24,175 L23,175 Z",
                "fill 1,0,0,1 M0,200 L1,200 L1,199 L0,199 Z",
            ]
        );
    }

    #[test]
    fn a_drawn_letter_can_have_text_but_not_itself() {
        let own = stream("", "80 0 d0 BT /F 100 Tf (a) Tj ET 0 0 50 50 re f");
        let line = stream("", "50 0 d0");
        let resources = "/Resources << /Font << /F 5 0 R >> >>";
        let content = "BT /F 10 Tf (aa) Tj ET";
        let list = drawn_font(resources, &[&own, &line], content);
        assert_eq!(list.items.len(), 2);
        assert!(sketch(&list)[1].contains("M8,200"), "{:?}", sketch(&list));
    }

    #[test]
    fn text_without_a_usable_font_is_noted_as_missing() {
        let missing = draw_page("", "BT (A) Tj ET", &[]);
        assert_eq!(missing.items, []);
        assert!(missing.skipped.contains(&Skipped::Text));
        for font in ["<< /Subtype /Type0 >>", "<< /Subtype /Type3 >>"] {
            let list = show(font, &[], "BT /F 10 Tf (A) Tj ET");
            assert_eq!(list.items, [], "{font}");
            assert!(list.skipped.contains(&Skipped::Text), "{font}");
        }
        // A font that does not exist is one of which nothing is known.
        let list = draw_page("", "BT /F 10 Tf (A) Tj ET", &[]);
        assert_eq!(list.items.len(), 1);
        assert!(list.skipped.contains(&Skipped::Fonts));
        for font in ["null", "7"] {
            let list = show(font, &[], "BT /F 10 Tf (A) Tj ET");
            assert_eq!(list.items.len(), 1);
        }
        // A broken file counts as a missing one.
        let font = "<< /Subtype /TrueType /FontDescriptor << /FontFile2 6 0 R >> >>";
        let list = show(font, &[&file("", &UNICODE[..100])], "BT /F 10 Tf (A) Tj ET");
        assert_eq!(list.items.len(), 1);
        assert!(list.skipped.contains(&Skipped::Fonts));
    }

    #[test]
    fn a_font_that_is_a_direct_object_also_works() {
        let font = "<< /Subtype /TrueType /FontDescriptor << /FontFile2 5 0 R >> >>";
        let resources = format!("/Resources << /Font << /F {font} >> >>");
        let list = draw_page(&resources, "BT /F 10 Tf (A) Tj ET", &[&file("", UNICODE)]);
        assert_eq!(places(&list), ["A 0,200"]);
    }

    /// How many times the page that shows `content` with `font` has `words`.
    fn count(font: &str, others: &[&str], content: &str, words: &str) -> usize {
        let mut objects = vec![font];
        objects.extend(others);
        let resources = "/Resources << /Font << /F 5 0 R >> >>";
        let doc = page_document(resources, content, &objects);
        let pages = doc.pages().expect("should have pages");
        let text = crate::page_text(&doc, &pages[0]).expect("should be read");
        let query = crate::page_text::Query::new(words).expect("some words");
        text.find(&query).len()
    }

    #[test]
    fn text_is_read_by_the_names_of_its_letters() {
        let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding << /Differences [1 /ntilde /fi] >> >>";
        // Also if it cannot be seen, as over a scanned page.
        let content = "BT /F 10 Tf 3 Tr (Espa\\001a) Tj 20 0 Td (\\002n) Tj ET";
        assert_eq!(count(font, &[], content, "españa fin"), 1);
        let hidden = "/OC /none BDC BT /F 10 Tf (a) Tj ET EMC";
        assert_eq!(count(font, &[], hidden, "a"), 1);
    }

    #[test]
    fn text_is_read_by_the_table_of_its_font() {
        let map = "/CIDInit /ProcSet findresource begin begincmap \
             1 begincodespacerange <0000> <ffff> endcodespacerange \
             2 beginbfchar <0001> <0068> <0002> <006F006C0061> endbfchar endcmap";
        let map = stream("", map);
        let font = "<< /Type /Font /Subtype /Type0 /Encoding /Identity-H /ToUnicode 6 0 R \
             /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 /DW 600 >>] >>";
        let content = "BT /F 10 Tf <00010002> Tj ET";
        assert_eq!(count(font, &[&map], content, "hola"), 1);
        assert_eq!(count(font, &[&map], content, "ho"), 1);
        // One byte, and the table says nothing of the second code.
        let simple = "<< /Type /Font /Subtype /TrueType /ToUnicode 6 0 R >>";
        let content = "BT /F 10 Tf (\\001A) Tj ET";
        assert_eq!(count(simple, &[&map], content, "ha"), 1);
    }

    #[test]
    fn text_is_read_inside_forms_and_in_drawn_fonts() {
        let letter = stream("", "600 0 d0 0 0 500 500 re f");
        let font = "<< /Type /Font /Subtype /Type3 /FontMatrix [0.001 0 0 0.001 0 0] \
             /CharProcs << /A 6 0 R >> /Encoding << /Differences [65 /A] >> \
             /FirstChar 65 /Widths [600] >>";
        assert_eq!(count(font, &[&letter], "BT /F 10 Tf (AA) Tj ET", "aa"), 1);
        let resources = "/Resources << /Font << /F 5 0 R >> /XObject << /X 6 0 R >> >>";
        let form = stream("/Subtype /Form", "BT /F 10 Tf (in) Tj ET");
        let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
        let doc = page_document(resources, "/X Do", &[font, &form]);
        let pages = doc.pages().expect("should have pages");
        let text = crate::page_text(&doc, &pages[0]).expect("should be read");
        assert_eq!(text.len(), 2);
    }
    #[test]
    fn a_font_weighs_what_it_has_read() {
        let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 6 0 R >>";
        let map = stream("", &" ".repeat(5000));
        let page = "/Resources << /Font << /F 5 0 R >> >>";
        let weights = |content: &str| {
            let doc = page_document(page, content, &[font, &map]);
            let pages = doc.pages().expect("should have pages");
            let mut cache = Cache::default();
            cache.page_text(&doc, &pages[0]).expect("should be read");
            cache.display_list(&doc, &pages[0]).expect("should be read");
            let id = ObjectId::new(5, 0);
            let font = cache.fonts.get(id).expect("a font").weight();
            (font, cache.meanings.get(id).expect("meanings").weight())
        };
        let (one, meanings) = weights("BT /F 9 Tf (A) Tj ET");
        let (two, _) = weights("BT /F 9 Tf (AB) Tj ET");
        assert!(two > one, "{two} {one}");
        assert!(meanings > 5000, "{meanings}");
    }
}
