//! Adds changes at the end of a file, whose bytes stay as they are
//! (ISO 32000-2 §7.5.6): what somebody signed before is still signed.

use crate::document::Document;
use crate::encryption::Decryptor;
use crate::error::Result;
use crate::file_writer::{FileWriter, Row, dictionary, identifiers, integer};
use crate::object::{IndirectValue, Name, Object, ObjectId, Stream};
use crate::write::write_object;
use crate::xref::{XrefEntry, is_table, start_xref};

pub(crate) struct Update<'a> {
    doc: &'a Document,
    pub(crate) writer: FileWriter,
}

impl<'a> Update<'a> {
    pub(crate) fn new(doc: &'a Document) -> Self {
        let mut bytes = doc.bytes().to_vec();
        if !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        Self {
            doc,
            writer: FileWriter::new(bytes, doc),
        }
    }

    /// Writes `object`, new or in the place of what `id` was.
    pub(crate) fn set(&mut self, id: ObjectId, object: Object) -> Result<()> {
        if let IndirectValue::Object(object) = self.seal(id, IndirectValue::Object(object))? {
            self.writer.indirect(id, |out| write_object(out, &object));
        }
        Ok(())
    }

    pub(crate) fn add(&mut self, object: Object) -> Result<ObjectId> {
        let id = self.writer.new_id()?;
        self.set(id, object)?;
        Ok(id)
    }

    pub(crate) fn add_stream(&mut self, stream: Stream) -> Result<ObjectId> {
        let id = self.writer.new_id()?;
        if let IndirectValue::Stream(stream) = self.seal(id, IndirectValue::Stream(stream))? {
            self.writer.stream(id, stream);
        }
        Ok(id)
    }

    /// `value` encrypted, if the file is.
    pub(crate) fn seal(&self, id: ObjectId, value: IndirectValue) -> Result<IndirectValue> {
        let decryptor: Option<&Decryptor> = self.doc.decryptor();
        decryptor.map_or(Ok(value.clone()), |decryptor| decryptor.write(id, value))
    }

    /// The whole file, with a table for what is new.
    pub(crate) fn finish(mut self) -> Result<Vec<u8>> {
        let mut trailer = dictionary([("ID", identifiers(self.doc)?)]);
        for key in ["Root", "Info", "Encrypt"] {
            if let Some(value) = self.doc.trailer().get(key) {
                trailer.insert(Name::from(key), value.clone());
            }
        }
        let start = start_xref(self.doc.bytes()).ok();
        let Some(start) = start.filter(|_| !self.doc.is_rebuilt()) else {
            // Nothing can point to a table that is broken: the new one has
            // everything.
            self.add_old_rows();
            return self.writer.end_with_stream(trailer);
        };
        trailer.insert(Name::from("Prev"), integer(start));
        if is_table(self.doc.bytes(), start) {
            Ok(self.writer.end_with_table(trailer))
        } else {
            self.writer.end_with_stream(trailer)
        }
    }

    fn add_old_rows(&mut self) {
        let written = self.writer.numbers();
        let xref = self.doc.xref();
        for id in xref.ids().filter(|id| !written.contains(&id.number)) {
            let row = match xref.get(id.number) {
                Some(XrefEntry::InUse { offset, generation }) => Row::Offset { offset, generation },
                Some(XrefEntry::Compressed { stream, index }) => Row::Packed {
                    stream,
                    index: index as usize,
                },
                _ => continue,
            };
            self.writer.add_row(id.number, row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::PdfString;
    use crate::test_pdf::{modern_pdf, offset_of, pdf};
    use crate::xref::load_xref;

    const CATALOG: &str = "<< /Type /Catalog /Pages 2 0 R >>";
    const PAGES: &str = "<< /Type /Pages /Kids [] /Count 0 >>";

    fn text(text: &str) -> Object {
        Object::String(PdfString::new(text))
    }

    /// `bytes` with object 3 changed and one more, checked in every way.
    fn check(name: &str, bytes: &[u8], password: &str) {
        let doc = Document::open(bytes.to_vec(), password).expect("should open");
        let mut update = Update::new(&doc);
        let old = match doc.trailer().get("Info") {
            Some(Object::Reference(id)) => *id,
            _ => ObjectId::new(3, 0),
        };
        update.set(old, text("changed")).expect("written");
        let new = update.add(text("new")).expect("written");
        let stream = Stream {
            dict: dictionary([("Note", text("note"))]),
            data: b"data".to_vec(),
        };
        let stream = update.add_stream(stream).expect("written");
        let updated = update.finish().expect("finished");
        assert!(updated.starts_with(bytes), "{name}");
        // Reading would repair a wrong table.
        load_xref(&updated).expect("a good table");
        let doc = Document::open(updated, password).expect("should open");
        assert!(!doc.is_rebuilt(), "{name}");
        let is = |id, expected| {
            let found = doc.get(id).expect("readable");
            assert_eq!(found, Some(IndirectValue::Object(text(expected))), "{name}");
        };
        is(old, "changed");
        is(new, "new");
        let stream = doc.stream(&Object::Reference(stream)).expect("readable");
        let stream = stream.expect("a stream");
        assert_eq!(stream.data, b"data", "{name}");
        assert_eq!(stream.dict.get("Note"), Some(&text("note")), "{name}");
        assert!(doc.pages().is_ok(), "{name}");
    }

    #[test]
    fn changes_are_added_to_files_of_every_kind() {
        let classic = pdf(&[CATALOG, PAGES, "(old)", "(four)"]);
        check("classic", &classic, "");
        check("modern", &modern_pdf(&[CATALOG], &[PAGES, "(old)"]), "");
        let mut broken = classic.clone();
        let at = offset_of(&broken, b"xref\n0");
        broken[at] = b'y';
        check("broken", &broken, "");
        let end = offset_of(&classic, b"startxref");
        check("cut", &classic[..end], "");
    }

    #[test]
    fn changes_to_an_encrypted_file_are_encrypted_like_it() {
        for (name, bytes) in [
            ("rc4_40", &include_bytes!("../assets/test/rc4_40.pdf")[..]),
            ("aes_128", include_bytes!("../assets/test/aes_128.pdf")),
            ("aes_256", include_bytes!("../assets/test/aes_256.pdf")),
            ("packed", include_bytes!("../assets/test/packed.pdf")),
        ] {
            check(name, bytes, "abrir");
        }
    }
}
