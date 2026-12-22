//! Writes a document again, encrypted with a password.
//!
//! It uses AES-256 as PDF 2.0 says (ISO 32000-2 §7.6.4.4), which is what
//! readers know since about 2010. The whole file is written, so that nothing
//! of what it had is left in clear, not even what older versions had.

use crate::document::Document;
use crate::encryption::{Encryptor, Password};
use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dictionary, IndirectValue, Name, Object, ObjectId, PdfString, Stream};
use crate::write::{write_dictionary, write_object};

/// Most objects in an object stream: to read one, all are decoded.
const MOST_PACKED: usize = 200;
/// How much to compress what is not compressed yet, from 0 to 10.
const COMPRESSION: u8 = 6;
/// The bytes of each part of a row of the table: its kind, an offset or the
/// number of an object stream, and the place in it.
const WIDTHS: [usize; 3] = [1, 5, 2];

impl Document {
    /// The document encrypted with `password`, as another file. An object
    /// that cannot be read is an error: it would be lost.
    pub fn protected(&self, password: &Password) -> Result<Vec<u8>> {
        if self.is_partial() {
            return Err(Error::new(0, ErrorKind::PasswordNeeded));
        }
        let ids = self.object_ids();
        let first_new = ids.last().map_or(1, |id| id.number.saturating_add(1));
        let mut writer = Writer {
            out: self.header(),
            encryptor: Encryptor::new(password)?,
            next_number: first_new,
            rows: Vec::new(),
            packed: Vec::new(),
        };
        let trailer = self.trailer();
        let old_encryption = trailer.get("Encrypt");
        let root = trailer.get("Root");
        for id in ids {
            let reference = Object::Reference(id);
            let value = match self.get(id) {
                Ok(Some(value)) => value,
                // The table names it, but the file does not have it.
                Err(error) if error.kind == ErrorKind::ObjectIdMismatch => continue,
                Ok(None) => continue,
                Err(error) => return Err(error),
            };
            if Some(&reference) == old_encryption {
                continue;
            }
            match value {
                IndirectValue::Object(Object::Dictionary(catalog)) if Some(&reference) == root => {
                    writer.direct(id, Object::Dictionary(with_extension(catalog)))?;
                }
                value => writer.add(id, value)?,
            }
        }
        writer.finish(self)
    }

    /// Every number that has an object, in order.
    fn object_ids(&self) -> Vec<ObjectId> {
        let mut ids: Vec<ObjectId> = self.xref().ids().collect();
        ids.sort_unstable();
        ids
    }

    /// The first lines: the version, and some bytes that tell programs that
    /// this is not text.
    fn header(&self) -> Vec<u8> {
        let version = self.version();
        let (major, minor) = (version.major, version.minor).max((1, 7));
        let mut out = format!("%PDF-{major}.{minor}\n").into_bytes();
        out.extend_from_slice(b"%\xE2\xE3\xCF\xD3\n");
        out
    }
}

/// Says in the catalog that the encryption is newer than PDF 1.7.
fn with_extension(mut catalog: Dictionary) -> Dictionary {
    if catalog.get("Extensions").is_none() {
        let adobe = dictionary([
            ("BaseVersion", name("1.7")),
            ("ExtensionLevel", Object::Integer(8)),
        ]);
        let extensions = dictionary([("ADBE", Object::Dictionary(adobe))]);
        catalog.insert(Name::from("Extensions"), Object::Dictionary(extensions));
    }
    catalog
}

fn dictionary<const N: usize>(entries: [(&str, Object); N]) -> Dictionary {
    let mut dict = Dictionary::new();
    for (key, value) in entries {
        dict.insert(Name::from(key), value);
    }
    dict
}

fn name(text: &str) -> Object {
    Object::Name(Name::from(text))
}

fn integer(value: usize) -> Object {
    Object::Integer(i64::try_from(value).unwrap_or(i64::MAX))
}

struct Writer {
    out: Vec<u8>,
    encryptor: Encryptor,
    /// For the objects that the document did not have.
    next_number: u32,
    /// The table: the number of each object and where it is.
    rows: Vec<(u32, Row)>,
    /// What waits to go in an object stream.
    packed: Vec<(u32, Object)>,
}

