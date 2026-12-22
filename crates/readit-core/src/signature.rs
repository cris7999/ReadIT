//! Puts a signature in a page: only seen, or also made with a certificate
//! (ISO 32000-2 §12.8). The bytes of the file stay as they are, and what is
//! new goes after them.

use std::collections::HashSet;
use std::fmt;

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::file_writer::{compressed, dictionary, integer, name};
use crate::lookup::{entry, sub_dictionary};
use crate::mark::{Drawing, Mark, Picture};
use crate::moment::Moment;
use crate::object::{Dictionary, IndirectValue, Name, Object, ObjectId, PdfString};
use crate::page::{Page, Rect, Rotation};
use crate::update::Update;
use crate::write::write_dictionary;

/// Bits of `/F`: it is printed, and it cannot be moved.
const PRINTED_AND_LOCKED: i64 = (1 << 2) | (1 << 7);
/// `/SigFlags`: there are signatures, and changes must go at the end.
const SIGNED: i64 = 3;
/// The digits of each number of `/ByteRange`, which is written before the
/// numbers are known.
const DIGITS: usize = 10;

/// Who signs with a certificate, wherever its key is.
pub trait Signer {
    /// The person of the certificate.
    fn name(&self) -> String;
    /// Most bytes that [`Signer::sign`] gives.
    fn max_len(&self) -> usize;
    /// The signature of `data`, one part after the other: a CMS message
    /// without the data (RFC 5652). Or why it cannot be.
    fn sign(&self, data: [&[u8]; 2]) -> std::result::Result<Vec<u8>, String>;
}

/// A signature to put in a page.
pub struct Signature<'a> {
    pub mark: &'a Mark,
    pub page: &'a Page,
    /// Where it goes, in the coordinates of the page.
    pub area: Rect,
    pub moment: Moment,
    /// Without it, the signature is only a drawing.
    pub signer: Option<&'a dyn Signer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignError {
    /// The document cannot be read or changed.
    Document(Error),
    /// Who made the document allows no more changes.
    Forbidden,
    /// Why the certificate gives no signature.
    Signer(String),
}

impl From<Error> for SignError {
    fn from(error: Error) -> Self {
        SignError::Document(error)
    }
}

impl fmt::Display for SignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SignError::Document(error) => error.fmt(f),
            SignError::Forbidden => f.write_str("the document allows no changes"),
            SignError::Signer(problem) => f.write_str(problem),
        }
    }
}

impl std::error::Error for SignError {}

impl Document {
    /// The file with `signature` added.
    pub fn signed(&self, signature: &Signature<'_>) -> std::result::Result<Vec<u8>, SignError> {
        if self.forbids_changes() {
            return Err(SignError::Forbidden);
        }
        let mut update = Update::new(self);
        let look = add_look(&mut update, signature)?;
        let mut annotation = dictionary([
            ("Type", name("Annot")),
            ("Subtype", name("Stamp")),
            ("Rect", corners(&signature.area)),
            ("P", Object::Reference(signature.page.id)),
            ("F", Object::Integer(PRINTED_AND_LOCKED)),
            ("M", text(&signature.moment.to_string())),
            (
                "AP",
                Object::Dictionary(dictionary([("N", Object::Reference(look))])),
            ),
        ]);
        let Some(signer) = signature.signer else {
            let annotation = update.add(Object::Dictionary(annotation))?;
            self.annotate(&mut update, signature.page, annotation)?;
            return Ok(update.finish()?);
        };
        let (value, hole) = add_value(&mut update, signer, signature.moment)?;
        for (key, value) in [
            ("Subtype", name("Widget")),
            ("FT", name("Sig")),
            ("T", text(&self.free_field_name())),
            ("V", Object::Reference(value)),
        ] {
            annotation.insert(Name::from(key), value);
        }
        let field = update.add(Object::Dictionary(annotation))?;
        self.annotate(&mut update, signature.page, field)?;
        self.add_field(&mut update, field)?;
        hole.fill(update.finish()?, signer)
    }

