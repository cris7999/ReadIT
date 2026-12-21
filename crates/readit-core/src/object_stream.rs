//! Objects packed inside an object stream (ISO 32000-2 §7.5.7).

use crate::error::{Error, ErrorKind, Result};
use crate::lexer::{Lexer, Token};
use crate::object::{Dictionary, Object};
use crate::parser::Parser;

/// Object `index` of an object stream whose dictionary is `dict` and whose
/// decoded data is `data`; it must be object number `number`.
pub(crate) fn packed_object(
    dict: &Dictionary,
    data: &[u8],
    number: u32,
    index: u32,
) -> Result<Object> {
    let invalid = || Error::new(0, ErrorKind::InvalidObjectStream);
    let is_object_stream = dict.has_type("ObjStm");
    let count = non_negative(dict.get("N"))
        .filter(|_| is_object_stream)
        .ok_or_else(invalid)?;
    let first = non_negative(dict.get("First"))
        .filter(|first| *first <= data.len())
        .ok_or_else(invalid)?;
    let index = usize::try_from(index)
        .ok()
        .filter(|i| *i < count)
        .ok_or_else(invalid)?;
    let (found, offset) = header_pair(&data[..first], index).ok_or_else(invalid)?;
    if found != number {
        return Err(Error::new(0, ErrorKind::ObjectIdMismatch));
    }
    let start = first
        .checked_add(offset)
        .filter(|s| *s < data.len())
        .ok_or_else(invalid)?;
    Parser::new(data, start).object()
}

fn non_negative(value: Option<&Object>) -> Option<usize> {
    match value {
        Some(Object::Integer(n)) => usize::try_from(*n).ok(),
        _ => None,
    }
}

/// Pair `index` of the header: an object number and its offset after `/First`.
fn header_pair(header: &[u8], index: usize) -> Option<(u32, usize)> {
    let mut lexer = Lexer::new(header, 0);
    let integers = std::iter::from_fn(|| match lexer.next_token() {
        Ok(Some(Token::Integer(n))) => Some(n),
        _ => None,
    });
    let mut pair = integers.skip(index.checked_mul(2)?);
    let number = u32::try_from(pair.next()?).ok()?;
    let offset = usize::try_from(pair.next()?).ok()?;
    Some((number, offset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use crate::object::PdfString;
    use crate::parser::parse_object;

    /// Objects 10 `(ten)` and 11 `[1 2]`, after a header of two pairs.
    const DATA: &[u8] = b"10 0 11 6 (ten) [1 2]";
    const FIRST: usize = 10;

    fn dict(entries: &str) -> Dictionary {
        match parse_object(format!("<< /Type /ObjStm {entries} >>").as_bytes()) {
            Ok(Object::Dictionary(dict)) => dict,
            other => panic!("test dictionary should parse, got {other:?}"),
        }
    }

    fn valid() -> Dictionary {
        dict(&format!("/N 2 /First {FIRST}"))
    }

    fn error(dict: &Dictionary, data: &[u8], number: u32, index: u32) -> ErrorKind {
        packed_object(dict, data, number, index)
            .expect_err("should fail")
            .kind
    }

    #[test]
    fn finds_each_object_by_its_index() {
        assert_eq!(
            packed_object(&valid(), DATA, 10, 0),
            Ok(Object::String(PdfString::new("ten")))
        );
        assert_eq!(
            packed_object(&valid(), DATA, 11, 1),
            Ok(Object::Array(vec![Object::Integer(1), Object::Integer(2)]))
        );
    }

    #[test]
    fn an_object_with_another_number_is_a_mismatch() {
        assert_eq!(error(&valid(), DATA, 12, 1), ErrorKind::ObjectIdMismatch);
    }

    #[test]
    fn malformed_object_streams_are_rejected() {
        let cases = [
            ("index past /N", valid(), DATA, 2),
            (
                "index equal to /N",
                dict(&format!("/N 1 /First {FIRST}")),
                DATA,
                1,
            ),
            (
                "offset at the end",
                dict("/N 2 /First 11"),
                b"10 0 11 11 (ten) [1 2]".as_slice(),
                1,
            ),
            ("not an /ObjStm", dict_without_type(), DATA, 0),
            ("no /N", dict(&format!("/First {FIRST}")), DATA, 0),
            (
                "negative /N",
                dict(&format!("/N -1 /First {FIRST}")),
                DATA,
                0,
            ),
            ("no /First", dict("/N 2"), DATA, 0),
            ("/First past the data", dict("/N 2 /First 99"), DATA, 0),
            ("header too short", dict("/N 2 /First 4"), &DATA[..4], 1),
            (
                "header not numbers",
                valid(),
                b"10 0 xx 6 (ten) [1 2]".as_slice(),
                1,
            ),
            (
                "offset past the data",
                valid(),
                b"10 0 11 60 (ten) [1 2]".as_slice(),
                1,
            ),
            (
                "negative offset",
                valid(),
                b"10 0 11 -6 (ten) [1 2]".as_slice(),
                1,
            ),
        ];
        for (why, dict, data, index) in cases {
            let number = 10 + index;
            assert_eq!(
                error(&dict, data, number, index),
                ErrorKind::InvalidObjectStream,
                "{why}"
            );
        }
    }

    fn dict_without_type() -> Dictionary {
        match parse_object(format!("<< /N 2 /First {FIRST} >>").as_bytes()) {
            Ok(Object::Dictionary(dict)) => dict,
            other => panic!("test dictionary should parse, got {other:?}"),
        }
    }
}
