//! Cross-reference table: where each indirect object lives (ISO 32000-2 §7.5.4).

use std::collections::{HashMap, HashSet};

use crate::error::{Error, ErrorKind, Result};
use crate::filter;
use crate::lexer::{Lexer, Token};
use crate::object::{Dictionary, IndirectValue, Name, Object, ObjectId, Stream};
use crate::parser::{Parser, parse_indirect};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum XrefEntry {
    Free,
    InUse {
        offset: usize,
        generation: u16,
    },
    /// Object `index` of the object stream whose object number is `stream`
    /// (PDF 1.5+); its generation is always 0.
    Compressed {
        stream: u32,
        index: u32,
    },
}

/// Every xref section of the file merged, newest first, plus the newest trailer.
#[derive(Debug, Default)]
pub(crate) struct Xref {
    entries: HashMap<u32, XrefEntry>,
    trailer: Dictionary,
}

impl Xref {
    pub(crate) fn new(entries: HashMap<u32, XrefEntry>, trailer: Dictionary) -> Self {
        Self { entries, trailer }
    }

    pub(crate) fn get(&self, number: u32) -> Option<XrefEntry> {
        self.entries.get(&number).copied()
    }

    /// Every object, in no order.
    pub(crate) fn ids(&self) -> impl Iterator<Item = ObjectId> {
        self.entries.iter().filter_map(|(number, entry)| {
            let generation = match entry {
                XrefEntry::Free => return None,
                XrefEntry::InUse { generation, .. } => *generation,
                XrefEntry::Compressed { .. } => 0,
            };
            Some(ObjectId::new(*number, generation))
        })
    }

    pub(crate) fn trailer(&self) -> &Dictionary {
        &self.trailer
    }
}

/// Reads `startxref` and follows the chain of xref sections through `/Prev`.
pub(crate) fn load_xref(bytes: &[u8]) -> Result<Xref> {
    let mut chain = Chain {
        bytes,
        visited: HashSet::new(),
        entries: HashMap::new(),
    };
    let mut next = Some(start_xref(bytes)?);
    let mut newest_trailer: Option<Dictionary> = None;
    while let Some(offset) = next {
        let trailer = chain.load(offset)?;
        next = offset_entry(&trailer, "Prev", offset)?;
        match &mut newest_trailer {
            Some(newest) => complete_trailer(newest, &trailer),
            None => newest_trailer = Some(trailer),
        }
    }
    Ok(Xref {
        entries: chain.entries,
        trailer: newest_trailer.unwrap_or_default(),
    })
}

/// Trailer entries about the whole document. An update must repeat them,
/// but real files forget to.
const DOCUMENT_ENTRIES: [&str; 4] = ["Root", "Info", "Encrypt", "ID"];

/// Gives `newest` the document entries it lacks, from the `older` trailer.
pub(crate) fn complete_trailer(newest: &mut Dictionary, older: &Dictionary) {
    for key in DOCUMENT_ENTRIES {
        if let (None, Some(value)) = (newest.get(key), older.get(key)) {
            newest.insert(Name::from(key), value.clone());
        }
    }
}

/// The xref sections read so far, newest first, and where they were.
struct Chain<'a> {
    bytes: &'a [u8],
    visited: HashSet<usize>,
    entries: HashMap<u32, XrefEntry>,
}

impl Chain<'_> {
    /// Adds the section at `offset` under the newer ones; returns its trailer.
    fn load(&mut self, offset: usize) -> Result<Dictionary> {
        let section = self.read(offset)?;
        // A hybrid file's classic table calls the objects of its object
        // streams free; the stream /XRefStm points to has their real entries.
        if let Some(hidden) = offset_entry(&section.trailer, "XRefStm", offset)? {
            let hidden = self.read(hidden)?;
            self.merge(hidden.entries);
        }
        self.merge(section.entries);
        Ok(section.trailer)
    }

    /// The section at `offset`, unless the chain has been there before.
    fn read(&mut self, offset: usize) -> Result<Section> {
        if !self.visited.insert(offset) {
            return Err(Error::new(offset, ErrorKind::XrefLoop));
        }
        read_section(self.bytes, offset)
    }

    /// Adds `entries` for the objects no newer section has described.
    fn merge(&mut self, entries: Vec<(u32, XrefEntry)>) {
        for (number, entry) in entries {
            self.entries.entry(number).or_insert(entry);
        }
    }
}