    /// Whether who made the document signed that nobody else can change it
    /// (ISO 32000-2 §12.8.2.2).
    fn forbids_changes(&self) -> bool {
        let catalog = self.catalog().unwrap_or_default();
        let permissions = sub_dictionary(self, &catalog, "Perms");
        let certification = sub_dictionary(self, &permissions, "DocMDP");
        let Object::Array(rules) = entry(self, &certification, "Reference") else {
            return false;
        };
        rules.iter().any(|rule| {
            let Ok(Object::Dictionary(rule)) = self.resolve(rule) else {
                return false;
            };
            let parameters = sub_dictionary(self, &rule, "TransformParams");
            entry(self, &parameters, "P") == Object::Integer(1)
        })
    }

    /// Adds `annotation` over everything that `page` has.
    fn annotate(&self, update: &mut Update<'_>, page: &Page, annotation: ObjectId) -> Result<()> {
        let Object::Dictionary(mut dict) = self.resolve(&Object::Reference(page.id))? else {
            return Err(Error::new(0, ErrorKind::InvalidPage));
        };
        let annotations = self.with(&dict, "Annots", annotation);
        dict.insert(Name::from("Annots"), annotations);
        update.set(page.id, Object::Dictionary(dict))
    }

    /// Adds `field` to the form of the document, which may have none.
    fn add_field(&self, update: &mut Update<'_>, field: ObjectId) -> Result<()> {
        let mut catalog = self.catalog()?;
        let mut form = sub_dictionary(self, &catalog, "AcroForm");
        let fields = self.with(&form, "Fields", field);
        form.insert(Name::from("Fields"), fields);
        form.insert(Name::from("SigFlags"), Object::Integer(SIGNED));
        let form = Object::Dictionary(form);
        if let Some(Object::Reference(id)) = catalog.get("AcroForm") {
            return update.set(*id, form);
        }
        catalog.insert(Name::from("AcroForm"), form);
        match self.trailer().get("Root") {
            Some(Object::Reference(id)) => update.set(*id, Object::Dictionary(catalog)),
            _ => Err(Error::new(0, ErrorKind::InvalidCatalog)),
        }
    }

    /// The array under `key`, or a new one, with `id` at the end.
    fn with(&self, dict: &Dictionary, key: &str, id: ObjectId) -> Object {
        let mut items = match entry(self, dict, key) {
            Object::Array(items) => items,
            _ => Vec::new(),
        };
        items.push(Object::Reference(id));
        Object::Array(items)
    }

    /// The name of a field that the form does not have yet.
    fn free_field_name(&self) -> String {
        let catalog = self.catalog().unwrap_or_default();
        let form = sub_dictionary(self, &catalog, "AcroForm");
        let fields = match entry(self, &form, "Fields") {
            Object::Array(fields) => fields,
            _ => Vec::new(),
        };
        let field_name = |field: &Object| match self.resolve(field) {
            Ok(Object::Dictionary(field)) => match entry(self, &field, "T") {
                Object::String(name) => Some(name.to_text()),
                _ => None,
            },
            _ => None,
        };
        let used: HashSet<String> = fields.iter().filter_map(field_name).collect();
        let mut names = (1..).map(|number| format!("Firma{number}"));
        names
            .find(|name| !used.contains(name))
            .expect("there are more numbers than fields")
    }
}

