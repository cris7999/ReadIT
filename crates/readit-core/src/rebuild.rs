//! Rebuilds the cross-reference table of a damaged file by looking for its
//! objects and trailers, as other readers do.
//!
//! Every step must stay linear in the size of the file, also for files made
//! to be slow: see [`Scan::parse`] and `decode_budget`.

use std::collections::HashMap;

use crate::encryption::Decryptor;
use crate::error::{ErrorKind, Result};
use crate::filter;
use crate::lexer::is_whitespace;
use crate::object::{Dictionary, IndirectValue, Name, Object, ObjectId, Stream};
use crate::object_stream::ObjectStream;
use crate::parser::Parser;
use crate::xref::{Xref, XrefEntry, complete_trailer};

const OBJ: &[u8] = b"obj";
const TRAILER: &[u8] = b"trailer";

/// How many times the size of the file may be read again after something
/// that could not be parsed.
const MAX_REREADS: usize = 4;

/// The table of the objects found in `bytes`. When an object is defined more
/// than once, the last definition that can be read wins, as in a file with
/// incremental updates. Without its `decryptor`, an encrypted file does not
/// tell which objects are inside others.
pub(crate) fn rebuild_xref(bytes: &[u8], decryptor: Option<&Decryptor>) -> Xref {
    let mut scan = Scan {
        bytes,
        decryptor,
        entries: HashMap::new(),
        trailer: Dictionary::new(),
        catalog: None,
        parse_budget: bytes.len().saturating_mul(MAX_REREADS),
        decode_budget: filter::MAX_DECODED,
    };
    let mut pos = 0;
    while let Some((at, keyword)) = next_keyword(bytes, pos) {
        let after = at + keyword.len();
        let read_to = match keyword {
            OBJ => scan.object(at),
            _ => scan.trailer(after),
        };
        pos = read_to.unwrap_or(after);
    }
    scan.finish()
}

/// The first `obj` or `trailer` from `pos` on, and where it is.
fn next_keyword(bytes: &[u8], pos: usize) -> Option<(usize, &'static [u8])> {
    (pos..bytes.len()).find_map(|at| {
        [OBJ, TRAILER]
            .into_iter()
            .find(|keyword| bytes[at..].starts_with(keyword))
            .map(|keyword| (at, keyword))
    })
}

/// Where the `N G ` just before the `obj` at `keyword` would start. What is
/// there must still be checked.
fn header_start(bytes: &[u8], keyword: usize) -> usize {
    let before = |end: usize, skipped: fn(u8) -> bool| {
        end - bytes[..end]
            .iter()
            .rev()
            .take_while(|b| skipped(**b))
            .count()
    };
    let is_digit = |b: u8| b.is_ascii_digit();
    let generation = before(before(keyword, is_whitespace), is_digit);
    before(before(generation, is_whitespace), is_digit)
}

struct Scan<'a> {
    bytes: &'a [u8],
    decryptor: Option<&'a Decryptor>,
    entries: HashMap<u32, XrefEntry>,
    /// The trailers found so far, merged; the last one wins.
    trailer: Dictionary,
    /// The last dictionary with `/Type /Catalog`.
    catalog: Option<ObjectId>,
    /// Bytes that failed attempts to parse may still read.
    parse_budget: usize,
    /// Bytes that object streams may still decode to, all together.
    decode_budget: usize,
}

