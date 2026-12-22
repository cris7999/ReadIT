//! Font files: the letters inside, behind a trait so that the library that
//! reads them can be swapped.

use std::rc::Rc;
use std::sync::Arc;

use skrifa::font::Kind;
use skrifa::raw::model::charmap::Encoding as Charset;
use skrifa::raw::ps::cff::CffFontRef;
use skrifa::{DrawMemory, Font, GlyphSource, GlyphSourceOrder, PathSink, ScalerFont};

use crate::geometry::{Path, Point};

/// The place of a letter in a font file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct GlyphId(pub(crate) u32);

impl GlyphId {
    /// The one for the characters that the font does not have.
    pub(crate) const MISSING: Self = Self(0);
}

/// How a TrueType font finds its glyphs by number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CharTable {
    Unicode,
    /// Numbers with a meaning only in the font.
    Symbol,
    MacRoman,
}

/// A font file of any format. Lengths are parts of the size of the text.
pub(crate) trait FontProgram {
    /// Whether glyphs are found by number before than by name.
    fn is_truetype(&self) -> bool;
    /// Whether a TrueType font says nothing of what its glyphs are.
    fn is_bare(&self) -> bool;
    /// Whether glyphs are called by character identifier.
    fn has_cids(&self) -> bool;
    fn by_name(&self, name: &str) -> Option<GlyphId>;
    fn by_cid(&self, cid: u32) -> Option<GlyphId>;
    fn by_table(&self, table: CharTable, code: u32) -> Option<GlyphId>;
    /// In the encoding of the font itself, if it is not TrueType.
    fn by_own_code(&self, code: u8) -> Option<GlyphId>;
    fn by_char(&self, character: char) -> Option<GlyphId>;
    fn advance(&self, glyph: GlyphId) -> f64;
    fn outline(&self, glyph: GlyphId) -> Path;
}

/// Reads a font file; `None` if it is broken or of an unknown format.
pub(crate) fn open(data: Arc<dyn AsRef<[u8]> + Send + Sync>) -> Option<Rc<dyn FontProgram>> {
    let font = Font::new(data, 0)?;
    if font.num_glyphs() == 0 {
        return None;
    }
    let charset = |wanted: CharTable| {
        let mut charsets = font.charmap().encodings().collect::<Vec<_>>().into_iter();
        charsets.find(|charset| charset.sfnt_ids().and_then(char_table) == Some(wanted))
    };
    Some(Rc::new(Skrifa {
        unicode: charset(CharTable::Unicode),
        symbol: charset(CharTable::Symbol),
        mac_roman: charset(CharTable::MacRoman),
        scaler: ScalerFont::unhinted(font.clone(), Some(UNITS)),
        font,
    }))
}

/// Outlines are asked for at this size, since some fonts work with integers.
const UNITS: f32 = 1000.0;

/// What a table is for, by its platform and encoding numbers.
fn char_table(ids: (u16, u16)) -> Option<CharTable> {
    match ids {
        (3, 1 | 10) | (0, _) => Some(CharTable::Unicode),
        (3, 0) => Some(CharTable::Symbol),
        (1, 0) => Some(CharTable::MacRoman),
        _ => None,
    }
}

struct Skrifa {
    font: Font,
    scaler: ScalerFont,
    unicode: Option<Charset>,
    symbol: Option<Charset>,
    mac_roman: Option<Charset>,
}

impl Skrifa {
    /// The CFF part of an OpenType font.
    fn cff(&self) -> Option<&CffFontRef<'_>> {
        let order = GlyphSourceOrder::new(&[GlyphSource::Cff]);
        self.font.outline_glyphs_with(order).cff_font()
    }
}

impl FontProgram for Skrifa {
    fn is_truetype(&self) -> bool {
        matches!(self.font.kind(), Kind::Sfnt(..)) && self.cff().is_none()
    }

    fn is_bare(&self) -> bool {
        self.is_truetype() && self.font.charmap().encodings().next().is_none()
    }

    fn has_cids(&self) -> bool {
        self.font.is_cid_keyed()
    }

    fn by_name(&self, name: &str) -> Option<GlyphId> {
        self.font.glyph_by_name(name).and_then(known)
    }

    fn by_cid(&self, cid: u32) -> Option<GlyphId> {
        let glyph = self.font.glyph_by_cid(cid)?;
        Some(GlyphId(glyph.to_u32()))
    }

    fn by_table(&self, table: CharTable, code: u32) -> Option<GlyphId> {
        let charset = match table {
            CharTable::Unicode => self.unicode,
            CharTable::Symbol => self.symbol,
            CharTable::MacRoman => self.mac_roman,
        };
        self.font.charmap().map_code(charset?, code).and_then(known)
    }

    fn by_own_code(&self, code: u8) -> Option<GlyphId> {
        let glyph = match self.font.kind() {
            Kind::Type1(font) => font.encoding()?.map(code),
            Kind::Cff(cff, _) => cff.encoding()?.map(code),
            Kind::Sfnt(..) => self.cff()?.encoding()?.map(code),
        };
        glyph.and_then(known)
    }

    fn by_char(&self, character: char) -> Option<GlyphId> {
        self.font.charmap().map_unicode(character).and_then(known)
    }

    fn advance(&self, glyph: GlyphId) -> f64 {
        let advance = self.font.glyph_metrics().h_advance(glyph.0.into());
        f64::from(advance) / f64::from(self.font.units_per_em().max(1))
    }

    fn outline(&self, glyph: GlyphId) -> Path {
        let mut pen = Pen::default();
        if let Some(outline) = self.scaler.outline(glyph.0.into()) {
            // A broken outline is drawn up to where it breaks.
            let _ = outline.draw(DrawMemory::Scratch, &mut pen);
        }
        pen.path
    }
}

fn known(glyph: skrifa::GlyphId) -> Option<GlyphId> {
    let glyph = GlyphId(glyph.to_u32());
    (glyph != GlyphId::MISSING).then_some(glyph)
}

#[derive(Default)]
struct Pen {
    path: Path,
}

fn at(x: f32, y: f32) -> Point {
    let part = |value: f32| f64::from(value) / f64::from(UNITS);
    Point::new(part(x), part(y))
}

impl PathSink for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.move_to(at(x, y));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line_to(at(x, y));
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.path.quad_to(at(cx, cy), at(x, y));
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.path.curve_to(at(ax, ay), at(bx, by), at(x, y));
    }

    fn close(&mut self) {
        self.path.close();
    }
}