#[derive(Clone, Copy)]
enum Row {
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

impl Writer {
    fn new_id(&mut self) -> Result<ObjectId> {
        let id = ObjectId::new(self.next_number, 0);
        let next = self.next_number.checked_add(1);
        self.next_number = next.ok_or(Error::new(0, ErrorKind::InvalidXref))?;
        Ok(id)
    }

    /// Writes something of the document.
    fn add(&mut self, id: ObjectId, value: IndirectValue) -> Result<()> {
        match value {
            // They say how the old file was written.
            IndirectValue::Stream(stream)
                if stream.dict.has_type("XRef") || stream.dict.has_type("ObjStm") =>
            {
                Ok(())
            }
            IndirectValue::Stream(stream) => self.stream(id, stream),
            // Those in an object stream have no generation.
            IndirectValue::Object(object) if id.generation == 0 => self.pack(id.number, object),
            IndirectValue::Object(object) => self.direct(id, object),
        }
    }

    /// Writes an object that is not in an object stream; `write` adds what
    /// it has.
    fn indirect(&mut self, id: ObjectId, write: impl FnOnce(&mut Vec<u8>)) {
        let row = Row::Offset {
            offset: self.out.len(),
            generation: id.generation,
        };
        self.rows.push((id.number, row));
        self.out
            .extend_from_slice(format!("{} {} obj\n", id.number, id.generation).as_bytes());
        write(&mut self.out);
        self.out.extend_from_slice(b"\nendobj\n");
    }

    fn direct(&mut self, id: ObjectId, object: Object) -> Result<()> {
        let object = self.encryptor.object(object)?;
        self.indirect(id, |out| write_object(out, &object));
        Ok(())
    }

    fn stream(&mut self, id: ObjectId, stream: Stream) -> Result<()> {
        let stream = self.encryptor.stream(stream)?;
        self.clear_stream(id, stream);
        Ok(())
    }

    /// Writes a stream as it is.
    fn clear_stream(&mut self, id: ObjectId, Stream { mut dict, data }: Stream) {
        dict.insert(Name::from("Length"), integer(data.len()));
        self.indirect(id, |out| {
            write_dictionary(out, &dict);
            out.extend_from_slice(b"\nstream\n");
            out.extend_from_slice(&data);
            out.extend_from_slice(b"\nendstream");
        });
    }

    /// Leaves an object for the next object stream.
    fn pack(&mut self, number: u32, object: Object) -> Result<()> {
        self.packed.push((number, object));
        if self.packed.len() == MOST_PACKED {
            self.write_packed()?;
        }
        Ok(())
    }

    fn write_packed(&mut self) -> Result<()> {
        if self.packed.is_empty() {
            return Ok(());
        }
        let id = self.new_id()?;
        let (mut header, mut body) = (Vec::new(), Vec::new());
        let packed = std::mem::take(&mut self.packed);
        for (index, (number, object)) in packed.iter().enumerate() {
            header.extend_from_slice(format!("{number} {} ", body.len()).as_bytes());
            write_object(&mut body, object);
            body.push(b'\n');
            let stream = id.number;
            self.rows.push((*number, Row::Packed { stream, index }));
        }
        let dict = dictionary([
            ("Type", name("ObjStm")),
            ("N", integer(packed.len())),
            ("First", integer(header.len())),
        ]);
        header.append(&mut body);
        self.stream(id, compressed(dict, &header))
    }

    /// Writes what is left: how it is encrypted and the table of objects.
    fn finish(mut self, doc: &Document) -> Result<Vec<u8>> {
        self.write_packed()?;
        let trailer = doc.trailer();
        let info = self.info(trailer.get("Info"))?;
        let encryption = self.new_id()?;
        let dict = Object::Dictionary(self.encryptor.dictionary()?);
        self.indirect(encryption, |out| write_object(out, &dict));
        let id = self.new_id()?;
        let start = self.out.len();
        self.rows.push((
            id.number,
            Row::Offset {
                offset: start,
                generation: 0,
            },
        ));
        let mut dict = self.table(doc)?;
        dict.insert(Name::from("Encrypt"), Object::Reference(encryption));
        if let Some(info) = info {
            dict.insert(Name::from("Info"), info);
        }
        if let Some(root) = trailer.get("Root") {
            dict.insert(Name::from("Root"), root.clone());
        }
        let mut data = Vec::new();
        self.rows.iter().for_each(|(_, row)| row.write(&mut data));
        self.clear_stream(id, compressed(dict, &data));
        self.out
            .extend_from_slice(format!("startxref\n{start}\n%%EOF\n").as_bytes());
        Ok(self.out)
    }

