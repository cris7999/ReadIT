//! A PDF document: the entry point of the crate (ISO 32000-2 §7.5).

use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dictionary, IndirectValue, ObjectId};
use crate::parser::parse_indirect;
use crate::xref::{Xref, XrefEntry, load_xref};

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
    use crate::object::{Object, PdfString};
    use crate::test_pdf::pdf;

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
        let at = bytes
            .windows(7)
            .position(|w| w == b"2 0 obj")
            .expect("object 2 present");
        bytes[at] = b'7';
        let doc = open(bytes);
        let error = doc.get(ObjectId::new(2, 0)).expect_err("should fail");
        assert_eq!(error.kind, ErrorKind::ObjectIdMismatch);
    }
}
