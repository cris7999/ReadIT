//! Fonts with codes of one byte (ISO 32000-2 §9.6).

use readit_core::document::Document;
use readit_core::object::{Dictionary, Object};

use super::Letter;
use super::names::{Base, Encoding, character, mac_code, numbered_glyph, usual_glyph};
use super::program::{CharTable, FontProgram, GlyphId};
use super::standard::Substitute;
use crate::dict::{entry, number, sub_dictionary};
use crate::geometry::Point;

/// Where fonts for symbols may put their codes.
const SYMBOL_STARTS: [u32; 4] = [0, 0xF000, 0xF100, 0xF200];

/// Bit of `/Flags`: the letters are those of the Latin alphabet.
const NONSYMBOLIC: i64 = 1 << 5;

/// The letter of each code.
pub(crate) struct SimpleFont {
    letters: Vec<Letter>,
}

impl SimpleFont {
    pub(crate) fn read(
        doc: &Document,
        dict: &Dictionary,
        source: &Substitute,
        embedded: bool,
    ) -> Self {
        let program = &*source.program;
        let descriptor = sub_dictionary(doc, dict, "FontDescriptor");
        let mut encoding = Encoding::read(doc, &entry(doc, dict, "Encoding"));
        encoding.base = source.symbols.or(encoding.base);
        let flags = flags(doc, &descriptor);
        let glyph = |code: u8| {
            if program.is_truetype() {
                truetype_glyph(program, &encoding, flags, code)
            } else {
                named_glyph(program, &encoding, code)
            }
        };
        let widths = Widths::read(doc, dict, &descriptor);
        let letter = |code: u8| {
            let glyph = glyph(code);
            let own = program.advance(glyph.unwrap_or(GlyphId::MISSING));
            let advance = widths.get(code).unwrap_or(own);
            Letter {
                glyph,
                advance,
                origin: Point::new(0.0, 0.0),
                stretch: if embedded { 1.0 } else { stretch(advance, own) },
                is_space: code == b' ',
            }
        };
        Self {
            letters: (0..=u8::MAX).map(letter).collect(),
        }
    }

    pub(crate) fn letter(&self, code: u8) -> Letter {
        self.letters[usize::from(code)]
    }
}

pub(crate) fn flags(doc: &Document, descriptor: &Dictionary) -> i64 {
    match entry(doc, descriptor, "Flags") {
        Object::Integer(flags) => flags,
        _ => 0,
    }
}

/// How much to narrow a letter `own` wide, from another font, so that it
/// fits in `advance`.
pub(crate) fn stretch(advance: f64, own: f64) -> f64 {
    if advance > 0.0 && advance < own {
        advance / own
    } else {
        1.0
    }
}

fn named_glyph(program: &dyn FontProgram, encoding: &Encoding, code: u8) -> Option<GlyphId> {
    let Some(name) = encoding.name(code) else {
        return program.by_own_code(code);
    };
    program
        .by_name(name)
        .or_else(|| program.by_char(character(name)?))
}

/// By name or by code first, depending on what the file says of the font
/// (ISO 32000-2 §9.6.5.4); many files are wrong, so the other goes next.
fn truetype_glyph(
    program: &dyn FontProgram,
    encoding: &Encoding,
    flags: i64,
    code: u8,
) -> Option<GlyphId> {
    let by_name = || {
        let name = encoding.name_or_standard(code)?;
        character(name)
            .and_then(|character| program.by_table(CharTable::Unicode, character.into()))
            .or_else(|| program.by_table(CharTable::MacRoman, mac_code(name)?.into()))
            .or_else(|| program.by_name(name))
            .or_else(|| usual_glyph(name).filter(|_| program.is_bare()))
    };
    let by_number = || numbered_glyph(encoding.name_or_standard(code)?);
    let by_code = || {
        let symbol = |start| program.by_table(CharTable::Symbol, start + u32::from(code));
        SYMBOL_STARTS
            .into_iter()
            .find_map(symbol)
            .or_else(|| program.by_table(CharTable::MacRoman, code.into()))
            .or_else(|| program.by_table(CharTable::Unicode, code.into()))
    };
    // Names given one by one go often with codes made for the font.
    let is_latin = matches!(encoding.base, Some(Base::WinAnsi | Base::MacRoman))
        && !encoding.has_differences();
    if flags & NONSYMBOLIC != 0 {
        by_name().or_else(by_number).or_else(by_code)
    } else if is_latin {
        by_name().or_else(by_code).or_else(by_number)
    } else {
        by_code().or_else(by_name).or_else(by_number)
    }
}

/// `/Widths`.
struct Widths {
    first: i64,
    /// If there are none, the font knows better.
    widths: Vec<Object>,
    missing: f64,
}

impl Widths {
    fn read(doc: &Document, dict: &Dictionary, descriptor: &Dictionary) -> Self {
        let first = match entry(doc, dict, "FirstChar") {
            Object::Integer(first) => first,
            _ => 0,
        };
        let widths = match entry(doc, dict, "Widths") {
            Object::Array(widths) => widths,
            _ => Vec::new(),
        };

        let resolve = |width: &Object| doc.resolve(width).unwrap_or(Object::Null);
        Self {
            first,
            widths: widths.iter().take(256).map(resolve).collect(),
            missing: number(&entry(doc, descriptor, "MissingWidth")).unwrap_or(0.0),
        }
    }

    /// In parts of the size of the text.
    fn get(&self, code: u8) -> Option<f64> {
        if self.widths.is_empty() {
            return None;
        }
        let index = usize::try_from(i64::from(code).checked_sub(self.first)?).ok();
        let width = index.and_then(|index| number(self.widths.get(index)?));
        Some(width.unwrap_or(self.missing) / 1000.0)
    }
}