    /// What the trailer says of the metadata: where they are.
    fn info(&mut self, info: Option<&Object>) -> Result<Option<Object>> {
        let Some(info @ Object::Dictionary(_)) = info else {
            return Ok(info.cloned());
        };
        // In the trailer they would not be encrypted.
        let id = self.new_id()?;
        self.direct(id, info.clone())?;
        Ok(Some(Object::Reference(id)))
    }

    /// The dictionary of the table, which gets sorted.
    fn table(&mut self, doc: &Document) -> Result<Dictionary> {
        // Object 0 never exists.
        self.rows.sort_unstable_by_key(|(number, _)| *number);
        let mut runs: Vec<(u32, usize)> = Vec::new();
        for (number, _) in &self.rows {
            match runs.last_mut() {
                Some((first, count)) if *first as usize + *count == *number as usize => *count += 1,
                _ => runs.push((*number, 1)),
            }
        }
        let index = runs
            .into_iter()
            .flat_map(|(first, count)| [Object::Integer(first.into()), integer(count)]);
        let old_id = match doc.trailer().get("ID").map(|id| doc.resolve(id)) {
            Some(Ok(Object::Array(parts))) => parts.into_iter().next(),
            _ => None,
        };
        let new_id = Object::String(PdfString::new(self.encryptor.random::<16>()?.to_vec()));
        let old_id = old_id.unwrap_or_else(|| new_id.clone());
        Ok(dictionary([
            ("Type", name("XRef")),
            ("Size", Object::Integer(self.next_number.into())),
            ("W", Object::Array(WIDTHS.map(integer).to_vec())),
            ("Index", Object::Array(index.collect())),
            ("ID", Object::Array(vec![old_id, new_id])),
        ]))
    }
}

fn compressed(mut dict: Dictionary, data: &[u8]) -> Stream {
    dict.insert(Name::from("Filter"), name("FlateDecode"));
    let data = miniz_oxide::deflate::compress_to_vec_zlib(data, COMPRESSION);
    Stream { dict, data }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::{parse_indirect, parse_object};
    use crate::test_pdf::{modern_pdf, offset_of, pdf, pdf_with_trailer, update};
    use crate::xref::{XrefEntry, load_xref};

    fn password(text: &str) -> Password {
        Password::new(text).expect("a good password")
    }

    fn open(bytes: Vec<u8>) -> Document {
        Document::from_bytes(bytes).expect("should open")
    }

    /// Everything that a document has, but how it was written.
    fn contents(doc: &Document) -> Vec<(ObjectId, IndirectValue)> {
        let ids = doc.object_ids().into_iter();
        let all = ids.filter_map(|id| Some((id, doc.get(id).expect("readable")?)));
        let all = all.map(|(id, value)| match value {
            IndirectValue::Stream(mut stream) => {
                stream.dict.insert(Name::from("Length"), Object::Null);
                (id, IndirectValue::Stream(stream))
            }
            value => (id, value),
        });
        all.collect()
    }

    const CATALOG: &str = "<< /Type /Catalog /Pages 2 0 R /Extensions << >> >>";
    const PAGES: &str = "<< /Type /Pages /Kids [3 0 R] /Count 1 >>";
    const PAGE: &str = "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /MediaBox [0 0 9 9.5] >>";
    const CONTENT: &str = "<< /Length 5 0 R /Note (inside) >>\nstream\n0 0 m\r\nendstream";

    fn examples() -> Vec<(&'static str, Vec<u8>)> {
        let title = "<< /Title (Secret title) >>";
        let classic = pdf_with_trailer(
            &[CATALOG, PAGES, PAGE, CONTENT, "6", title],
            "/Info 6 0 R /ID [(one) (two)]",
        );
        let modern = modern_pdf(&[CATALOG], &[PAGES, PAGE, title]);
        let updated = update(pdf(&[CATALOG, PAGES, PAGE]), &[(40, "(Secret title)")]);
        vec![
            ("classic", classic),
            ("modern", modern),
            ("updated", updated),
        ]
    }

    #[test]
    fn a_protected_file_has_the_same_and_needs_its_password() {
        for (name, bytes) in examples() {
            let doc = open(bytes);
            let protected = doc.protected(&password("clave ñ")).expect("protected");
            for text in ["Secret", "inside", "0 0 m", "MediaBox"] {
                let text = text.as_bytes();
                let is_clear = protected.windows(text.len()).any(|part| part == text);
                assert!(!is_clear, "{name}");
            }
            let error = Document::from_bytes(protected.clone()).expect_err("closed");
            assert_eq!(error.kind, ErrorKind::PasswordNeeded, "{name}");
            let again = Document::open(protected, "clave ñ").expect("should open");
            assert!(again.is_encrypted());
            let (before, after) = (contents(&doc), contents(&again));
            for object in before {
                let is_table = matches!(&object.1, IndirectValue::Stream(stream)
                    if stream.dict.has_type("XRef") || stream.dict.has_type("ObjStm"));
                assert!(is_table || after.contains(&object), "{name}: {object:?}");
            }
        }
    }

    #[test]
    fn the_data_of_a_stream_is_kept_to_the_last_byte() {
        let (_, bytes) = examples().remove(0);
        let protected = open(bytes).protected(&password("a")).expect("protected");
        let doc = Document::open(protected, "a").expect("should open");
        let content = doc.stream(&Object::Reference(ObjectId::new(4, 0)));
        let content = content.expect("readable").expect("a stream");
        // Its last byte looks like the end of a line.
        assert_eq!(content.data, b"0 0 m\r");
    }

    #[test]
    fn a_protected_file_can_be_protected_again() {
        let (_, bytes) = examples().remove(0);
        let doc = open(bytes);
        let once = doc.protected(&password("one")).expect("protected");
        let once = Document::open(once, "one").expect("should open");
        let twice = once.protected(&password("two")).expect("protected");
        let error = Document::open(twice.clone(), "one").expect_err("closed");
        assert_eq!(error.kind, ErrorKind::PasswordNeeded);
        let twice = Document::open(twice, "two").expect("should open");
        for (id, value) in contents(&doc) {
            assert!(matches!(twice.get(id), Ok(Some(_))), "{id:?} {value:?}");
        }
        assert_eq!(twice.pages().expect("pages").len(), 1);
    }

    #[test]
    fn many_objects_are_packed_and_small() {
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [] /Count 0 >>".to_string(),
        ];
        objects.extend((0..1000).map(|i| format!("<< /Type /Thing /Number {i} >>")));
        let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
        let bytes = pdf(&objects);
        let size = bytes.len();
        let protected = open(bytes).protected(&password("a")).expect("protected");
        assert!(protected.len() < size / 4, "{} of {size}", protected.len());
        let doc = Document::open(protected, "a").expect("should open");
        let Ok(Some(IndirectValue::Object(Object::Dictionary(last)))) =
            doc.get(ObjectId::new(1002, 0))
        else {
            panic!("the last object is lost");
        };
        assert_eq!(last.get("Number"), Some(&Object::Integer(999)));
    }