impl Scan<'_> {
    /// Records the object whose `obj` is at `keyword`. Returns where it ends,
    /// so that nothing inside its strings or data is taken for an object, or
    /// `None` if it cannot be read.
    fn object(&mut self, keyword: usize) -> Option<usize> {
        let offset = header_start(self.bytes, keyword);
        let mut parser = Parser::new(self.bytes, offset);
        let id = parser.object_header().ok()?;
        let entry = XrefEntry::InUse {
            offset,
            generation: id.generation,
        };
        match self.parse(&mut parser, Parser::indirect_value) {
            Some(value) => {
                self.entries.insert(id.number, entry);
                self.examine(id, value);
                Some(parser.pos())
            }
            None => {
                self.entries.entry(id.number).or_insert(entry);
                None
            }
        }
    }

    /// Reads the trailer dictionary at `pos`; returns where it ends.
    fn trailer(&mut self, pos: usize) -> Option<usize> {
        let mut parser = Parser::new(self.bytes, pos);
        let Some(Object::Dictionary(trailer)) = self.parse(&mut parser, Parser::object) else {
            return None;
        };
        self.add_trailer(trailer);
        Some(parser.pos())
    }

    /// What `read` gives, or `None` if it fails. After a failure the scan
    /// goes back and reads the same bytes again, so all failures together
    /// may only read `parse_budget` bytes; past that, nothing is parsed.
    fn parse<'b, T>(
        &mut self,
        parser: &mut Parser<'b>,
        read: impl FnOnce(&mut Parser<'b>) -> Result<T>,
    ) -> Option<T> {
        if self.parse_budget == 0 {
            return None;
        }
        let start = parser.pos();
        let error = match read(parser) {
            Ok(value) => return Some(value),
            Err(error) => error,
        };
        let reached = match error.kind {
            // `endstream` was looked for up to the end.
            ErrorKind::UnterminatedStream => self.bytes.len(),
            _ => parser.pos(),
        };
        self.parse_budget = self.parse_budget.saturating_sub(reached - start);
        None
    }

    /// Takes from object `id` what helps to find other objects.
    fn examine(&mut self, id: ObjectId, value: IndirectValue) {
        let is_packed =
            matches!(&value, IndirectValue::Stream(stream) if stream.dict.has_type("ObjStm"));
        let value = match self.decryptor {
            Some(decryptor) if is_packed => decryptor.read(id, value),
            _ => value,
        };
        match value {
            IndirectValue::Stream(stream) => {
                if stream.dict.has_type("XRef") {
                    self.add_trailer(stream.dict);
                } else if stream.dict.has_type("ObjStm") {
                    self.unpack(id.number, &stream);
                }
            }
            IndirectValue::Object(Object::Dictionary(dict)) if dict.has_type("Catalog") => {
                self.catalog = Some(id);
            }
            _ => {}
        }
    }

    fn add_trailer(&mut self, mut trailer: Dictionary) {
        complete_trailer(&mut trailer, &self.trailer);
        self.trailer = trailer;
    }

    /// Records the objects packed in object stream `number`, if it can be
    /// decoded.
    fn unpack(&mut self, number: u32, stream: &Stream) {
        let direct = |object: &Object| Ok(object.clone());
        let Ok(objects) = filter::decode_within(stream, &direct, &mut self.decode_budget)
            .and_then(|data| ObjectStream::new(&stream.dict, data))
        else {
            return;
        };
        for (index, packed) in (0..).zip(objects.numbers()) {
            let entry = XrefEntry::Compressed {
                stream: number,
                index,
            };
            self.entries.insert(packed, entry);
        }
    }

    fn finish(mut self) -> Xref {
        let has_root = matches!(
            self.trailer.get("Root"),
            Some(Object::Reference(id)) if self.entries.contains_key(&id.number)
        );
        if let (false, Some(id)) = (has_root, self.catalog) {
            self.trailer
                .insert(Name::from("Root"), Object::Reference(id));
        }
        Xref::new(self.entries, self.trailer)
    }
}

#[cfg(test)]
mod tests {
    use crate::document::Document;
    use crate::error::ErrorKind;
    use crate::object::{IndirectValue, Object, ObjectId, PdfString};
    use crate::test_pdf::{modern_pdf, offset_of, pdf, pdf_with_trailer};

