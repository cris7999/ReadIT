//! Which characters the codes of a font mean, to read text and not only
//! show it (ISO 32000-2 §9.10).

use hayro_cmap::BfString;
use readit_core::document::Document;
use readit_core::object::{Dictionary, Object};

use super::composite::{Characters, SizedCMap, read_cmap};
use super::names::{Encoding, character};
use crate::dict::entry;

pub(crate) enum Meanings {
    Simple {
        /// `/ToUnicode`.
        by_code: Option<SizedCMap>,
        /// By the names of the letters.
        by_name: Vec<Option<char>>,
    },
    Composite {
        characters: Box<Characters>,
        cmap: Option<SizedCMap>,
    },
}

impl Meanings {
    pub(crate) fn read(doc: &Document, font: &Object) -> Self {
        let dict = match doc.resolve(font) {
            Ok(Object::Dictionary(dict)) => dict,
            _ => Dictionary::new(),
        };
        let descendant = match entry(doc, &dict, "DescendantFonts") {
            Object::Array(fonts) => fonts.first().and_then(|font| doc.resolve(font).ok()),
            _ => None,
        };
        if let Some(Object::Dictionary(descendant)) = descendant {
            return Meanings::Composite {
                characters: Box::new(Characters::read(doc, &dict, &descendant)),
                cmap: read_cmap(doc, &dict, "Encoding"),
            };
        }
        let encoding = Encoding::read(doc, &entry(doc, &dict, "Encoding"));
        let by_name = |code: u8| {
            let named = encoding.name_or_standard(code).and_then(character);
            let is_plain = code == b' ' || code.is_ascii_graphic();
            named.or_else(|| is_plain.then_some(code.into()))
        };
        Meanings::Simple {
            by_code: read_cmap(doc, &dict, "ToUnicode"),
            by_name: (0..=u8::MAX).map(by_name).collect(),
        }
    }

    /// The bytes it takes, about, apart from what every font has.
    pub(super) fn size(&self) -> usize {
        let size = |map: &Option<SizedCMap>| map.as_ref().map_or(0, |map| map.size);
        match self {
            Meanings::Simple { by_code, .. } => size(by_code),
            Meanings::Composite { characters, cmap } => characters.size() + size(cmap),
        }
    }

    /// What a code, of one to four bytes, means. `None` if nobody knows.
    pub(crate) fn text(&self, code: &[u8]) -> Option<String> {
        let number = code
            .iter()
            .fold(0, |number, byte| number << 8 | u32::from(*byte));
        let text = match self {
            Meanings::Simple { by_code, by_name } => {
                let written = by_code
                    .as_ref()
                    .and_then(|map| map.lookup_bf_string(number));
                let is_real =
                    |text: &BfString| !matches!(text, BfString::Char(c) if is_nothing(*c));
                written.filter(is_real).or_else(|| {
                    let named = by_name.get(usize::try_from(number).ok()?)?;
                    named.map(BfString::Char)
                })
            }
            Meanings::Composite { characters, cmap } => {
                let cid = cmap
                    .as_ref()
                    .and_then(|cmap| cmap.lookup_cid_code(number, code.len() as u8));
                characters.text(number, cid.unwrap_or(0))
            }
        };
        match text? {
            BfString::Char(character) => (!is_nothing(character)).then(|| character.into()),
            BfString::String(text) => Some(text),
        }
    }
}

/// What programs write when they do not know the character.
fn is_nothing(character: char) -> bool {
    character == '\0' || character == char::REPLACEMENT_CHARACTER
}
