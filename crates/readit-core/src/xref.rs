//! Cross-reference table: where each indirect object lives (ISO 32000-2 §7.5.4).

use std::collections::{HashMap, HashSet};

use crate::error::{Error, ErrorKind, Result};
use crate::lexer::{Lexer, Token};
use crate::object::{Dictionary, Object};
use crate::parser::Parser;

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
pub(crate) fn load_xref(bytes: &[u8]) -> Result<Xref> {
    let mut offset = start_xref(bytes)?;
    let mut visited = HashSet::new();
    let mut entries = HashMap::new();
    let mut newest_trailer = None;
    loop {
        if !visited.insert(offset) {
            return Err(Error::new(offset, ErrorKind::XrefLoop));
        }
        let section = read_section(bytes, offset)?;
        for (number, entry) in section.entries {
            entries.entry(number).or_insert(entry);
        }
        let prev = prev_offset(&section.trailer, offset)?;
        newest_trailer.get_or_insert(section.trailer);
        match prev {
            Some(prev) => offset = prev,
            None => break,
        }
    }
    let trailer = newest_trailer.unwrap_or_default();
    Ok(Xref { entries, trailer })
}

/// The offset written after the last `startxref` keyword of the file.
fn start_xref(bytes: &[u8]) -> Result<usize> {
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

/// One `xref ... trailer << >>` section, as written in the file.
struct Section {
    entries: Vec<(u32, XrefEntry)>,
    trailer: Dictionary,
}

fn read_section(bytes: &[u8], offset: usize) -> Result<Section> {
    let mut lexer = Lexer::new(bytes, offset);
    match lexer.next_token() {
        Ok(Some(Token::Keyword(b"xref"))) => {}
        _ => return Err(Error::new(offset, ErrorKind::InvalidXref)),
    }
    let mut entries = Vec::new();
    loop {
        let start = lexer.pos();
        match lexer.next_token() {
            Ok(Some(Token::Keyword(b"trailer"))) => break,
            Ok(Some(Token::Integer(first))) => {
                let count = expect_integer(&mut lexer)?;
                read_subsection(&mut lexer, first, count, &mut entries)?;
            }
            _ => return Err(Error::new(start, ErrorKind::InvalidXref)),
        }
    }
    let trailer = match Parser::new(bytes, lexer.pos()).object()? {
        Object::Dictionary(dict) => dict,
        _ => return Err(Error::new(lexer.pos(), ErrorKind::InvalidXref)),
    };
    Ok(Section { entries, trailer })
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
        let invalid = || Error::new(start, ErrorKind::InvalidXref);
        let number = first
            .checked_add(i)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(invalid)?;
        let offset = usize::try_from(expect_integer(lexer)?).map_err(|_| invalid())?;
        let generation = u16::try_from(expect_integer(lexer)?).map_err(|_| invalid())?;
        let entry = match lexer.next_token() {
            Ok(Some(Token::Keyword(b"n"))) => XrefEntry::InUse { offset, generation },
            Ok(Some(Token::Keyword(b"f"))) => XrefEntry::Free,
            _ => return Err(invalid()),
        };
        entries.push((number, entry));
    }
    Ok(())
}

fn expect_integer(lexer: &mut Lexer<'_>) -> Result<i64> {
    let start = lexer.pos();
    match lexer.next_token() {
        Ok(Some(Token::Integer(n))) => Ok(n),
        _ => Err(Error::new(start, ErrorKind::InvalidXref)),
    }
}

/// `/Prev` of a trailer: the offset of the previous xref section, if any.
fn prev_offset(trailer: &Dictionary, section: usize) -> Result<Option<usize>> {
    match trailer.get("Prev") {
        None => Ok(None),
        Some(Object::Integer(n)) => usize::try_from(*n)
            .map(Some)
            .map_err(|_| Error::new(section, ErrorKind::InvalidXref)),
        Some(_) => Err(Error::new(section, ErrorKind::InvalidXref)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::ObjectId;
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
                "xref\n0 1\n0000000000 70000 f\ntrailer\n<< >>".to_string(),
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
        let bytes =
            b"xref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size 1 /Prev 0 >>\nstartxref\n0\n%%EOF";
        assert_eq!(kind(bytes), ErrorKind::XrefLoop);
    }
}
