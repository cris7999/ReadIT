//! A PDF document: the entry point of the crate (ISO 32000-2 §7.5).

use crate::error::{Error, ErrorKind, Result};
use crate::filter::{self, Filter, Predictor, PredictorParms};
use crate::object::{Dictionary, IndirectValue, Object, ObjectId, Stream};
use crate::page::Page;
use crate::page_tree::collect_pages;
use crate::parser::parse_indirect;
use crate::xref::{Xref, XrefEntry, load_xref};

/// Longest chain of references `resolve` follows, so that `1 0 R` pointing
/// to `2 0 R` pointing back to `1 0 R` ends in an error instead of a hang.
const MAX_REFERENCE_CHAIN: usize = 32;

/// Readers accept a header anywhere in the first 1024 bytes (ISO 32000-2 §7.5.2).
const HEADER_SEARCH: usize = 1024;

/// The `x.y` of the header `%PDF-x.y`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u8,
    pub minor: u8,
}

/// A PDF file whose header and cross-reference table have been read.
///
/// The document owns its bytes. How they are stored is private on purpose:
/// it may change (for example, for very large files) without touching callers.
#[derive(Debug)]
pub struct Document {
    bytes: Vec<u8>,
    version: Version,
    xref: Xref,
}

impl Document {
    /// Reads the header and the cross-reference table of `bytes`.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        let version = read_header(&bytes)?;
        let xref = load_xref(&bytes)?;
        Ok(Self {
            bytes,
            version,
            xref,
        })
    }

    pub fn version(&self) -> Version {
        self.version
    }

    /// The newest trailer: `/Root`, `/Info`, `/Size`...
    pub fn trailer(&self) -> &Dictionary {
        self.xref.trailer()
    }

    /// The indirect object `id`, or `None` if the file has no such object
    /// (missing, free, or another generation): the PDF rules read that as `null`.
    pub fn get(&self, id: ObjectId) -> Result<Option<IndirectValue>> {
        let offset = match self.xref.get(id.number) {
            Some(XrefEntry::InUse { offset, generation }) if generation == id.generation => offset,
            _ => return Ok(None),
        };
        let (found, value) = parse_indirect(&self.bytes, offset)?;
        if found != id {
            return Err(Error::new(offset, ErrorKind::ObjectIdMismatch));
        }
        Ok(Some(value))
    }

    /// `object` itself, or what its chain of references points to. A missing
    /// object reads as `null`. Streams are rejected: use them where a stream
    /// is expected.
    pub fn resolve(&self, object: &Object) -> Result<Object> {
        let mut current = object.clone();
        for _ in 0..MAX_REFERENCE_CHAIN {
            let Object::Reference(id) = current else {
                return Ok(current);
            };
            current = match self.get(id)? {
                None => Object::Null,
                Some(IndirectValue::Object(next)) => next,
                Some(IndirectValue::Stream(_)) => {
                    return Err(self.error_at(id, ErrorKind::UnexpectedStream));
                }
            };
        }
        match current {
            Object::Reference(id) => Err(self.error_at(id, ErrorKind::ReferenceLoop)),
            resolved => Ok(resolved),
        }
    }

    /// The document catalog: the dictionary `/Root` of the trailer points to.
    pub fn catalog(&self) -> Result<Dictionary> {
        let root = self.trailer().get("Root").unwrap_or(&Object::Null);
        match self.resolve(root)? {
            Object::Dictionary(catalog) => Ok(catalog),
            _ => Err(Error::new(0, ErrorKind::InvalidCatalog)),
        }
    }

    /// Every page, in order, with inherited attributes applied.
    pub fn pages(&self) -> Result<Vec<Page>> {
        collect_pages(self)
    }

    /// The data of `stream`, with its `/Filter` chain applied.
    pub fn decode_stream(&self, stream: &Stream) -> Result<Vec<u8>> {
        let names = self.one_or_many(stream.dict.get("Filter"))?;
        let parms = self.one_or_many(stream.dict.get("DecodeParms"))?;
        let filters = names
            .iter()
            .enumerate()
            .map(|(i, name)| self.filter(name, parms.get(i)))
            .collect::<Result<Vec<_>>>()?;
        filter::decode(&stream.data, &filters, filter::MAX_DECODED)
    }

    /// `/Filter` and `/DecodeParms` hold one value or an array of them.
    fn one_or_many(&self, entry: Option<&Object>) -> Result<Vec<Object>> {
        Ok(match entry {
            None => Vec::new(),
            Some(entry) => match self.resolve(entry)? {
                Object::Array(items) => items,
                single => vec![single],
            },
        })
    }

    /// The filter `name` names, with its `/DecodeParms` entry `parms`.
    fn filter(&self, name: &Object, parms: Option<&Object>) -> Result<Filter> {
        match name {
            Object::Name(name) if matches!(name.as_bytes(), b"FlateDecode" | b"Fl") => {
                Ok(Filter::Flate(self.predictor(parms)?))
            }
            _ => Err(Error::new(0, ErrorKind::UnsupportedFilter)),
        }
    }

    fn predictor(&self, parms: Option<&Object>) -> Result<Predictor> {
        let invalid = || Error::new(0, ErrorKind::InvalidDecodeParms);
        let dict = match parms.map(|parms| self.resolve(parms)).transpose()? {
            None | Some(Object::Null) => Dictionary::new(),
            Some(Object::Dictionary(dict)) => dict,
            Some(_) => return Err(invalid()),
        };
        let int = |key: &str, default: i64| match dict.get(key) {
            None => Ok(default),
            Some(value) => match self.resolve(value)? {
                Object::Integer(n) => Ok(n),
                _ => Err(invalid()),
            },
        };
        let defaults = PredictorParms::default();
        Predictor::from_parms(PredictorParms {
            predictor: int("Predictor", defaults.predictor)?,
            colors: int("Colors", defaults.colors)?,
            bits_per_component: int("BitsPerComponent", defaults.bits_per_component)?,
            columns: int("Columns", defaults.columns)?,
        })
    }

    /// An error located at the start of object `id`, or at 0 if it has none.
    pub(crate) fn error_at(&self, id: ObjectId, kind: ErrorKind) -> Error {
        let offset = match self.xref.get(id.number) {
            Some(XrefEntry::InUse { offset, .. }) => offset,
            _ => 0,
        };
        Error::new(offset, kind)
    }
}

