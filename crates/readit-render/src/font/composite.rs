//! Fonts with codes of several bytes (ISO 32000-2 §9.7): a CMap turns codes
//! into character identifiers (CIDs), and those lead to glyphs.

use std::collections::BTreeMap;
use std::ops::Deref;

use hayro_cmap::{BfString, CMap, CMapName, CidFamily, WritingMode, load_embedded};
use readit_core::document::Document;
use readit_core::object::{Dictionary, Name, Object, Stream};

use super::Letter;
use super::names::usual_name;
use super::program::{FontProgram, GlyphId};
use super::simple::stretch;
use crate::dict::{entry, number, number_array, sub_dictionary};
use crate::geometry::Point;

/// How many ranges of widths to try for a CID: some files overlap a few.
const MAX_OVERLAP: usize = 16;

/// How many bytes a CMap takes for each one of its file, at most and about.
const CMAP_GROWTH: usize = 8;

/// A CMap, and how much memory it takes.
pub(crate) struct SizedCMap {
    map: CMap,
    pub(super) size: usize,
}

impl SizedCMap {
    fn new(map: CMap, file_size: usize) -> Self {
        Self {
            map,
            size: file_size * CMAP_GROWTH,
        }
    }
}

impl Deref for SizedCMap {
    type Target = CMap;

    fn deref(&self) -> &CMap {
        &self.map
    }
}

pub(crate) struct CompositeFont {
    cmap: SizedCMap,
    glyphs: Glyphs,
    widths: Metrics<1>,
    default_width: f64,
    /// Only for vertical text.
    vertical: Option<Vertical>,
}

/// How a CID leads to a glyph.
enum Glyphs {
    /// The font file knows its CIDs.
    Own,
    /// The CID is the number of the glyph.
    Same,
    /// `/CIDToGIDMap`: two bytes for each CID.
    Mapped(Vec<u8>),
    /// The font is another one: by character.
    Characters(Box<Characters>),
}

/// What is known of the characters of a font.
pub(crate) struct Characters {
    /// `/ToUnicode`.
    by_code: Option<SizedCMap>,
    by_cid: Option<SizedCMap>,
    /// The codes are the characters.
    are_codes: bool,
    /// The CIDs are the glyphs of a TrueType font.
    are_glyphs: bool,
}

/// The space from one letter to the next one below, and from the origin of a
/// letter to the top center.
struct Vertical {
    metrics: Metrics<3>,
    default_top: f64,
    default_advance: f64,
}

impl CompositeFont {
    /// `dict` is the font and `descendant` the one with its glyphs.
    pub(crate) fn read(
        doc: &Document,
        dict: &Dictionary,
        descendant: &Dictionary,
        program: &dyn FontProgram,
        embedded: bool,
    ) -> Option<Self> {
        let cmap = read_cmap(doc, dict, "Encoding")?;
        let is_vertical = cmap.metadata().writing_mode == Some(WritingMode::Vertical);
        let glyphs = if embedded {
            Glyphs::read(doc, descendant, program)
        } else {
            Glyphs::Characters(Box::new(Characters::read(doc, dict, descendant)))
        };
        Some(Self {
            cmap,
            glyphs,
            widths: Metrics::read(doc, &entry(doc, descendant, "W")),
            default_width: number(&entry(doc, descendant, "DW")).unwrap_or(1000.0),
            vertical: is_vertical.then(|| Vertical::read(doc, descendant)),
        })
    }

    pub(crate) fn is_vertical(&self) -> bool {
        self.vertical.is_some()
    }

    /// The bytes it takes, about, apart from what every font has.
    pub(super) fn size(&self) -> usize {
        let glyphs = match &self.glyphs {
            Glyphs::Own | Glyphs::Same => 0,
            Glyphs::Mapped(map) => map.len(),
            Glyphs::Characters(characters) => characters.size(),
        };
        let vertical = self.vertical.as_ref();
        let vertical = vertical.map_or(0, |vertical| vertical.metrics.size());
        self.cmap.size + glyphs + self.widths.size() + vertical
    }

    /// The first letter of `text`, which is not empty, and its bytes.
    pub(crate) fn letter(&self, text: &[u8], program: &dyn FontProgram) -> (Letter, usize) {
        let (code, length) = self.code(text);
        let cid = self.cmap.lookup_cid_code(code, length as u8).unwrap_or(0);
        let glyph = self.glyphs.get(code, cid, program);
        let width = self.widths.get(cid).map_or(self.default_width, |[w]| w) / 1000.0;
        let (advance, origin) = match &self.vertical {
            Some(vertical) => vertical.get(cid, width),
            None => (width, Point::new(0.0, 0.0)),
        };
        let replaced = matches!(self.glyphs, Glyphs::Characters(_));
        let own = glyph
            .filter(|_| replaced)
            .map(|glyph| program.advance(glyph));
        let letter = Letter {
            glyph,
            advance,
            origin,
            stretch: own.map_or(1.0, |own| stretch(width, own)),
            is_space: length == 1 && code == u32::from(b' '),
        };
        (letter, length)
    }

