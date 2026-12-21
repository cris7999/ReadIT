//! Cross-reference table: where each indirect object lives (ISO 32000-2 §7.5.4).

use std::collections::HashMap;

use crate::error::Result;
use crate::object::Dictionary;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum XrefEntry {
    Free,
    InUse { offset: usize, generation: u16 },
}

/// Every xref section of the file merged, newest first, plus the newest trailer.
#[derive(Debug)]
pub(crate) struct Xref {
    entries: HashMap<u32, XrefEntry>,
    trailer: Dictionary,
}

impl Xref {
    pub(crate) fn get(&self, number: u32) -> Option<XrefEntry> {
        self.entries.get(&number).copied()
    }

    pub(crate) fn trailer(&self) -> &Dictionary {
        &self.trailer
    }
}

/// Reads `startxref` and follows the chain of xref sections through `/Prev`.
pub(crate) fn load_xref(_bytes: &[u8]) -> Result<Xref> {
    todo!("xref not implemented")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use crate::object::{Object, ObjectId};
    use crate::test_pdf::{pdf, update};

    fn offset_of(bytes: &[u8], needle: &[u8]) -> usize {
        bytes
            .windows(needle.len())
            .rposition(|w| w == needle)
            .expect("needle present")
    }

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

    #[test]
    fn prev_chain_that_loops_is_rejected() {
        let bytes =
            b"xref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size 1 /Prev 0 >>\nstartxref\n0\n%%EOF";
        assert_eq!(kind(bytes), ErrorKind::XrefLoop);
    }
}