/// The offset written after the last `startxref` keyword of the file.
pub(crate) fn start_xref(bytes: &[u8]) -> Result<usize> {
    const KEYWORD: &[u8] = b"startxref";
    let missing = || Error::new(bytes.len(), ErrorKind::MissingStartXref);
    let keyword = bytes
        .windows(KEYWORD.len())
        .rposition(|w| w == KEYWORD)
        .ok_or_else(missing)?;
    let mut lexer = Lexer::new(bytes, keyword + KEYWORD.len());
    match lexer.next_token() {
        Ok(Some(Token::Integer(n))) => usize::try_from(n).map_err(|_| missing()),
        _ => Err(missing()),
    }
}

/// Whether there is a classic table at `offset`, and not a stream.
pub(crate) fn is_table(bytes: &[u8], offset: usize) -> bool {
    let token = Lexer::new(bytes, offset).next_token();
    matches!(token, Ok(Some(Token::Keyword(b"xref"))))
}

/// One `xref ... trailer << >>` section, as written in the file.
struct Section {
    entries: Vec<(u32, XrefEntry)>,
    trailer: Dictionary,
}

/// A classic `xref` table or, since PDF 1.5, a cross-reference stream.
fn read_section(bytes: &[u8], offset: usize) -> Result<Section> {
    let mut lexer = Lexer::new(bytes, offset);
    match lexer.next_token() {
        Ok(Some(Token::Keyword(b"xref"))) => read_table(bytes, lexer),
        Ok(Some(Token::Integer(_))) => read_xref_stream(bytes, offset),
        _ => Err(Error::new(offset, ErrorKind::InvalidXref)),
    }
}

/// The rows of a classic table, from just after its `xref` keyword.
fn read_table(bytes: &[u8], mut lexer: Lexer<'_>) -> Result<Section> {
    let entries = table_rows(bytes, &mut lexer)?;
    let trailer = trailer_dictionary(bytes, lexer.pos())?;
    Ok(Section { entries, trailer })
}

/// The subsections of a classic table, up to its `trailer` keyword.
fn table_rows(bytes: &[u8], lexer: &mut Lexer<'_>) -> Result<Vec<(u32, XrefEntry)>> {
    let mut entries = Vec::new();
    loop {
        let start = lexer.pos();
        match lexer.next_token() {
            Ok(Some(Token::Keyword(b"trailer"))) => return Ok(entries),
            Ok(Some(Token::Integer(first))) => {
                let count = expect_integer(lexer)?;
                // Some programs count from 1 by mistake.
                let is_shifted = first == 1 && is_object_0(bytes, lexer.pos());
                let first = if is_shifted { 0 } else { first };
                read_subsection(lexer, first, count, &mut entries)?;
            }
            _ => return Err(Error::new(start, ErrorKind::InvalidXref)),
        }
    }
}

/// The dictionary after `trailer`, at `pos`.
fn trailer_dictionary(bytes: &[u8], pos: usize) -> Result<Dictionary> {
    match Parser::new(bytes, pos).object()? {
        Object::Dictionary(dict) => Ok(dict),
        _ => Err(Error::new(pos, ErrorKind::InvalidXref)),
    }
}

/// Widest field a cross-reference stream row may have: 8 bytes, a `u64`.
const MAX_FIELD_WIDTH: usize = 8;