    /// The code at the start of `text` and its length, by the ranges of codes
    /// that the CMap has. A code in none is as long as the shortest ones.
    fn code(&self, text: &[u8]) -> (u32, usize) {
        let maps = || std::iter::successors(Some(&*self.cmap), |cmap| cmap.base());
        let ranges = || maps().flat_map(|cmap| cmap.codespace_ranges());
        let code = |length: usize| {
            let bytes = text.iter().take(length);
            bytes.fold(0, |code, byte| code << 8 | u32::from(*byte))
        };
        let fits = |length: usize| {
            let code = code(length).to_be_bytes();
            ranges().any(|range| {
                let (low, high) = (range.low().to_be_bytes(), range.high().to_be_bytes());
                usize::from(range.byte_len()) == length
                    && (0..4).all(|i| (low[i]..=high[i]).contains(&code[i]))
            })
        };
        let known = (1..=text.len().min(4)).find(|length| fits(*length));
        let shortest = ranges().map(|range| usize::from(range.byte_len())).min();
        let length = known.or(shortest).unwrap_or(2).clamp(1, text.len());
        (code(length), length)
    }
}

/// The CMap under `key`: one with a name, or one in the file.
pub(super) fn read_cmap(doc: &Document, dict: &Dictionary, key: &str) -> Option<SizedCMap> {
    if let Object::Name(name) = entry(doc, dict, key) {
        return named_cmap(CMapName::from_bytes(name.as_bytes()));
    }
    cmap_in_file(doc, &doc.stream(dict.get(key)?).ok()??)
}

fn cmap_in_file(doc: &Document, stream: &Stream) -> Option<SizedCMap> {
    let data = doc.decode_stream(stream).ok()?;
    let base = match entry(doc, &stream.dict, "UseCMap") {
        Object::Name(name) => named_cmap(CMapName::from_bytes(name.as_bytes())),
        _ => None,
    };
    let base_size = base.as_ref().map_or(0, |base| base.size);
    let map = match base {
        Some(base) => CMap::parse_with_base(&data, base.map),
        None => CMap::parse(&data, load_embedded),
    };
    let mut codes = SizedCMap::new(map?, data.len());
    codes.size += base_size;
    Some(codes)
}

fn named_cmap(name: CMapName<'_>) -> Option<SizedCMap> {
    match name.to_bytes() {
        b"Identity-H" => Some(SizedCMap::new(CMap::identity_h(), 0)),
        b"Identity-V" => Some(SizedCMap::new(CMap::identity_v(), 0)),
        _ => {
            let file = load_embedded(name)?;
            Some(SizedCMap::new(
                CMap::parse(file, load_embedded)?,
                file.len(),
            ))
        }
    }
}

/// The characters of the CIDs, if they are of one of Adobe's collections.
fn collection(doc: &Document, descendant: &Dictionary) -> Option<SizedCMap> {
    let info = sub_dictionary(doc, descendant, "CIDSystemInfo");
    let text = |key| match entry(doc, &info, key) {
        Object::String(text) => text.as_bytes().to_vec(),
        _ => Vec::new(),
    };
    let family = CidFamily::from_registry_ordering(&text("Registry"), &text("Ordering"));
    named_cmap(family.ucs2_cmap()?)
}

impl Glyphs {
    fn read(doc: &Document, descendant: &Dictionary, program: &dyn FontProgram) -> Self {
        let map = descendant.get("CIDToGIDMap");
        let map = map.and_then(|map| doc.stream(map).ok()?);
        if let Some(map) = map.and_then(|map| doc.decode_stream(&map).ok()) {
            Glyphs::Mapped(map)
        } else if program.has_cids() {
            Glyphs::Own
        } else {
            Glyphs::Same
        }
    }

    fn get(&self, code: u32, cid: u32, program: &dyn FontProgram) -> Option<GlyphId> {
        match self {
            Glyphs::Own => program.by_cid(cid),
            Glyphs::Same => Some(GlyphId(cid)),
            Glyphs::Mapped(map) => mapped_glyph(map, cid),
            Glyphs::Characters(characters) => match characters.get(code, cid) {
                Some(character) => program.by_char(character),
                None if characters.are_glyphs => program.by_name(usual_name(cid)?),
                None => None,
            },
        }
    }
}

fn mapped_glyph(map: &[u8], cid: u32) -> Option<GlyphId> {
    let start = usize::try_from(cid).ok()?.checked_mul(2)?;
    let glyph = map.get(start..)?.first_chunk()?;
    Some(GlyphId(u16::from_be_bytes(*glyph).into()))
}

