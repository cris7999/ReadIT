//! Objects packed inside an object stream (ISO 32000-2 §7.5.7).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::error::{Error, ErrorKind, Result};
use crate::lexer::{Lexer, Token};
use crate::object::{Dictionary, Object};
use crate::parser::Parser;

/// An object stream, decoded and with its header read.
#[derive(Debug)]
pub(crate) struct ObjectStream {
    data: Vec<u8>,
    /// Where the objects start: `/First`, at most `data.len()`.
    first: usize,
    /// Each object's number and its offset after `first`.
    header: Vec<(u32, u32)>,
}

impl ObjectStream {
    /// The object stream whose dictionary is `dict` and whose decoded data
    /// is `data`.
    pub(crate) fn new(dict: &Dictionary, data: Vec<u8>) -> Result<Self> {
        let invalid = || Error::new(0, ErrorKind::InvalidObjectStream);
        let is_object_stream = dict.has_type("ObjStm");
        let count = non_negative(dict.get("N"))
            .filter(|_| is_object_stream)
            .ok_or_else(invalid)?;
        let first = non_negative(dict.get("First"))
            .filter(|first| *first <= data.len())
            .ok_or_else(invalid)?;
        let header = header_pairs(&data[..first], count);
        Ok(Self {
            data,
            first,
            header,
        })
    }

    /// Object `index` of the stream, which must be object number `number`.
    pub(crate) fn object(&self, number: u32, index: u32) -> Result<Object> {
        let invalid = || Error::new(0, ErrorKind::InvalidObjectStream);
        let (found, offset) = usize::try_from(index)
            .ok()
            .and_then(|index| self.header.get(index).copied())
            .ok_or_else(invalid)?;
        if found != number {
            return Err(Error::new(0, ErrorKind::ObjectIdMismatch));
        }
        let start = usize::try_from(offset)
            .ok()
            .and_then(|offset| self.first.checked_add(offset))
            .filter(|start| *start < self.data.len())
            .ok_or_else(invalid)?;
        Parser::new(&self.data, start).object()
    }

    /// The number of each object, in order.
    pub(crate) fn numbers(&self) -> impl Iterator<Item = u32> {
        self.header.iter().map(|(number, _)| *number)
    }

    /// The memory the stream takes, in bytes.
    fn size(&self) -> usize {
        self.data.len() + size_of_val(self.header.as_slice())
    }
}

fn non_negative(value: Option<&Object>) -> Option<usize> {
    match value {
        Some(Object::Integer(n)) => usize::try_from(*n).ok(),
        _ => None,
    }
}

/// The first `count` pairs of the header, an object number and its offset
/// each, or as many as can be read.
fn header_pairs(header: &[u8], count: usize) -> Vec<(u32, u32)> {
    let mut lexer = Lexer::new(header, 0);
    let mut integer = || match lexer.next_token() {
        Ok(Some(Token::Integer(n))) => u32::try_from(n).ok(),
        _ => None,
    };
    std::iter::from_fn(|| Some((integer()?, integer()?)))
        .take(count)
        .collect()
}

/// The object streams read so far, by object number, so that reading each
/// of a stream's objects does not decode the whole stream again.
#[derive(Debug)]
pub(crate) struct ObjectStreams {
    /// Most bytes to keep, unless a single stream is larger.
    max_size: usize,
    kept: Mutex<HashMap<u32, Arc<ObjectStream>>>,
}

impl ObjectStreams {
    pub(crate) fn new(max_size: usize) -> Self {
        Self {
            max_size,
            kept: Mutex::default(),
        }
    }

    /// Object stream `number`, from `load` unless it is kept already.
    /// Nothing is locked while `load` runs.
    pub(crate) fn get_or_load(
        &self,
        number: u32,
        load: impl FnOnce() -> Result<ObjectStream>,
    ) -> Result<Arc<ObjectStream>> {
        if let Some(stream) = self.lock().get(&number) {
            return Ok(Arc::clone(stream));
        }
        let stream = Arc::new(load()?);
        let mut kept = self.lock();
        let size: usize = kept.values().map(|stream| stream.size()).sum();
        if size.saturating_add(stream.size()) > self.max_size {
            // Starting over is the simplest way to bound memory; it only
            // costs decoding again the streams still in use.
            kept.clear();
        }
        kept.insert(number, Arc::clone(&stream));
        Ok(stream)
    }

    /// The map is valid even if a thread panicked while holding the lock.
    fn lock(&self) -> MutexGuard<'_, HashMap<u32, Arc<ObjectStream>>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }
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

    fn packed_object(dict: &Dictionary, data: &[u8], number: u32, index: u32) -> Result<Object> {
        ObjectStream::new(dict, data.to_vec())?.object(number, index)
    }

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

    /// Reads stream `number` through `streams`; whether it had to be loaded.
    fn loads(streams: &ObjectStreams, number: u32) -> bool {
        let mut loaded = false;
        let stream = streams.get_or_load(number, || {
            loaded = true;
            ObjectStream::new(&valid(), DATA.to_vec())
        });
        assert!(stream.is_ok_and(|stream| stream.object(10, 0).is_ok()));
        loaded
    }

    #[test]
    fn a_stream_is_loaded_once() {
        let streams = ObjectStreams::new(1000);
        assert!(loads(&streams, 1));
        assert!(loads(&streams, 2));
        assert!(!loads(&streams, 1));
        assert!(!loads(&streams, 2));
    }

    #[test]
    fn streams_past_the_size_limit_are_dropped() {
        // DATA and its two header pairs of 8 bytes.
        let one = DATA.len() + 16;
        let two_fit = ObjectStreams::new(2 * one);
        assert!(loads(&two_fit, 1) && loads(&two_fit, 2));
        assert!(!loads(&two_fit, 1));
        assert!(loads(&two_fit, 3), "drops 1 and 2");
        assert!(!loads(&two_fit, 3));
        assert!(loads(&two_fit, 1));
        let one_fits = ObjectStreams::new(2 * one - 1);
        assert!(loads(&one_fits, 1) && loads(&one_fits, 2));
        assert!(loads(&one_fits, 1));
        let none_fits = ObjectStreams::new(0);
        assert!(loads(&none_fits, 1));
        assert!(!loads(&none_fits, 1), "the latest is always kept");
    }

    #[test]
    fn a_stream_that_fails_to_load_is_not_kept() {
        let streams = ObjectStreams::new(1000);
        let failed = streams.get_or_load(1, || ObjectStream::new(&dict(""), Vec::new()));
        assert!(failed.is_err());
        assert!(loads(&streams, 1));
    }
}