    #[test]
    fn an_object_keeps_its_generation() {
        let mut bytes = pdf(&[CATALOG, PAGES, PAGE, "(four)"]);
        let at = offset_of(&bytes, b"4 0 obj");
        bytes[at + 2] = b'7';
        // The row of the table for object 4.
        let row = format!("{at:010} 00000 n").into_bytes();
        let row = offset_of(&bytes, &row);
        bytes[row + 15] = b'7';
        let id = ObjectId::new(4, 7);
        let four = Some(IndirectValue::Object(Object::String(PdfString::new(
            "four",
        ))));
        let doc = open(bytes);
        assert_eq!(doc.get(id), Ok(four.clone()));
        let protected = doc.protected(&password("a")).expect("protected");
        let doc = Document::open(protected, "a").expect("should open");
        assert_eq!(doc.get(id), Ok(four));
        assert_eq!(doc.get(ObjectId::new(4, 0)), Ok(None));
    }

    /// Reading repairs a wrong table, so it would hide one written wrong.
    #[test]
    fn the_table_needs_no_repair() {
        for (name, bytes) in examples() {
            let doc = open(bytes);
            let protected = doc.protected(&password("a")).expect("protected");
            let xref = load_xref(&protected).expect("a good table");
            for id in doc.object_ids() {
                let is_table = matches!(doc.get(id), Ok(Some(IndirectValue::Stream(stream)))
                    if stream.dict.has_type("XRef") || stream.dict.has_type("ObjStm"));
                assert_eq!(xref.get(id.number).is_none(), is_table, "{name}: {id:?}");
            }
            for id in xref.ids() {
                let stream = match xref.get(id.number) {
                    Some(XrefEntry::Compressed { stream, .. }) => stream,
                    _ => id.number,
                };
                let Some(XrefEntry::InUse { offset, .. }) = xref.get(stream) else {
                    panic!("{name}: {id:?} is nowhere");
                };
                let (found, _) = parse_indirect(&protected, offset).expect("an object");
                assert_eq!(found.number, stream, "{name}");
            }
        }
        // Numbers in a row are written as one run.
        let (_, bytes) = examples().remove(0);
        let protected = open(bytes).protected(&password("a")).expect("protected");
        let xref = load_xref(&protected).expect("a good table");
        let runs = parse_object(b"[1 9]").expect("two numbers");
        assert_eq!(xref.trailer().get("Index"), Some(&runs));
    }

