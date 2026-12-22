//! The names of letters: which one each code has (ISO 32000-2, Annex D) and
//! which character each one means (the Adobe Glyph List).

use std::collections::HashMap;
use std::sync::LazyLock;

use readit_core::document::Document;
use readit_core::object::Object;
use skrifa::raw::tables::post::DEFAULT_GLYPH_NAMES;

use super::program::GlyphId;
use crate::dict::entry;

/// The names of the codes, by the number of [`Base`].
static TABLES: LazyLock<HashMap<u8, [Option<&'static str>; 6]>> = LazyLock::new(|| {
    let lines = data_lines(include_str!("../../assets/encodings.txt"));
    let row = |line: &'static str| {
        let mut fields = line.split(' ');
        let code = u8::from_str_radix(fields.next()?, 16).ok()?;
        let mut name = || fields.next().filter(|name| *name != "-");
        Some((code, std::array::from_fn(|_| name())))
    };
    lines.filter_map(row).collect()
});

static CHARACTERS: LazyLock<HashMap<&'static str, char>> = LazyLock::new(|| {
    let lines = data_lines(include_str!("../../assets/glyphlist.txt"));
    let row = |line: &'static str| {
        let (name, codes) = line.split_once(';')?;
        // A few names are several characters; the first one is the letter.
        Some((name, hexadecimal_char(codes.split(' ').next()?)?))
    };
    lines.filter_map(row).collect()
});

/// The Mac OS code of each name; the first one if there are more, as with
/// `space`.
static MAC_CODES: LazyLock<HashMap<&'static str, u8>> = LazyLock::new(|| {
    let name = |code: u8| TABLES.get(&code)?[Base::MacRoman as usize];
    let codes = (0..=u8::MAX).rev();
    codes.filter_map(|code| Some((name(code)?, code))).collect()
});

fn data_lines(text: &'static str) -> impl Iterator<Item = &'static str> {
    text.lines().filter(|line| !line.starts_with('#'))
}

fn hexadecimal_char(digits: &str) -> Option<char> {
    char::from_u32(u32::from_str_radix(digits, 16).ok()?)
}

/// The character that a glyph name means: a listed one, or `uni0041` or
/// `u0041`, maybe with a variant as in `a.small`.
pub(crate) fn character(name: &str) -> Option<char> {
    let name = name.split('.').next()?;
    let listed = CHARACTERS.get(name).copied();
    listed.or_else(|| {
        let digits = name
            .strip_prefix("uni")
            .or_else(|| name.strip_prefix('u'))?;
        hexadecimal_char(digits.get(..4.max(digits.len().min(6)))?)
            .or_else(|| hexadecimal_char(digits.get(..4)?))
    })
}

/// The name of the glyph number `glyph` in Arial and most of the fonts made
/// for Windows, whose first glyphs always go in the same order.
pub(crate) fn usual_name(glyph: u32) -> Option<&'static str> {
    let names = DEFAULT_GLYPH_NAMES.get(usize::try_from(glyph).ok()?);
    names.copied()
}

/// The glyph called `name` by the same order.
pub(crate) fn usual_glyph(name: &str) -> Option<GlyphId> {
    let index = DEFAULT_GLYPH_NAMES
        .iter()
        .position(|known| *known == name)?;
    Some(GlyphId(u32::try_from(index).ok()?))
}

/// The glyph of a name that is only its number, such as `g12`.
pub(crate) fn numbered_glyph(name: &str) -> Option<GlyphId> {
    let number = ["glyph", "gid", "cid", "g"]
        .into_iter()
        .find_map(|start| name.strip_prefix(start))?;
    number.parse().ok().map(GlyphId)
}

pub(crate) fn mac_code(name: &str) -> Option<u8> {
    MAC_CODES.get(name).copied()
}

/// The columns of the table: encodings with a name, and those of two fonts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Base {
    Standard,
    WinAnsi,
    MacRoman,
    MacExpert,
    Symbol,
    Dingbats,
}

/// What `/Encoding` says of a font with codes of one byte.
#[derive(Debug, Default)]
pub(crate) struct Encoding {
    /// `None` is the encoding of the font file.
    pub(crate) base: Option<Base>,
    differences: HashMap<u8, String>,
}

impl Encoding {
    pub(crate) fn read(doc: &Document, encoding: &Object) -> Self {
        match encoding {
            Object::Name(_) => Self {
                base: base(encoding),
                differences: HashMap::new(),
            },
            Object::Dictionary(dict) => Self {
                base: base(&entry(doc, dict, "BaseEncoding")),
                differences: differences(doc, &entry(doc, dict, "Differences")),
            },
            _ => Self::default(),
        }
    }

    /// Whether some codes have a name of their own.
    pub(crate) fn has_differences(&self) -> bool {
        !self.differences.is_empty()
    }

    pub(crate) fn name(&self, code: u8) -> Option<&str> {
        let changed = self.differences.get(&code).map(String::as_str);
        changed.or_else(|| base_name(self.base?, code))
    }

    /// Like [`Encoding::name`], with Standard for what the file does not say.
    pub(crate) fn name_or_standard(&self, code: u8) -> Option<&str> {
        self.name(code)
            .or_else(|| base_name(Base::Standard, code).filter(|_| self.base.is_none()))
    }
}

fn base_name(base: Base, code: u8) -> Option<&'static str> {
    TABLES.get(&code)?[base as usize]
}

fn base(name: &Object) -> Option<Base> {
    let Object::Name(name) = name else {
        return None;
    };
    match name.as_bytes() {
        b"StandardEncoding" => Some(Base::Standard),
        b"WinAnsiEncoding" => Some(Base::WinAnsi),
        b"MacRomanEncoding" => Some(Base::MacRoman),
        b"MacExpertEncoding" => Some(Base::MacExpert),
        _ => None,
    }
}

/// `[code name name... code name...]`: names go to consecutive codes.
fn differences(doc: &Document, object: &Object) -> HashMap<u8, String> {
    let mut names = HashMap::new();
    let Object::Array(items) = object else {
        return names;
    };
    let mut code = 0;
    for item in items {
        match doc.resolve(item) {
            Ok(Object::Integer(number)) => code = number,
            Ok(Object::Name(name)) => {
                if let Ok(code) = u8::try_from(code) {
                    let name = String::from_utf8_lossy(name.as_bytes()).into_owned();
                    names.insert(code, name);
                }
                code = code.saturating_add(1);
            }
            _ => {}
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_with_two_codes_has_the_first_one() {
        assert_eq!(mac_code("space"), Some(0x20));
        assert_eq!(mac_code("Adieresis"), Some(0x80));
        assert_eq!(mac_code("none"), None);
    }
}
