//! Fonts (ISO 32000-2 §9.5 to §9.8): from the bytes of a text to letters.

mod composite;
mod drawn;
mod meaning;
mod names;
mod program;
mod simple;
mod standard;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use readit_core::document::Document;
use readit_core::object::{Dictionary, Object};

use crate::dict::{entry, sub_dictionary};
use crate::geometry::{Path, Point};
use crate::layers::Layers;
use composite::CompositeFont;
pub(crate) use drawn::DrawnFont;
pub(crate) use meaning::Meanings;
use program::{FontProgram, GlyphId};
use simple::SimpleFont;
use standard::Substitute;

pub(crate) enum Font {
    Outlined(OutlinedFont),
    Drawn(Box<DrawnFont>),
}

/// A font whose letters are outlines in a font file.
pub(crate) struct OutlinedFont {
    codes: Codes,
    program: Rc<dyn FontProgram>,
    /// Whether the font is the one that the document asks for.
    pub(crate) is_exact: bool,
    /// Bytes of the font file.
    pub(crate) file_size: usize,
    outlines: RefCell<HashMap<GlyphId, Arc<Path>>>,
}

enum Codes {
    Simple(SimpleFont),
    Composite(Box<CompositeFont>),
}

/// How to show a code. Lengths are parts of the size of the text.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Letter {
    /// `None` if the font does not have it.
    pub(crate) glyph: Option<GlyphId>,
    /// To the next letter, to the right or, in vertical text, upwards.
    pub(crate) advance: f64,
    /// The point of the letter that goes where the text is.
    pub(crate) origin: Point,
    /// How much wider to draw it.
    pub(crate) stretch: f64,
    /// Whether the space between words applies.
    pub(crate) is_space: bool,
}

impl Font {
    /// `None` if the font is too broken to show anything. Of an `object` that
    /// is not a font, nothing is known, and a similar font has to do.
    pub(crate) fn read(doc: &Document, layers: &Layers, object: &Object) -> Option<Self> {
        let dict = match doc.resolve(object) {
            Ok(Object::Dictionary(dict)) => dict,
            _ => Dictionary::new(),
        };
        match entry(doc, &dict, "Subtype") {
            Object::Name(kind) if kind.as_bytes() == b"Type3" => {
                let font = DrawnFont::read(doc, layers, &dict)?;
                Some(Font::Drawn(Box::new(font)))
            }
            Object::Name(kind) if kind.as_bytes() == b"Type0" => {
                let Object::Array(descendants) = entry(doc, &dict, "DescendantFonts") else {
                    return None;
                };
                let Ok(Object::Dictionary(descendant)) = doc.resolve(descendants.first()?) else {
                    return None;
                };
                OutlinedFont::read(doc, &dict, Some(&descendant)).map(Font::Outlined)
            }
            _ => OutlinedFont::read(doc, &dict, None).map(Font::Outlined),
        }
    }
}

impl OutlinedFont {
    /// `descendant` is where a composite font has its glyphs.
    fn read(doc: &Document, dict: &Dictionary, descendant: Option<&Dictionary>) -> Option<Self> {
        let base = descendant.unwrap_or(dict);
        let descriptor = sub_dictionary(doc, base, "FontDescriptor");
        let file = font_file(doc, &descriptor);
        let file_size = file.as_ref().map_or(0, Vec::len);
        let embedded = file.and_then(|file| program::open(Arc::new(file)));
        let is_embedded = embedded.is_some();
        let source = match embedded {
            Some(program) => Substitute {
                program,
                symbols: None,
                is_exact: true,
            },
            None => {
                let name = match entry(doc, base, "BaseFont") {
                    Object::Name(name) => String::from_utf8_lossy(name.as_bytes()).into_owned(),
                    _ => String::new(),
                };
                standard::substitute(&name, simple::flags(doc, &descriptor))?
            }
        };
        let codes = match descendant {
            None => Codes::Simple(SimpleFont::read(doc, dict, &source, is_embedded)),
            Some(descendant) => {
                let font =
                    CompositeFont::read(doc, dict, descendant, &*source.program, is_embedded)?;
                Codes::Composite(Box::new(font))
            }
        };
        Some(Self {
            codes,
            program: source.program,
            is_exact: source.is_exact,
            file_size,
            outlines: RefCell::default(),
        })
    }

    pub(crate) fn is_vertical(&self) -> bool {
        match &self.codes {
            Codes::Simple(_) => false,
            Codes::Composite(font) => font.is_vertical(),
        }
    }

    /// The first letter of `text` and how many bytes it takes; `None` at the
    /// end.
    pub(crate) fn letter(&self, text: &[u8]) -> Option<(Letter, usize)> {
        let first = *text.first()?;
        Some(match &self.codes {
            Codes::Simple(font) => (font.letter(first), 1),
            Codes::Composite(font) => font.letter(text, &*self.program),
        })
    }

    /// The shape of `glyph`, for text of size 1.
    pub(crate) fn outline(&self, glyph: GlyphId) -> Arc<Path> {
        let mut outlines = self.outlines.borrow_mut();
        let outline = outlines
            .entry(glyph)
            .or_insert_with(|| Arc::new(self.program.outline(glyph)));
        outline.clone()
    }
}

/// The font file of a descriptor, in any of its formats.
fn font_file(doc: &Document, descriptor: &Dictionary) -> Option<Vec<u8>> {
    ["FontFile", "FontFile2", "FontFile3"]
        .into_iter()
        .find_map(|key| {
            let stream = doc.stream(descriptor.get(key)?).ok()??;
            doc.decode_stream(&stream).ok()
        })
}