/// A cross-reference stream (ISO 32000-2 §7.5.8): binary rows described by
/// `/W` and `/Index`, its dictionary doubling as the trailer.
fn read_xref_stream(bytes: &[u8], offset: usize) -> Result<Section> {
    let invalid = || Error::new(offset, ErrorKind::InvalidXref);
    let stream = xref_stream_at(bytes, offset).ok_or_else(invalid)?;
    let widths = field_widths(&stream.dict).ok_or_else(invalid)?;
    let subsections = subsections(&stream.dict).ok_or_else(invalid)?;
    let data = filter::decode_stream(&stream, &|entry| Ok(entry.clone()))?;
    let entries = stream_rows(&data, &subsections, widths).ok_or_else(invalid)?;
    Ok(Section {
        entries,
        trailer: stream.dict,
    })
}

/// The indirect object at `offset`, if it is a stream with `/Type /XRef`.
fn xref_stream_at(bytes: &[u8], offset: usize) -> Option<Stream> {
    match parse_indirect(bytes, offset) {
        Ok((_, IndirectValue::Stream(stream))) if stream.dict.has_type("XRef") => Some(stream),
        _ => None,
    }
}

/// The entries of the decoded rows `data`. The rows `subsections` need are
/// counted before anything is allocated, so a hostile `/Index` cannot ask
/// for more than the data holds.
fn stream_rows(
    data: &[u8],
    subsections: &[(u32, usize)],
    widths: [usize; 3],
) -> Option<Vec<(u32, XrefEntry)>> {
    let row_len: usize = widths.iter().sum();
    let total = subsections
        .iter()
        .try_fold(0usize, |total, (_, count)| total.checked_add(*count))?;
    total
        .checked_mul(row_len)
        .filter(|len| *len <= data.len())?;
    let mut rows = data.chunks_exact(row_len);
    let mut entries = Vec::with_capacity(total);
    for &(first, count) in subsections {
        for (number, row) in (first..).zip(rows.by_ref().take(count)) {
            entries.push((number, stream_entry(row, widths)?));
        }
    }
    Some(entries)
}