impl Characters {
    pub(super) fn read(doc: &Document, dict: &Dictionary, descendant: &Dictionary) -> Self {
        let by_cid = collection(doc, descendant);
        let is_name = |dict, key, name: &str| matches!(entry(doc, dict, key), Object::Name(found) if found == Name::from(name));
        Self {
            by_code: read_cmap(doc, dict, "ToUnicode"),
            are_codes: is_name(dict, "ToUnicode", "Identity-H"),
            are_glyphs: by_cid.is_none() && is_name(descendant, "Subtype", "CIDFontType2"),
            by_cid,
        }
    }

    pub(super) fn size(&self) -> usize {
        let maps = [&self.by_code, &self.by_cid];
        maps.into_iter().flatten().map(|map| map.size).sum()
    }

    pub(super) fn text(&self, code: u32, cid: u32) -> Option<BfString> {
        if self.are_codes {
            return char::from_u32(code).map(BfString::Char);
        }
        let find = |map: &Option<SizedCMap>, code| map.as_ref()?.lookup_bf_string(code);
        find(&self.by_code, code).or_else(|| find(&self.by_cid, cid))
    }

    fn get(&self, code: u32, cid: u32) -> Option<char> {
        match self.text(code, cid)? {
            BfString::Char(character) => Some(character),
            BfString::String(text) => text.chars().next(),
        }
    }
}

impl Vertical {
    fn read(doc: &Document, descendant: &Dictionary) -> Self {
        let default = number_array(doc, &entry(doc, descendant, "DW2"));
        let (default_top, default_advance) = match default.as_deref() {
            Some([top, advance]) => (*top, *advance),
            _ => (880.0, -1000.0),
        };
        Self {
            metrics: Metrics::read(doc, &entry(doc, descendant, "W2")),
            default_top,
            default_advance,
        }
    }

    /// The advance of a letter `width` wide, and where its top center is.
    fn get(&self, cid: u32, width: f64) -> (f64, Point) {
        match self.metrics.get(cid) {
            Some([advance, x, y]) => (advance / 1000.0, Point::new(x / 1000.0, y / 1000.0)),
            None => (
                self.default_advance / 1000.0,
                Point::new(width / 2.0, self.default_top / 1000.0),
            ),
        }
    }
}

/// `N` numbers for each CID, as in `/W` and `/W2`: `first [numbers...]` for
/// consecutive CIDs, or `first last numbers` for all of them alike.
struct Metrics<const N: usize> {
    /// By the first CID.
    ranges: BTreeMap<u32, Range<N>>,
}

enum Range<const N: usize> {
    Each(Vec<[f64; N]>),
    /// The last CID, and the numbers of all.
    Alike(u32, [f64; N]),
}

impl<const N: usize> Metrics<N> {
    fn read(doc: &Document, object: &Object) -> Self {
        let mut ranges = BTreeMap::new();
        let items = match object {
            Object::Array(items) => items.as_slice(),
            _ => &[],
        };
        let mut items = items
            .iter()
            .map(|item| doc.resolve(item).unwrap_or(Object::Null));
        while let Some((first, range)) = next_range(doc, &mut items) {
            ranges.insert(first, range);
        }
        Self { ranges }
    }

    /// The bytes they take, about.
    fn size(&self) -> usize {
        let each = self.ranges.values().map(|range| match range {
            Range::Each(values) => size_of_val(&**values),
            Range::Alike(..) => 0,
        });
        self.ranges.len() * 2 * size_of::<Range<N>>() + each.sum::<usize>()
    }

    fn get(&self, cid: u32) -> Option<[f64; N]> {
        let find = |(first, range): (&u32, &Range<N>)| match range {
            Range::Each(values) => values.get(usize::try_from(cid - first).ok()?).copied(),
            Range::Alike(last, values) => (cid <= *last).then_some(*values),
        };
        let before = self.ranges.range(..=cid).rev();
        before.take(MAX_OVERLAP).find_map(find)
    }
}

fn next_range<const N: usize>(
    doc: &Document,
    items: &mut impl Iterator<Item = Object>,
) -> Option<(u32, Range<N>)> {
    let first = cid(&items.next()?)?;
    let second = items.next()?;
    if let Object::Array(_) = second {
        let numbers = number_array(doc, &second)?;
        return Some((first, Range::Each(numbers.as_chunks().0.to_vec())));
    }
    let values: Option<Vec<f64>> = items.take(N).map(|item| number(&item)).collect();
    let values = values?.try_into().ok()?;
    Some((first, Range::Alike(cid(&second)?, values)))
}

fn cid(object: &Object) -> Option<u32> {
    // Some files write them with decimals.
    let number = number(object)?;
    (0.0..=f64::from(u16::MAX))
        .contains(&number)
        .then_some(number as u32)
}