/// The version in `%PDF-x.y`, where `x` and `y` are single digits.
fn read_header(bytes: &[u8]) -> Result<Version> {
    const MARKER: &[u8] = b"%PDF-";
    let invalid = || Error::new(0, ErrorKind::InvalidHeader);
    let window = &bytes[..bytes.len().min(HEADER_SEARCH)];
    let start = window
        .windows(MARKER.len())
        .position(|w| w == MARKER)
        .ok_or_else(invalid)?;
    match bytes.get(start + MARKER.len()..start + MARKER.len() + 3) {
        Some(&[major, b'.', minor]) if major.is_ascii_digit() && minor.is_ascii_digit() => {
            Ok(Version {
                major: major - b'0',
                minor: minor - b'0',
            })
        }
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::PdfString;
    use crate::test_pdf::{offset_of, pdf};

    fn two_objects() -> Vec<u8> {
        pdf(&["<< /Type /Catalog >>", "(two)"])
    }

    fn open(bytes: Vec<u8>) -> Document {
        Document::from_bytes(bytes).expect("should open")
    }

    fn open_error(bytes: &[u8]) -> ErrorKind {
        Document::from_bytes(bytes.to_vec())
            .expect_err("should fail")
            .kind
    }

    #[test]
    fn version_comes_from_the_header() {
        let doc = open(two_objects());
        assert_eq!(doc.version(), Version { major: 1, minor: 7 });
        let mut pdf_2 = two_objects();
        pdf_2[5..8].copy_from_slice(b"2.0");
        assert_eq!(open(pdf_2).version(), Version { major: 2, minor: 0 });
    }

    #[test]
    fn missing_or_malformed_header_is_rejected() {
        let valid = two_objects();
        let without_header = &valid[b"%PDF-1.7\n".len()..];
        assert_eq!(open_error(without_header), ErrorKind::InvalidHeader);
        let mut bad_version = valid.clone();
        bad_version[5..8].copy_from_slice(b"x.7");
        assert_eq!(open_error(&bad_version), ErrorKind::InvalidHeader);
    }

    #[test]
    fn trailer_points_to_the_catalog() {
        let doc = open(two_objects());
        assert_eq!(
            doc.trailer().get("Root"),
            Some(&Object::Reference(ObjectId::new(1, 0)))
        );
    }

    #[test]
    fn get_reads_the_object_the_xref_points_to() {
        let doc = open(two_objects());
        assert_eq!(
            doc.get(ObjectId::new(2, 0)),
            Ok(Some(IndirectValue::Object(Object::String(PdfString::new(
                "two"
            )))))
        );
    }

    #[test]
    fn get_returns_none_for_free_missing_or_other_generation() {
        let doc = open(two_objects());
        assert_eq!(doc.get(ObjectId::new(0, 65535)), Ok(None));
        assert_eq!(doc.get(ObjectId::new(3, 0)), Ok(None));
        assert_eq!(doc.get(ObjectId::new(2, 1)), Ok(None));
    }

    #[test]
    fn get_rejects_an_object_found_under_another_id() {
        let mut bytes = two_objects();
        let at = offset_of(&bytes, b"2 0 obj");
        bytes[at] = b'7';
        let doc = open(bytes);
        let error = doc.get(ObjectId::new(2, 0)).expect_err("should fail");
        assert_eq!(error.kind, ErrorKind::ObjectIdMismatch);
    }

    fn string(text: &str) -> Object {
        Object::String(PdfString::new(text))
    }

    #[test]
    fn resolve_follows_references_and_keeps_direct_objects() {
        let doc = open(pdf(&["<< /Type /Catalog >>", "3 0 R", "(three)"]));
        let reference = Object::Reference(ObjectId::new(2, 0));
        assert_eq!(doc.resolve(&reference), Ok(string("three")));
        assert_eq!(doc.resolve(&Object::Integer(5)), Ok(Object::Integer(5)));
    }

    #[test]
    fn resolve_reads_a_missing_object_as_null() {
        let doc = open(two_objects());
        let missing = Object::Reference(ObjectId::new(9, 0));
        assert_eq!(doc.resolve(&missing), Ok(Object::Null));
    }

    #[test]
    fn resolve_rejects_reference_loops_and_streams() {
        let doc = open(pdf(&[
            "2 0 R",
            "1 0 R",
            "<< /Length 3 >>\nstream\nabc\nendstream",
        ]));
        let kind = |number| {
            doc.resolve(&Object::Reference(ObjectId::new(number, 0)))
                .expect_err("should fail")
                .kind
        };
        assert_eq!(kind(1), ErrorKind::ReferenceLoop);
        assert_eq!(kind(3), ErrorKind::UnexpectedStream);
    }

    #[test]
    fn errors_point_at_the_offending_object() {
        let bytes = pdf(&[
            "<< /Type /Catalog >>",
            "<< /Length 3 >>\nstream\nabc\nendstream",
        ]);
        let stream_at = offset_of(&bytes, b"2 0 obj");
        let error = open(bytes)
            .resolve(&Object::Reference(ObjectId::new(2, 0)))
            .expect_err("should fail");
        assert_eq!(error.offset, stream_at);
    }

    #[test]
    fn catalog_is_the_dictionary_root_points_to() {
        let catalog = open(two_objects())
            .catalog()
            .expect("should have a catalog");
        assert_eq!(
            catalog.get("Type"),
            Some(&Object::Name(crate::object::Name::new("Catalog")))
        );
    }

    #[test]
    fn missing_or_non_dictionary_root_is_rejected() {
        let kind = |bytes| open(bytes).catalog().expect_err("should fail").kind;
        assert_eq!(kind(pdf(&[])), ErrorKind::InvalidCatalog);
        assert_eq!(
            kind(pdf(&["(not a dictionary)"])),
            ErrorKind::InvalidCatalog
        );
    }

    fn stream(dict: &str, data: &[u8]) -> Stream {
        let Ok(Object::Dictionary(dict)) = crate::parser::parse_object(dict.as_bytes()) else {
            panic!("test dictionary should parse");
        };
        Stream {
            dict,
            data: data.to_vec(),
        }
    }

    #[test]
    fn decode_stream_applies_the_filters_it_names() {
        let doc = open(two_objects());
        let zlib = miniz_oxide::deflate::compress_to_vec_zlib(b"data", 6);
        let twice = miniz_oxide::deflate::compress_to_vec_zlib(&zlib, 6);
        let cases = [
            ("<< >>", b"data".to_vec()),
            ("<< /Filter /FlateDecode >>", zlib.clone()),
            ("<< /Filter /Fl >>", zlib.clone()),
            ("<< /Filter [/FlateDecode /Fl] >>", twice),
        ];
        for (dict, data) in cases {
            assert_eq!(
                doc.decode_stream(&stream(dict, &data)),
                Ok(b"data".to_vec()),
                "{dict}"
            );
        }
    }

    #[test]
    fn decode_stream_rejects_filters_it_does_not_know() {
        let doc = open(two_objects());
        for dict in [
            "<< /Filter /LZWDecode >>",
            "<< /Filter 5 >>",
            "<< /Filter [/FlateDecode 5] >>",
        ] {
            let error = doc
                .decode_stream(&stream(dict, b""))
                .expect_err("unsupported");
            assert_eq!(error.kind, ErrorKind::UnsupportedFilter, "{dict}");
        }
    }

    #[test]
    fn decode_stream_applies_the_predictor_of_decode_parms() {
        let doc = open(two_objects());
        let predicted = [2, 1, 2, 3, 2, 1, 1, 1];
        let zlib = miniz_oxide::deflate::compress_to_vec_zlib(&predicted, 6);
        let dicts = [
            "<< /Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 3 >> >>",
            "<< /Filter [/FlateDecode] /DecodeParms [<< /Predictor 12 /Columns 3 >>] >>",
        ];
        for dict in dicts {
            assert_eq!(
                doc.decode_stream(&stream(dict, &zlib)),
                Ok(vec![1, 2, 3, 2, 3, 4]),
                "{dict}"
            );
        }
        let no_predictor = "<< /Filter /FlateDecode /DecodeParms [null] >>";
        assert_eq!(
            doc.decode_stream(&stream(no_predictor, &zlib)),
            Ok(predicted.to_vec())
        );
    }

    #[test]
    fn decode_stream_rejects_malformed_decode_parms() {
        let doc = open(two_objects());
        let zlib = miniz_oxide::deflate::compress_to_vec_zlib(b"", 6);
        let dicts = [
            "<< /Filter /FlateDecode /DecodeParms 5 >>",
            "<< /Filter /FlateDecode /DecodeParms << /Predictor /Up >> >>",
            "<< /Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 0 >> >>",
        ];
        for dict in dicts {
            let error = doc
                .decode_stream(&stream(dict, &zlib))
                .expect_err("malformed");
            assert_eq!(error.kind, ErrorKind::InvalidDecodeParms, "{dict}");
        }
    }
}