/// Adds the form that draws the mark, upright as the page is seen.
fn add_look(update: &mut Update<'_>, signature: &Signature<'_>) -> Result<ObjectId> {
    let area = &signature.area;
    let (turn, is_lying) = match signature.page.rotation {
        Rotation::Deg0 => ([1, 0, 0, 1], false),
        Rotation::Deg90 => ([0, 1, -1, 0], true),
        Rotation::Deg180 => ([-1, 0, 0, -1], false),
        Rotation::Deg270 => ([0, -1, 1, 0], true),
    };
    let (width, height) = if is_lying {
        (area.height(), area.width())
    } else {
        (area.width(), area.height())
    };
    let matrix = turn.into_iter().chain([0, 0]).map(Object::Integer);
    let font = dictionary([
        ("Type", name("Font")),
        ("Subtype", name("Type1")),
        ("BaseFont", name("Helvetica")),
        ("Encoding", name("WinAnsiEncoding")),
    ]);
    let fonts = dictionary([("F", Object::Dictionary(font))]);
    let mut resources = dictionary([("Font", Object::Dictionary(fonts))]);
    if let Some(Drawing::Picture(picture)) = signature.mark.drawing() {
        let picture = Object::Reference(add_picture(update, picture)?);
        let pictures = Object::Dictionary(dictionary([("P", picture)]));
        resources.insert(Name::from("XObject"), pictures);
    }
    let box_ = [0.0, 0.0, width, height].map(Object::Real);
    let dict = dictionary([
        ("Type", name("XObject")),
        ("Subtype", name("Form")),
        ("BBox", Object::Array(box_.to_vec())),
        ("Matrix", Object::Array(matrix.collect())),
        ("Resources", Object::Dictionary(resources)),
    ]);
    update.add_stream(compressed(dict, &signature.mark.content(width, height)))
}

fn add_picture(update: &mut Update<'_>, picture: &Picture) -> Result<ObjectId> {
    let image = |space: &str| {
        dictionary([
            ("Type", name("XObject")),
            ("Subtype", name("Image")),
            ("Width", integer(picture.width)),
            ("Height", integer(picture.height)),
            ("BitsPerComponent", Object::Integer(8)),
            ("ColorSpace", name(space)),
        ])
    };
    let opacity = update.add_stream(compressed(image("DeviceGray"), &picture.alpha))?;
    let mut dict = image("DeviceRGB");
    dict.insert(Name::from("SMask"), Object::Reference(opacity));
    update.add_stream(compressed(dict, &picture.rgb))
}

/// The place of a signature in the file. It is of all the rest, so it can
/// only be made at the end.
struct Hole {
    /// Where the four numbers of `/ByteRange` go.
    range: usize,
    /// The first and the last bytes of `/Contents`, with its delimiters.
    start: usize,
    end: usize,
}

/// Adds what says who signs and when, with a hole for the signature.
fn add_value(
    update: &mut Update<'_>,
    signer: &dyn Signer,
    moment: Moment,
) -> Result<(ObjectId, Hole)> {
    let id = update.writer.new_id()?;
    let dict = dictionary([
        ("Type", name("Sig")),
        ("Filter", name("Adobe.PPKLite")),
        ("SubFilter", name("ETSI.CAdES.detached")),
        ("Name", text(&signer.name())),
        ("M", text(&moment.to_string())),
    ]);
    let dict = update.seal(id, IndirectValue::Object(Object::Dictionary(dict)))?;
    let mut hole = Hole {
        range: 0,
        start: 0,
        end: 0,
    };
    update.writer.indirect(id, |out| {
        if let IndirectValue::Object(Object::Dictionary(dict)) = &dict {
            write_dictionary(out, dict);
            // What follows goes inside of it.
            out.truncate(out.len() - 2);
        }
        out.extend_from_slice(b"/ByteRange [");
        hole.range = out.len();
        out.resize(out.len() + 4 * (DIGITS + 1), b' ');
        out.extend_from_slice(b"]/Contents ");
        hole.start = out.len();
        out.push(b'<');
        out.resize(out.len() + 2 * signer.max_len(), b'0');
        out.push(b'>');
        hole.end = out.len();
        out.extend_from_slice(b">>");
    });
    Ok((id, hole))
}

