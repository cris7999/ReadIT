//! Writes the objects of a file and the table that says where they are
//! (ISO 32000-2 §7.5).

use std::collections::HashSet;

use crate::document::Document;
use crate::encryption::random;
use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dictionary, Name, Object, ObjectId, PdfString, Stream};
use crate::write::{write_dictionary, write_object};

/// How much to compress what is not compressed yet, from 0 to 10.
const COMPRESSION: u8 = 6;
/// The bytes of each part of a row of the table: its kind, an offset or the
/// number of an object stream, and the place in it.
const WIDTHS: [usize; 3] = [1, 5, 2];

/// A file, or what is added to one. Objects are written as they are given:
/// whoever uses it encrypts them.
pub(crate) struct FileWriter {
    pub(crate) out: Vec<u8>,
    /// For the objects that the document did not have.
    next_number: u32,
    /// The table: the number of each object and where it is.
    rows: Vec<(u32, Row)>,
}

#[derive(Clone, Copy)]
pub(crate) enum Row {
    Offset { offset: usize, generation: u16 },
    Packed { stream: u32, index: usize },
}

impl Row {
    fn write(self, out: &mut Vec<u8>) {
        let (kind, second, third) = match self {
            Row::Offset { offset, generation } => (1, offset as u64, u64::from(generation)),
            Row::Packed { stream, index } => (2, u64::from(stream), index as u64),
        };
        for (value, width) in [kind, second, third].into_iter().zip(WIDTHS) {
            out.extend_from_slice(&value.to_be_bytes()[8 - width..]);
        }
    }
}

impl FileWriter {
    /// `out` is what the file already has, and new objects have numbers that
    /// `doc` does not use.
    pub(crate) fn new(out: Vec<u8>, doc: &Document) -> Self {
        let last = doc.xref().ids().map(|id| id.number).max().unwrap_or(0);
        let size = match doc.trailer().get("Size") {
            Some(Object::Integer(size)) => u32::try_from(*size).unwrap_or(0),
            _ => 0,
        };
        Self {
            out,
            next_number: last.saturating_add(1).max(size),
            rows: Vec::new(),
        }
    }

    pub(crate) fn new_id(&mut self) -> Result<ObjectId> {
        let id = ObjectId::new(self.next_number, 0);
        let next = self.next_number.checked_add(1);
        self.next_number = next.ok_or(Error::new(0, ErrorKind::InvalidXref))?;
        Ok(id)
    }

    pub(crate) fn add_row(&mut self, number: u32, row: Row) {
        self.rows.push((number, row));
    }

    /// Those of the objects written so far.
    pub(crate) fn numbers(&self) -> HashSet<u32> {
        self.rows.iter().map(|(number, _)| *number).collect()
    }

    /// Writes the object `id`; `write` adds what it has.
    pub(crate) fn indirect(&mut self, id: ObjectId, write: impl FnOnce(&mut Vec<u8>)) {
        let row = Row::Offset {
            offset: self.out.len(),
            generation: id.generation,
        };
        self.add_row(id.number, row);
        self.out
            .extend_from_slice(format!("{} {} obj\n", id.number, id.generation).as_bytes());
        write(&mut self.out);
        self.out.extend_from_slice(b"\nendobj\n");
    }

    pub(crate) fn stream(&mut self, id: ObjectId, Stream { mut dict, data }: Stream) {
        dict.insert(Name::from("Length"), integer(data.len()));
        self.indirect(id, |out| {
            write_dictionary(out, &dict);
            out.extend_from_slice(b"\nstream\n");
            out.extend_from_slice(&data);
            out.extend_from_slice(b"\nendstream");
        });
    }

    /// Ends the file with a table in a stream, as since PDF 1.5.
    pub(crate) fn end_with_stream(mut self, mut trailer: Dictionary) -> Result<Vec<u8>> {
        let id = self.new_id()?;
        let start = self.out.len();
        let row = Row::Offset {
            offset: start,
            generation: 0,
        };
        self.add_row(id.number, row);
        let runs = self.runs().into_iter();
        let index = runs.flat_map(|rows| [Object::Integer(rows[0].0.into()), integer(rows.len())]);
        trailer.insert(Name::from("Index"), Object::Array(index.collect()));
        trailer.insert(Name::from("Type"), name("XRef"));
        trailer.insert(Name::from("W"), Object::Array(WIDTHS.map(integer).to_vec()));
        trailer.insert(Name::from("Size"), Object::Integer(self.next_number.into()));
        let mut data = Vec::new();
        self.rows.iter().for_each(|(_, row)| row.write(&mut data));
        self.stream(id, compressed(trailer, &data));
        Ok(self.end(start))
    }

    /// Ends the file with a table in plain text, which cannot say where the
    /// objects in object streams are.
    pub(crate) fn end_with_table(mut self, mut trailer: Dictionary) -> Vec<u8> {
        let start = self.out.len();
        let mut table = String::from("xref\n");
        for rows in self.runs() {
            table.push_str(&format!("{} {}\n", rows[0].0, rows.len()));
            for (_, row) in rows {
                if let Row::Offset { offset, generation } = row {
                    table.push_str(&format!("{offset:010} {generation:05} n\r\n"));
                }
            }
        }
        table.push_str("trailer\n");
        trailer.insert(Name::from("Size"), Object::Integer(self.next_number.into()));
        self.out.extend_from_slice(table.as_bytes());
        write_object(&mut self.out, &Object::Dictionary(trailer));
        self.out.push(b'\n');
        self.end(start)
    }

    fn end(mut self, start: usize) -> Vec<u8> {
        self.out
            .extend_from_slice(format!("startxref\n{start}\n%%EOF\n").as_bytes());
        self.out
    }

    /// The rows sorted, in groups whose numbers follow one another.
    fn runs(&mut self) -> Vec<&[(u32, Row)]> {
        self.rows.sort_unstable_by_key(|(number, _)| *number);
        let follows = |a: &(u32, Row), b: &(u32, Row)| a.0.checked_add(1) == Some(b.0);
        self.rows.chunk_by(follows).collect()
    }
}

/// `/ID`: what the document had, and something new for this version.
pub(crate) fn identifiers(doc: &Document) -> Result<Object> {
    let old = match doc.trailer().get("ID").map(|id| doc.resolve(id)) {
        Some(Ok(Object::Array(parts))) => parts.into_iter().next(),
        _ => None,
    };
    let new = Object::String(PdfString::new(random::<16>()?.to_vec()));
    let old = old.unwrap_or_else(|| new.clone());
    Ok(Object::Array(vec![old, new]))
}

pub(crate) fn compressed(mut dict: Dictionary, data: &[u8]) -> Stream {
    dict.insert(Name::from("Filter"), name("FlateDecode"));
    let data = miniz_oxide::deflate::compress_to_vec_zlib(data, COMPRESSION);
    Stream { dict, data }
}

pub(crate) fn dictionary<const N: usize>(entries: [(&str, Object); N]) -> Dictionary {
    let mut dict = Dictionary::new();
    for (key, value) in entries {
        dict.insert(Name::from(key), value);
    }
    dict
}

pub(crate) fn name(text: &str) -> Object {
    Object::Name(Name::from(text))
}

pub(crate) fn integer(value: usize) -> Object {
    Object::Integer(i64::try_from(value).unwrap_or(i64::MAX))
}