    const PAGE_TREE: [&str; 3] = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Rotate 90 >>",
    ];

    /// A one-page file whose object 4 is `fourth`.
    fn one_page(fourth: &str) -> Vec<u8> {
        let [catalog, pages, page] = PAGE_TREE;
        pdf_with_trailer(&[catalog, pages, page, fourth], "/Info 5 0 R")
    }

    /// `bytes` with its last `from` replaced by `to`.
    fn replaced(mut bytes: Vec<u8>, from: &[u8], to: &[u8]) -> Vec<u8> {
        let at = offset_of(&bytes, from);
        bytes.splice(at..at + from.len(), to.iter().copied());
        bytes
    }

    /// `bytes` up to its last `needle`.
    fn cut_at(mut bytes: Vec<u8>, needle: &[u8]) -> Vec<u8> {
        bytes.truncate(offset_of(&bytes, needle));
        bytes
    }

    fn open(bytes: Vec<u8>) -> Document {
        Document::from_bytes(bytes).expect("should open")
    }

    fn assert_one_page(doc: &Document) {
        let pages = doc.pages().expect("should have pages");
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].rotation.degrees(), 90);
    }

    fn string(doc: &Document, number: u32) -> Vec<u8> {
        match doc.get(ObjectId::new(number, 0)) {
            Ok(Some(IndirectValue::Object(Object::String(string)))) => string.as_bytes().to_vec(),
            other => panic!("object {number} should be a string, got {other:?}"),
        }
    }

    #[test]
    fn a_file_whose_xref_cannot_be_read_is_rebuilt() {
        let broken = [
            replaced(one_page("(x)"), b"startxref\n", b"startxref\n9"),
            replaced(one_page("(x)"), b"\nxref\n", b"\nxxxx\n"),
            cut_at(one_page("(x)"), b"startxref"),
        ];
        for bytes in broken {
            let doc = open(bytes);
            assert_one_page(&doc);
            assert_eq!(string(&doc, 4), b"x");
            assert!(doc.trailer().get("Info").is_some(), "keeps the trailer");
        }
    }

    #[test]
    fn without_a_usable_trailer_the_catalog_is_found_by_its_type() {
        let no_trailer = cut_at(one_page("(x)"), b"trailer");
        assert_one_page(&open(no_trailer));
        let dangling = replaced(one_page("(x)"), b"/Root 1", b"/Root 8");
        assert_one_page(&open(dangling));
    }

    #[test]
    fn an_xref_that_reads_but_misses_the_catalog_is_rebuilt() {
        let bytes = one_page("(x)");
        let row = format!("{:010} 00000 n", offset_of(&bytes, b"1 0 obj"));
        let bytes = replaced(bytes, row.as_bytes(), b"0000000000 00000 f");
        assert_one_page(&open(bytes));
    }

    #[test]
    fn one_wrong_offset_is_corrected_without_dropping_the_xref() {
        let bytes = one_page("(x)");
        let row = |bytes: &[u8], needle: &[u8]| format!("{:010}", offset_of(bytes, needle));
        let (page, fourth) = (row(&bytes, b"3 0 obj"), row(&bytes, b"4 0 obj"));
        let bytes = replaced(bytes, page.as_bytes(), b"0000000001");
        // Object 4 is free: only a rebuilt table would find it.
        let bytes = replaced(
            bytes,
            format!("{fourth} 00000 n").as_bytes(),
            b"0000000000 00000 f",
        );
        let doc = open(bytes);
        assert_one_page(&doc);
        assert_eq!(doc.get(ObjectId::new(4, 0)), Ok(None));
    }

    #[test]
    fn objects_packed_in_object_streams_are_found() {
        let [catalog, pages, page] = PAGE_TREE;
        let bytes = modern_pdf(&[catalog], &[pages, page, "(packed)"]);
        let doc = open(replaced(bytes, b"startxref\n", b"startxref\n9"));
        assert_one_page(&doc);
        assert_eq!(string(&doc, 4), b"packed");
        assert!(
            doc.trailer().get("Size").is_some(),
            "takes the xref stream's dictionary as the trailer"
        );
    }

    #[test]
    fn the_last_readable_definition_of_an_object_wins() {
        let mut bytes = cut_at(one_page("(old)"), b"xref\n0");
        bytes.extend_from_slice(b"4 0 obj\n(new)\nendobj\n4 0 obj\n(cut short");
        assert_eq!(string(&open(bytes), 4), b"new");
    }

    #[test]
    fn a_few_unreadable_objects_do_not_hide_what_follows() {
        let mut bytes = cut_at(one_page("(x)"), b"xref\n0");
        for _ in 0..20 {
            bytes.extend_from_slice(b"9 0 obj >>\n");
        }
        bytes.extend_from_slice(b"trailer << /Root 1 0 R /Info 5 0 R >>");
        let doc = open(bytes);
        assert_one_page(&doc);
        assert!(doc.trailer().get("Info").is_some());
    }

    #[test]
    fn an_object_that_cannot_be_read_is_an_error_not_null() {
        let mut bytes = cut_at(one_page("(x)"), b"xref\n0");
        bytes.extend_from_slice(b"5 0 obj\n(cut short");
        let error = open(bytes).get(ObjectId::new(5, 0)).expect_err("cut short");
        assert_eq!(error.kind, ErrorKind::UnterminatedString);
    }

    #[test]
    fn text_that_looks_like_objects_is_not_taken_for_them() {
        let inside = "4 0 obj (fake) endobj trailer << /Root 9 0 R >>";
        let stream = format!(
            "<< /Length {} >>\nstream\n{inside}\nendstream",
            inside.len()
        );
        for (fourth, extra) in [
            (stream.as_str(), ""),
            ("(x)", "4 obj 77777777777 0 obj x0 obj"),
        ] {
            let mut bytes = cut_at(one_page(fourth), b"startxref");
            bytes.extend_from_slice(extra.as_bytes());
            let doc = open(bytes);
            assert_one_page(&doc);
            let fake = Object::String(PdfString::new("fake"));
            let fourth = doc.get(ObjectId::new(4, 0)).expect("should read");
            assert!(fourth.is_some_and(|value| value != IndirectValue::Object(fake)));
        }
    }

    #[test]
    fn a_file_that_cannot_be_rebuilt_keeps_its_first_error() {
        let no_pages = || pdf(&["<< /Type /Catalog >>", "(two)"]);
        let error = Document::from_bytes(cut_at(no_pages(), b"startxref")).expect_err("no pages");
        assert_eq!(error.kind, ErrorKind::MissingStartXref);
        let doc = open(no_pages());
        assert_eq!(string(&doc, 2), b"two");
        assert_eq!(doc.trailer().get("Size"), Some(&Object::Integer(3)));
    }

    /// Each of these made some step read to the end of the file for every
    /// object: minutes instead of moments.
    #[test]
    fn hostile_files_are_scanned_in_linear_time() {
        let far_blank = " ".repeat(500_000);
        for (unit, end) in [
            ("1 0 obj(", ""),
            ("1 0 obj<<>>(", ""),
            ("1 0 obj 5 (", ""),
            ("1 0 obj 5 6 (", ""),
            ("1 0 obj<<>>stream\n", ""),
            ("trailer(", ""),
            (
                "1 0 obj<</Length 1200000>>stream\nendstream ",
                far_blank.as_str(),
            ),
        ] {
            let mut bytes = b"%PDF-1.7\n".to_vec();
            bytes.extend(unit.repeat(1_000_000 / unit.len()).bytes());
            bytes.extend(end.bytes());
            assert!(Document::from_bytes(bytes).is_err(), "{unit}");
        }
    }
}