impl Hole {
    /// Signs `file`, except for the hole itself.
    fn fill(
        &self,
        mut file: Vec<u8>,
        signer: &dyn Signer,
    ) -> std::result::Result<Vec<u8>, SignError> {
        let range = [0, self.start, self.end, file.len() - self.end];
        let range = range.map(|number| format!("{number:<DIGITS$} ")).concat();
        if range.len() != 4 * (DIGITS + 1) {
            return Err(SignError::Signer("the file is too large".into()));
        }
        file[self.range..self.range + range.len()].copy_from_slice(range.as_bytes());
        let signature = signer.sign([&file[..self.start], &file[self.end..]]);
        let signature = signature.map_err(SignError::Signer)?;
        let digits = signature.iter().map(|byte| format!("{byte:02x}"));
        let digits: String = digits.collect();
        let room = &mut file[self.start + 1..self.end - 1];
        let Some(room) = room.get_mut(..digits.len()) else {
            return Err(SignError::Signer("the signature is too long".into()));
        };
        room.copy_from_slice(digits.as_bytes());
        Ok(file)
    }
}

fn corners(area: &Rect) -> Object {
    let corners = [area.left(), area.bottom(), area.right(), area.top()];
    Object::Array(corners.map(Object::Real).to_vec())
}

fn text(text: &str) -> Object {
    Object::String(PdfString::from_text(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::appearances;
    use crate::mark::Strokes;
    use crate::test_pdf::pdf;
    use std::time::UNIX_EPOCH;

    /// Its signature is how many bytes there are, and their sum.
    struct Counter {
        max_len: usize,
    }

    impl Signer for Counter {
        fn name(&self) -> String {
            "Ana Peña".into()
        }

        fn max_len(&self) -> usize {
            self.max_len
        }

        fn sign(&self, data: [&[u8]; 2]) -> std::result::Result<Vec<u8>, String> {
            Ok(count(data))
        }
    }

    fn count(data: [&[u8]; 2]) -> Vec<u8> {
        let sum: u64 = data
            .iter()
            .copied()
            .flatten()
            .map(|byte| u64::from(*byte))
            .sum();
        let length = (data[0].len() + data[1].len()) as u64;
        [length.to_be_bytes(), sum.to_be_bytes()].concat()
    }

    fn sign(
        doc: &Document,
        mark: &Mark,
        signer: Option<&dyn Signer>,
    ) -> std::result::Result<Vec<u8>, SignError> {
        let pages = doc.pages().expect("pages");
        doc.signed(&Signature {
            mark,
            page: &pages[0],
            area: Rect::from_corners(10.0, 20.0, 60.0, 50.0).expect("finite"),
            moment: Moment::from(UNIX_EPOCH),
            signer,
        })
    }

    fn strokes() -> Mark {
        let lines = vec![vec![(0.0, 0.0), (20.0, 10.0)]];
        let strokes = Strokes::new(lines, 1.0).expect("lines");
        Mark::new(Some(Drawing::Strokes(strokes)), Vec::new()).expect("something")
    }

    fn document(catalog: &str, page: &str, others: &[&str]) -> Vec<u8> {
        let catalog = format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>");
        let page = format!("<< /Type /Page /Parent 2 0 R {page} >>");
        let pages = "<< /Type /Pages /Kids [3 0 R] /Count 1 >>";
        let mut objects = vec![&catalog[..], pages, &page];
        objects.extend(others);
        pdf(&objects)
    }

    fn open(bytes: Vec<u8>) -> Document {
        Document::from_bytes(bytes).expect("should open")
    }

    /// The fields of the form, which must say what they are signed with.
    fn check_signatures(bytes: &[u8], doc: &Document) -> Vec<String> {
        let catalog = doc.catalog().expect("a catalog");
        let form = sub_dictionary(doc, &catalog, "AcroForm");
        assert_eq!(form.get("SigFlags"), Some(&Object::Integer(3)));
        let Object::Array(fields) = entry(doc, &form, "Fields") else {
            panic!("no fields");
        };
        let fields = fields.iter().filter_map(|field| {
            let Ok(Object::Dictionary(field)) = doc.resolve(field) else {
                panic!("not a field");
            };
            let Object::String(name) = entry(doc, &field, "T") else {
                panic!("no name");
            };
            let value = sub_dictionary(doc, &field, "V");
            let Object::Array(range) = entry(doc, &value, "ByteRange") else {
                return None;
            };
            let range: Vec<usize> = range
                .iter()
                .map(|number| match number {
                    Object::Integer(number) => usize::try_from(*number).expect("an offset"),
                    other => panic!("{other:?} is not a number"),
                })
                .collect();
            let end = range[2] + range[3];
            let signed = [&bytes[..range[1]], &bytes[range[2]..end]];
            let Object::String(contents) = entry(doc, &value, "Contents") else {
                panic!("no signature");
            };
            assert!(contents.as_bytes().starts_with(&count(signed)));
            assert_eq!(bytes[range[1]], b'<');
            assert_eq!(bytes[range[2] - 1], b'>');
            let Object::String(signer) = entry(doc, &value, "Name") else {
                panic!("nobody signs");
            };
            assert_eq!(signer.to_text(), "Ana Peña");
            Some(name.to_text())
        });
        fields.collect()
    }

    #[test]
    fn a_drawing_is_added_to_the_page() {
        let old = "/Annots 4 0 R";
        let bytes = document("", old, &["[5 0 R]", "<< /Subtype /Link >>"]);
        let signed = sign(&open(bytes.clone()), &strokes(), None).expect("signed");
        assert!(signed.starts_with(&bytes));
        let doc = open(signed);
        let pages = doc.pages().expect("pages");
        let seen = appearances(&doc, &pages[0]);
        assert_eq!(seen.len(), 1);
        assert_eq!((seen[0].area.left(), seen[0].area.top()), (10.0, 50.0));
        let form = doc
            .stream(&Object::Reference(seen[0].form))
            .expect("readable");
        let content = doc.decode_stream(&form.expect("a form")).expect("good");
        assert!(content.starts_with(b"q "));
        assert_eq!(crate::annotations::annotations(&doc, &pages[0]).len(), 2);
        // Nobody signed it with a certificate.
        assert!(doc.catalog().expect("a catalog").get("AcroForm").is_none());
    }

    #[test]
    fn a_certificate_signs_everything_but_its_signature() {
        let field = "<< /T (Firma1) >>";
        for (catalog, others) in [
            ("", vec![]),
            ("/AcroForm << /Fields [4 0 R] >>", vec![field]),
            (
                "/AcroForm 5 0 R",
                vec![field, "<< /Fields 6 0 R >>", "[4 0 R]"],
            ),
        ] {
            let first = if others.is_empty() { 1 } else { 2 };
            let bytes = document(catalog, "", &others);
            let signer = Counter { max_len: 20 };
            let once = sign(&open(bytes), &strokes(), Some(&signer)).expect("signed");
            let doc = open(once.clone());
            assert_eq!(check_signatures(&once, &doc), [format!("Firma{first}")]);
            // Somebody else can sign after.
            let twice = sign(&doc, &strokes(), Some(&signer)).expect("signed");
            assert!(twice.starts_with(&once));
            let names = [first, first + 1].map(|number| format!("Firma{number}"));
            assert_eq!(check_signatures(&twice, &open(twice.clone())), names);
        }
    }

    #[test]
    fn an_encrypted_file_can_be_signed() {
        let bytes = include_bytes!("../assets/test/aes_256.pdf").to_vec();
        let doc = Document::open(bytes, "abrir").expect("should open");
        let signed = sign(&doc, &strokes(), Some(&Counter { max_len: 16 })).expect("signed");
        let doc = Document::open(signed.clone(), "abrir").expect("should open");
        assert_eq!(check_signatures(&signed, &doc), ["Firma1"]);
    }

    #[test]
    fn what_cannot_be_signed_says_why() {
        let doc = open(document("", "", &[]));
        let short = sign(&doc, &strokes(), Some(&Counter { max_len: 15 }));
        assert!(matches!(short, Err(SignError::Signer(_))));
        let certified = |changes: u8| {
            let rule = format!("<< /TransformParams << /P {changes} >> >>");
            let catalog = format!("/Perms << /DocMDP << /Reference [{rule}] >> >>");
            sign(&open(document(&catalog, "", &[])), &strokes(), None)
        };
        assert_eq!(certified(1), Err(SignError::Forbidden));
        assert!(certified(2).is_ok());
    }
}