    #[test]
    fn nothing_secret_is_repeated() {
        let (_, bytes) = examples().remove(0);
        let doc = open(bytes);
        let protected = || doc.protected(&password("a")).expect("protected");
        let (one, two) = (protected(), protected());
        let encryption = |bytes: &[u8]| {
            let Some(Object::Reference(id)) = load_xref(bytes)
                .expect("a table")
                .trailer()
                .get("Encrypt")
                .cloned()
            else {
                panic!("it is not encrypted");
            };
            let at = offset_of(bytes, format!("{} 0 obj", id.number).as_bytes());
            let Ok((_, IndirectValue::Object(Object::Dictionary(dict)))) =
                parse_indirect(bytes, at)
            else {
                panic!("how it is encrypted is not there");
            };
            dict
        };
        let (first, second) = (encryption(&one), encryption(&two));
        for key in ["U", "UE", "O", "OE", "Perms"] {
            assert_ne!(first.get(key), second.get(key), "{key}");
        }
        assert_ne!(first.get("UE"), first.get("OE"));
        assert_eq!(first.get("P"), Some(&Object::Integer(-4)));
        let id = |bytes: &[u8]| match load_xref(bytes).expect("a table").trailer().get("ID") {
            Some(Object::Array(parts)) => parts.clone(),
            other => panic!("{other:?} is not an identifier"),
        };
        // The first part is for the document, and the second for this copy.
        assert_eq!(id(&one)[0], Object::String(PdfString::new("one")));
        assert_eq!(id(&one)[0], id(&two)[0]);
        assert_ne!(id(&one)[1], id(&two)[1]);
        // Two things that are the same do not look the same.
        let encryptor = Encryptor::new(&password("a")).expect("random bytes");
        let seal = || encryptor.object(Object::String(PdfString::new("same")));
        assert_ne!(seal(), seal());
    }

    #[test]
    fn metadata_in_the_trailer_is_hidden_too() {
        let pages = "<< /Type /Pages /Kids [] /Count 0 >>";
        let bytes = pdf_with_trailer(&[CATALOG, pages], "/Info << /Title (Secret) >>");
        let protected = open(bytes).protected(&password("a")).expect("protected");
        assert!(!protected.windows(6).any(|part| part == b"Secret"));
        let doc = Document::open(protected, "a").expect("should open");
        let title = doc.info().expect("metadata").get("Title").cloned();
        assert_eq!(title, Some(Object::String(PdfString::new("Secret"))));
    }

    #[test]
    fn what_cannot_be_read_is_not_lost_in_silence() {
        let mut bytes = pdf(&[CATALOG, PAGES, PAGE, "(four)"]);
        let at = offset_of(&bytes, b"(four)");
        bytes[at] = b')';
        let error = open(bytes).protected(&password("a"));
        assert!(error.is_err());
        // But what does not exist cannot be lost.
        let mut bytes = pdf(&[CATALOG, PAGES, PAGE, "(four)"]);
        let at = offset_of(&bytes, b"4 0 obj");
        bytes[at] = b'9';
        assert!(open(bytes).protected(&password("a")).is_ok());
    }
}