/// `/W`: the byte widths of the three fields of a row, not all zero.
fn field_widths(dict: &Dictionary) -> Option<[usize; 3]> {
    let Some(Object::Array(items)) = dict.get("W") else {
        return None;
    };
    let widths: Vec<usize> = items
        .iter()
        .map(|item| match item {
            Object::Integer(w) => usize::try_from(*w).ok().filter(|w| *w <= MAX_FIELD_WIDTH),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let widths: [usize; 3] = widths.try_into().ok()?;
    (widths.iter().sum::<usize>() > 0).then_some(widths)
}

/// `/Index` as (first object, count) pairs, or `[0 /Size]` without it.
fn subsections(dict: &Dictionary) -> Option<Vec<(u32, usize)>> {
    let numbers = index_numbers(dict)?;
    let (pairs, rest) = numbers.as_chunks();
    if !rest.is_empty() {
        return None;
    }
    pairs.iter().map(subsection).collect()
}

/// The integers of `/Index`, or `0 /Size` when it is missing.
fn index_numbers(dict: &Dictionary) -> Option<Vec<i64>> {
    match (dict.get("Index"), dict.get("Size")) {
        (Some(Object::Array(items)), _) => items
            .iter()
            .map(|item| match item {
                Object::Integer(n) => Some(*n),
                _ => None,
            })
            .collect(),
        (None, Some(Object::Integer(size))) => Some(vec![0, *size]),
        _ => None,
    }
}

/// One `first count` pair, whose objects must all have `u32` numbers.
fn subsection(pair: &[i64; 2]) -> Option<(u32, usize)> {
    let first = u32::try_from(pair[0]).ok()?;
    let count = u32::try_from(pair[1]).ok()?;
    first.checked_add(count)?;
    Some((first, usize::try_from(count).ok()?))
}

/// One row: type (1 when `/W` gives it no bytes), then two fields.
fn stream_entry(row: &[u8], widths: [usize; 3]) -> Option<XrefEntry> {
    let (kind, rest) = row.split_at(widths[0]);
    let (second, third) = rest.split_at(widths[1]);
    let kind = if widths[0] == 0 { 1 } else { big_endian(kind) };
    let (second, third) = (big_endian(second), big_endian(third));
    Some(match kind {
        1 => XrefEntry::InUse {
            offset: usize::try_from(second).ok()?,
            generation: u16::try_from(third).ok()?,
        },
        2 => XrefEntry::Compressed {
            stream: u32::try_from(second).ok()?,
            index: u32::try_from(third).ok()?,
        },
        // Type 0 is a free object; any other type reads as null: free too.
        _ => XrefEntry::Free,
    })
}

/// A field of at most `MAX_FIELD_WIDTH` bytes, most significant first.
fn big_endian(bytes: &[u8]) -> u64 {
    let mut padded = [0; MAX_FIELD_WIDTH];
    padded[MAX_FIELD_WIDTH - bytes.len()..].copy_from_slice(bytes);
    u64::from_be_bytes(padded)
}

/// `count` rows of `offset generation n|f`, numbered from `first`.
fn read_subsection(
    lexer: &mut Lexer<'_>,
    first: i64,
    count: i64,
    entries: &mut Vec<(u32, XrefEntry)>,
) -> Result<()> {
    for i in 0..count {
        let start = lexer.pos();
        let number = first
            .checked_add(i)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| Error::new(start, ErrorKind::InvalidXref))?;
        entries.push((number, table_row(lexer)?));
    }
    Ok(())
}

/// One row of a classic table: `offset generation n` or `... f`.
/// Whether the row at `pos` is `0 65535 f`, the one of object 0.
fn is_object_0(bytes: &[u8], pos: usize) -> bool {
    let mut lexer = Lexer::new(bytes, pos);
    let mut next = || lexer.next_token().ok().flatten();
    [next(), next(), next()]
        == [
            Some(Token::Integer(0)),
            Some(Token::Integer(65535)),
            Some(Token::Keyword(b"f")),
        ]
}

fn table_row(lexer: &mut Lexer<'_>) -> Result<XrefEntry> {
    let start = lexer.pos();
    let invalid = || Error::new(start, ErrorKind::InvalidXref);
    let offset = expect_integer(lexer)?;
    let generation = expect_integer(lexer)?;
    match lexer.next_token() {
        Ok(Some(Token::Keyword(b"n"))) => Ok(XrefEntry::InUse {
            offset: usize::try_from(offset).map_err(|_| invalid())?,
            generation: u16::try_from(generation).map_err(|_| invalid())?,
        }),
        // Nothing uses the numbers of a free row, and many files write a
        // generation of 65536, which is out of range.
        Ok(Some(Token::Keyword(b"f"))) => Ok(XrefEntry::Free),
        _ => Err(invalid()),
    }
}

fn expect_integer(lexer: &mut Lexer<'_>) -> Result<i64> {
    let start = lexer.pos();
    match lexer.next_token() {
        Ok(Some(Token::Integer(n))) => Ok(n),
        _ => Err(Error::new(start, ErrorKind::InvalidXref)),
    }
}

/// The offset in `key` of a trailer (`/Prev`, `/XRefStm`), if it has one.
/// Some files write 0, where the header is, to say there is none.
fn offset_entry(trailer: &Dictionary, key: &str, section: usize) -> Result<Option<usize>> {
    match trailer.get(key) {
        None | Some(Object::Integer(0)) => Ok(None),
        Some(Object::Integer(n)) => usize::try_from(*n)
            .map(Some)
            .map_err(|_| Error::new(section, ErrorKind::InvalidXref)),
        Some(_) => Err(Error::new(section, ErrorKind::InvalidXref)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_pdf::{modern_pdf, offset_of, pdf, pdf_with_trailer, raw_xref_stream, update};

    fn kind(bytes: &[u8]) -> ErrorKind {
        load_xref(bytes).expect_err("should fail").kind
    }

    #[test]
    fn classic_table_maps_objects_to_offsets() {
        let bytes = pdf(&["<< /Type /Catalog >>", "(two)"]);
        let xref = load_xref(&bytes).expect("should load");
        assert_eq!(xref.get(0), Some(XrefEntry::Free));
        assert_eq!(
            xref.get(2),
            Some(XrefEntry::InUse {
                offset: offset_of(&bytes, b"2 0 obj"),
                generation: 0
            })
        );
        assert_eq!(xref.get(3), None);
        assert_eq!(
            xref.trailer().get("Root"),
            Some(&Object::Reference(ObjectId::new(1, 0)))
        );
    }

    #[test]
    fn a_table_that_counts_from_1_by_mistake_is_understood() {
        let rows = "0000000000 65535 f \n0000000009 00000 n \n";
        let load = |section: String| load_xref(&only_section(&section)).expect("should load");
        let xref = load(format!("xref\n1 2\n{rows}trailer\n<< >>"));
        assert_eq!(xref.get(1), in_use(9));
        assert_eq!(xref.get(2), None);
        // Object 1 may really be free.
        let xref = load("xref\n1 1\n0000000000 00001 f \ntrailer\n<< >>".into());
        assert_eq!(xref.get(1), Some(XrefEntry::Free));
    }

    #[test]
    fn incremental_update_overrides_older_entries() {
        let base = pdf(&["<< /Type /Catalog >>", "(old)"]);
        let old_catalog = offset_of(&base, b"1 0 obj");
        let bytes = update(base, &[(2, "(new)")]);
        let xref = load_xref(&bytes).expect("should load");
        let new_offset = offset_of(&bytes, b"2 0 obj");
        assert_eq!(
            xref.get(2),
            Some(XrefEntry::InUse {
                offset: new_offset,
                generation: 0
            })
        );
        assert_eq!(
            xref.get(1),
            Some(XrefEntry::InUse {
                offset: old_catalog,
                generation: 0
            })
        );
        assert!(xref.trailer().get("Prev").is_some(), "newest trailer wins");
    }

    #[test]
    fn missing_or_broken_startxref_is_rejected() {
        assert_eq!(kind(b"%PDF-1.7\nno xref here"), ErrorKind::MissingStartXref);
        assert_eq!(
            kind(b"%PDF-1.7\nstartxref\n3\n%%EOF"),
            ErrorKind::InvalidXref
        );
        assert_eq!(
            kind(b"%PDF-1.7\nstartxref\n99999\n%%EOF"),
            ErrorKind::InvalidXref
        );
    }

    /// A file whose only xref section, at offset 0, is `section`.
    fn only_section(section: &str) -> Vec<u8> {
        format!("{section}\nstartxref\n0\n%%EOF").into_bytes()
    }

    #[test]
    fn malformed_sections_are_rejected() {
        let row = "0 1\n0000000000 65535 f";
        let cases = [
            (
                "no subsection header",
                "xref\nfoo\ntrailer\n<< >>".to_string(),
            ),
            (
                "trailer is not a dictionary",
                "xref\ntrailer\n[ ]".to_string(),
            ),
            (
                "row keyword is not n or f",
                "xref\n0 1\n0000000000 65535 x\ntrailer\n<< >>".to_string(),
            ),
            (
                "row offset is not a number",
                "xref\n0 1\nabc 65535 f\ntrailer\n<< >>".to_string(),
            ),
            (
                "subsection starts at object -1",
                "xref\n-1 1\n0000000000 65535 f\ntrailer\n<< >>".to_string(),
            ),
            (
                "generation does not fit",
                "xref\n0 1\n0000000000 65536 n\ntrailer\n<< >>".to_string(),
            ),
            (
                "negative /Prev",
                format!("xref\n{row}\ntrailer\n<< /Prev -5 >>"),
            ),
            (
                "/Prev is not a number",
                format!("xref\n{row}\ntrailer\n<< /Prev /Foo >>"),
            ),
        ];
        for (why, section) in cases {
            assert_eq!(
                kind(&only_section(&section)),
                ErrorKind::InvalidXref,
                "{why}"
            );
        }
    }

    #[test]
    fn startxref_without_a_number_is_missing() {
        assert_eq!(
            kind(b"%PDF-1.7\nstartxref\nfoo\n%%EOF"),
            ErrorKind::MissingStartXref
        );
        assert_eq!(
            kind(b"%PDF-1.7\nstartxref\n-1\n%%EOF"),
            ErrorKind::MissingStartXref
        );
    }

    #[test]
    fn prev_chain_that_loops_is_rejected() {
        let bytes = b"\nxref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size 1 /Prev 1 >>\nstartxref\n1\n%%EOF";
        assert_eq!(kind(bytes), ErrorKind::XrefLoop);
    }

    #[test]
    fn the_numbers_of_a_free_row_do_not_matter() {
        let section = "xref\n0 2\n0000000000 65536 f \n-1 -1 f\ntrailer\n<< >>";
        let xref = load_xref(&only_section(section)).expect("should load");
        assert_eq!(xref.get(0), Some(XrefEntry::Free));
        assert_eq!(xref.get(1), Some(XrefEntry::Free));
    }

    #[test]
    fn prev_0_means_there_is_no_older_section() {
        let bytes = pdf_with_trailer(&["(one)"], "/Prev 0");
        let xref = load_xref(&bytes).expect("should load");
        assert_eq!(xref.get(1), in_use(offset_of(&bytes, b"1 0 obj")));
    }

    fn in_use(offset: usize) -> Option<XrefEntry> {
        Some(XrefEntry::InUse {
            offset,
            generation: 0,
        })
    }

    #[test]
    fn xref_stream_maps_direct_and_compressed_objects() {
        let bytes = modern_pdf(&["<< /Type /Catalog >>"], &["(a)", "(b)"]);
        let xref = load_xref(&bytes).expect("should load");
        assert_eq!(xref.get(0), Some(XrefEntry::Free));
        assert_eq!(xref.get(1), in_use(offset_of(&bytes, b"1 0 obj")));
        assert_eq!(
            xref.get(2),
            Some(XrefEntry::Compressed {
                stream: 4,
                index: 0
            })
        );
        assert_eq!(
            xref.get(3),
            Some(XrefEntry::Compressed {
                stream: 4,
                index: 1
            })
        );
        assert_eq!(xref.get(4), in_use(offset_of(&bytes, b"4 0 obj")));
        assert_eq!(xref.get(5), in_use(offset_of(&bytes, b"5 0 obj")));
        assert_eq!(xref.get(6), None);
        assert_eq!(
            xref.trailer().get("Root"),
            Some(&Object::Reference(ObjectId::new(1, 0)))
        );
    }

    #[test]
    fn xref_stream_rows_follow_w_and_index() {
        let rows = [1, 0, 9, 3, 0, 0, 0, 0, 2, 0, 7, 1];
        let xref = load_xref(&raw_xref_stream("/W [1 2 1] /Index [5 1 9 2]", &rows)).expect("load");
        assert_eq!(
            xref.get(5),
            Some(XrefEntry::InUse {
                offset: 9,
                generation: 3
            })
        );
        assert_eq!(xref.get(9), Some(XrefEntry::Free));
        assert_eq!(
            xref.get(10),
            Some(XrefEntry::Compressed {
                stream: 7,
                index: 1
            })
        );
        assert_eq!(xref.get(0), None);
    }

    #[test]
    fn xref_stream_defaults_type_one_and_index_from_size() {
        let xref = load_xref(&raw_xref_stream("/W [0 2 0] /Size 2", &[0, 9, 0, 20])).expect("load");
        assert_eq!(xref.get(0), in_use(9));
        assert_eq!(xref.get(1), in_use(20));
    }

    #[test]
    fn xref_stream_reads_unknown_types_as_free() {
        let xref = load_xref(&raw_xref_stream("/W [1 1 1] /Size 1", &[7, 5, 5])).expect("load");
        assert_eq!(xref.get(0), Some(XrefEntry::Free));
    }

    #[test]
    fn malformed_xref_streams_are_rejected() {
        let cases: [(&str, &[u8]); 12] = [
            ("/Size 1", &[1, 9, 0]),
            ("/W [1 1 1] /Size 1 /Type /ObjStm", &[1, 9, 0]),
            ("/W [1 1] /Size 1", &[1, 9, 0]),
            ("/W [1 9 1] /Size 1", &[0; 11]),
            ("/W [1 -1 1] /Size 1", &[1, 9, 0]),
            ("/W [0 0 0] /Size 1", &[]),
            ("/W [1 1 1] /Size 3", &[1, 9, 0]),
            ("/W [1 1 1]", &[1, 9, 0]),
            ("/W [1 1 1] /Index [0]", &[1, 9, 0]),
            ("/W [1 1 1] /Index [0 2147483648]", &[1, 9, 0]),
            ("/W [1 1 1] /Index [9223372036854775807 1]", &[1, 9, 0]),
            ("/W [1 1 3] /Size 1", &[1, 9, 1, 0, 0]),
        ];
        for (entries, rows) in cases {
            let bytes = raw_xref_stream(entries, rows);
            assert_eq!(kind(&bytes), ErrorKind::InvalidXref, "{entries}");
        }
    }

    #[test]
    fn something_else_at_startxref_is_rejected() {
        let bytes = b"%PDF-1.7\n1 0 obj\n(not a stream)\nendobj\nstartxref\n9\n%%EOF";
        assert_eq!(kind(bytes), ErrorKind::InvalidXref);
        let not_xref = b"%PDF-1.7\n1 0 obj\n<< /Type /ObjStm /Length 0 >>\nstream\n\nendstream\nendobj\nstartxref\n9\n%%EOF";
        assert_eq!(kind(not_xref), ErrorKind::InvalidXref);
    }

    /// A hybrid file: object 2 at offset 9, which its classic table calls
    /// free and its `/XRefStm` (entries `xref_stm` in its trailer) lists.
    fn hybrid(xref_stm: impl Fn(usize, usize) -> String) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n2 0 obj\n(two)\nendobj\n".to_vec();
        let stream = out.len();
        out.extend_from_slice(
            b"9 0 obj\n<< /Type /XRef /W [1 2 1] /Index [2 1] /Length 4 >>\nstream\n",
        );
        out.extend_from_slice(&[1, 0, 9, 0]);
        out.extend_from_slice(b"\nendstream\nendobj\n");
        let table = out.len();
        out.extend_from_slice(b"xref\n0 3\n");
        for _ in 0..3 {
            out.extend_from_slice(b"0000000000 65535 f \n");
        }
        let trailer = format!(
            "trailer\n<< /Size 3 {} >>\nstartxref\n{table}\n%%EOF",
            xref_stm(stream, table)
        );
        out.extend_from_slice(trailer.as_bytes());
        out
    }

    #[test]
    fn hybrid_files_take_hidden_entries_from_xref_stm() {
        let xref = load_xref(&hybrid(|stream, _| format!("/XRefStm {stream}"))).expect("load");
        assert_eq!(xref.get(2), in_use(9));
        assert_eq!(xref.get(1), Some(XrefEntry::Free));
    }

    #[test]
    fn xref_stm_that_loops_or_is_malformed_is_rejected() {
        let looping = hybrid(|_, table| format!("/XRefStm {table}"));
        assert_eq!(kind(&looping), ErrorKind::XrefLoop);
        let not_a_number = hybrid(|_, _| "/XRefStm /Foo".to_string());
        assert_eq!(kind(&not_a_number), ErrorKind::InvalidXref);
    }
}
