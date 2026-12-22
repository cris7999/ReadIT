//! A PDF document: the entry point of the crate (ISO 32000-2 §7.5).

use std::sync::OnceLock;

use crate::encryption::Decryptor;
use crate::error::{Error, ErrorKind, Result};
use crate::filter;
use crate::image::ImageData;
use crate::object::{Dictionary, IndirectValue, Object, ObjectId, Stream};
use crate::object_stream::{ObjectStream, ObjectStreams};
use crate::page::Page;
use crate::page_tree::collect_pages;
use crate::parser::{parse_indirect, parse_indirect_with};
use crate::rebuild::rebuild_xref;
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
    /// The table rebuilt from the objects in the file, once one is needed.
    rebuilt: OnceLock<Xref>,
    object_streams: ObjectStreams,
    /// Only of encrypted files.
    decryptor: Option<Decryptor>,
    is_rebuilt: bool,
}

/// Whether the length of a stream may be inside an object stream.
#[derive(Clone, Copy, PartialEq)]
enum Lengths {
    Anywhere,
    /// Not for object streams themselves: one could need another without end.
    Unpacked,
}

impl Document {
    /// Reads the header and the cross-reference table of `bytes`. If the
    /// table cannot be read, or does not lead to the pages, it is rebuilt
    /// from the objects in the file. An encrypted file opens if its password
    /// is empty: then it only asks not to be changed.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        Self::open(bytes, "")
    }

    /// Like [`Document::from_bytes`], for a file that may be encrypted with
    /// `password`, that of the user or that of the owner. If it is another
    /// one, the error is [`ErrorKind::PasswordNeeded`].
    pub fn open(bytes: Vec<u8>, password: &str) -> Result<Self> {
        let version = read_header(&bytes)?;
        let (xref, error) = match load_xref(&bytes) {
            Ok(xref) => (xref, None),
            Err(error) => (Xref::default(), Some(error)),
        };
        let mut doc = Self {
            bytes,
            version,
            xref,
            rebuilt: OnceLock::new(),
            object_streams: ObjectStreams::new(filter::MAX_DECODED),
            decryptor: None,
            is_rebuilt: false,
        };
        let error = error.or(match doc.unlock(password) {
            // The table may be right where it leads to the encryption.
            Err(error) if error.kind == ErrorKind::InvalidEncryption => Some(error),
            Err(error) => return Err(error),
            Ok(()) => None,
        });
        if (error.is_none() && doc.has_page_tree()) || doc.use_rebuilt_xref(password)? {
            return Ok(doc);
        }
        error.map_or(Ok(doc), Err)
    }

    /// Finds the key of an encrypted file.
    fn unlock(&mut self, password: &str) -> Result<()> {
        let is_encrypted = !matches!(self.trailer().get("Encrypt"), None | Some(Object::Null));
        if is_encrypted && self.decryptor.is_none() {
            self.decryptor = Some(Decryptor::unlock(self, password)?);
        }
        Ok(())
    }

    /// Whether the catalog can be read and points to a dictionary of pages.
    fn has_page_tree(&self) -> bool {
        let pages = self
            .catalog()
            .and_then(|catalog| self.resolve(catalog.get("Pages").unwrap_or(&Object::Null)));
        matches!(pages, Ok(Object::Dictionary(_)))
    }

    /// Replaces the cross-reference table with a rebuilt one, if that one
    /// leads to the pages. Returns whether it does.
    fn use_rebuilt_xref(&mut self, password: &str) -> Result<bool> {
        let rebuilt = self.rebuilt.take();
        let rebuilt = rebuilt.unwrap_or_else(|| rebuild_xref(&self.bytes, self.decryptor.as_ref()));
        let original = std::mem::replace(&mut self.xref, rebuilt);
        self.object_streams = ObjectStreams::new(filter::MAX_DECODED);
        if self.decryptor.is_none() {
            self.unlock(password)?;
            if self.decryptor.is_some() {
                self.xref = rebuild_xref(&self.bytes, self.decryptor.as_ref());
            }
        }
        let works = self.has_page_tree();
        self.is_rebuilt = works;
        if !works {
            self.xref = original;
            self.object_streams = ObjectStreams::new(filter::MAX_DECODED);
        }
        Ok(works)
    }

    /// Whether something encrypted cannot be read: only what is attached.
    pub(crate) fn is_partial(&self) -> bool {
        self.decryptor.as_ref().is_some_and(Decryptor::is_partial)
    }

    pub(crate) fn decryptor(&self) -> Option<&Decryptor> {
        self.decryptor.as_ref()
    }

    /// Whether the table of the file was broken, and this is another one.
    pub(crate) fn is_rebuilt(&self) -> bool {
        self.is_rebuilt
    }

    /// The whole file.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn xref(&self) -> &Xref {
        &self.xref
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
        match self.xref.get(id.number) {
            Some(XrefEntry::Compressed { stream, index }) if id.generation == 0 => {
                self.packed(id.number, stream, index).map(Some)
            }
            Some(XrefEntry::Compressed { .. }) => Ok(None),
            _ => self.unpacked(id, Lengths::Anywhere),
        }
    }

    /// Like `get`, for what reading an object stream needs. Another packed
    /// object is an error: it could need that same stream, without end.
    fn get_unpacked(&self, id: ObjectId) -> Result<Option<IndirectValue>> {
        self.unpacked(id, Lengths::Unpacked)
    }

    fn unpacked(&self, id: ObjectId, lengths: Lengths) -> Result<Option<IndirectValue>> {
        match self.xref.get(id.number) {
            Some(XrefEntry::InUse { offset, generation }) if generation == id.generation => self
                .parse_at(id, offset, lengths)
                .or_else(|error| self.parse_where_found(id, lengths).ok_or(error))
                .map(Some),
            Some(XrefEntry::Compressed { .. }) => {
                Err(Error::new(0, ErrorKind::InvalidObjectStream))
            }
            _ => Ok(None),
        }
    }

    fn parse_at(&self, id: ObjectId, offset: usize, lengths: Lengths) -> Result<IndirectValue> {
        let find_length = |id| self.length(id, lengths);
        let (found, value) = parse_indirect_with(&self.bytes, offset, &find_length)?;
        if found != id {
            return Err(Error::new(offset, ErrorKind::ObjectIdMismatch));
        }
        Ok(match &self.decryptor {
            Some(decryptor) => decryptor.read(id, value),
            None => value,
        })
    }

    /// The integer `id`, which is the length of a stream.
    fn length(&self, id: ObjectId, lengths: Lengths) -> Option<i64> {
        let value = match self.xref.get(id.number)? {
            XrefEntry::InUse { offset, .. } => {
                let (found, value) = parse_indirect(&self.bytes, offset).ok()?;
                (found == id).then_some(value)?
            }
            XrefEntry::Compressed { stream, index } if lengths == Lengths::Anywhere => {
                self.packed(id.number, stream, index).ok()?
            }
            _ => return None,
        };
        match value {
            IndirectValue::Object(Object::Integer(length)) => Some(length),
            _ => None,
        }
    }

    /// Object `id`, looked for in the whole file (once) because the
    /// cross-reference table has a wrong offset for it.
    fn parse_where_found(&self, id: ObjectId, lengths: Lengths) -> Option<IndirectValue> {
        let rebuild = || rebuild_xref(&self.bytes, self.decryptor.as_ref());
        let rebuilt = self.rebuilt.get_or_init(rebuild);
        match rebuilt.get(id.number) {
            Some(XrefEntry::InUse { offset, .. }) => self.parse_at(id, offset, lengths).ok(),
            _ => None,
        }
    }

    /// Object `number`, packed as object `index` of object stream `stream`.
    fn packed(&self, number: u32, stream: u32, index: u32) -> Result<IndirectValue> {
        self.object_streams
            .get_or_load(stream, || self.object_stream(stream))?
            .object(number, index)
            .map(IndirectValue::Object)
    }

    /// Object stream `number`, which must itself be an ordinary (not packed)
    /// stream object.
    fn object_stream(&self, number: u32) -> Result<ObjectStream> {
        let id = ObjectId::new(number, 0);
        let Some(IndirectValue::Stream(stream)) = self.get_unpacked(id)? else {
            return Err(Error::new(0, ErrorKind::InvalidObjectStream));
        };
        let resolve = |object: &Object| self.resolve_with(object, |id| self.get_unpacked(id));
        let data = filter::decode_stream(&stream, &resolve)?;
        ObjectStream::new(&stream.dict, data)
    }

    /// `object` itself, or what its chain of references points to. A missing
    /// object reads as `null`. Streams are rejected: use them where a stream
    /// is expected.
    pub fn resolve(&self, object: &Object) -> Result<Object> {
        self.resolve_with(object, |id| self.get(id))
    }

    /// `resolve`, reading each object with `get`.
    fn resolve_with(
        &self,
        object: &Object,
        get: impl Fn(ObjectId) -> Result<Option<IndirectValue>>,
    ) -> Result<Object> {
        let mut current = object.clone();
        for _ in 0..MAX_REFERENCE_CHAIN {
            let Object::Reference(id) = current else {
                return Ok(current);
            };
            current = match get(id)? {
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

    /// The document information dictionary (`/Info`: title, author...);
    /// empty when the file has none.
    pub fn info(&self) -> Result<Dictionary> {
        match self
            .trailer()
            .get("Info")
            .map(|info| self.resolve(info))
            .transpose()?
        {
            None | Some(Object::Null) => Ok(Dictionary::new()),
            Some(Object::Dictionary(info)) => Ok(info),
            Some(_) => Err(Error::new(0, ErrorKind::InvalidInfo)),
        }
    }

    /// Whether the file is encrypted (`/Encrypt`), though here it is read as
    /// if it were not.
    pub fn is_encrypted(&self) -> bool {
        self.decryptor.is_some()
    }

    /// Every page, in order, with inherited attributes applied.
    pub fn pages(&self) -> Result<Vec<Page>> {
        collect_pages(self)
    }

    /// The content stream of `page`: what draws it. The parts of a split
    /// content are joined by a line break, as the format says.
    pub fn page_content(&self, page: &Page) -> Result<Vec<u8>> {
        self.joined_content(&page.contents, filter::MAX_DECODED)
    }

    /// The streams of `/Contents`, joined; at most `max_size` bytes, since
    /// a small file may name the same large stream many times.
    fn joined_content(&self, contents: &Object, max_size: usize) -> Result<Vec<u8>> {
        let mut joined = Vec::new();
        for part in self.content_parts(contents)? {
            let Some(stream) = self.stream(&part)? else {
                continue;
            };
            joined.extend(self.decode_stream(&stream)?);
            joined.push(b'\n');
            if joined.len() > max_size {
                return Err(Error::new(0, ErrorKind::DecodedTooLarge));
            }
        }
        Ok(joined)
    }

    /// `/Contents` is one stream or an array, direct or not, of them.
    fn content_parts(&self, contents: &Object) -> Result<Vec<Object>> {
        if self.stream(contents)?.is_some() {
            return Ok(vec![contents.clone()]);
        }
        Ok(match self.resolve(contents)? {
            Object::Array(parts) => parts,
            _ => Vec::new(),
        })
    }

    /// The stream `object` refers to, or `None` if it is anything else.
    pub fn stream(&self, object: &Object) -> Result<Option<Stream>> {
        let Object::Reference(id) = object else {
            return Ok(None);
        };
        Ok(match self.get(*id)? {
            Some(IndirectValue::Stream(stream)) => Some(stream),
            _ => None,
        })
    }

    /// The data of `stream`, with its `/Filter` chain applied.
    pub fn decode_stream(&self, stream: &Stream) -> Result<Vec<u8>> {
        filter::decode_stream(stream, &|object| self.resolve(object))
    }

    /// The data of the image `stream`, with its `/Filter` chain applied
    /// except for a last filter that is an image format.
    pub fn decode_image(&self, stream: &Stream) -> Result<ImageData> {
        filter::decode_image(stream, &|object| self.resolve(object))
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
    use crate::image::{ImageCodec, ImageFormat};
    use crate::object::PdfString;
    use crate::test_pdf::{modern_pdf, offset_of, pdf, pdf_with_trailer, raw_xref_stream, update};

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
        let mut encoder = weezl::encode::Encoder::with_tiff_size_switch(weezl::BitOrder::Msb, 8);
        let lzw = encoder.encode(b"data").expect("should encode");
        let cases = [
            ("<< >>", b"data".to_vec()),
            ("<< /Filter /FlateDecode >>", zlib.clone()),
            ("<< /Filter /Fl >>", zlib.clone()),
            ("<< /Filter [/FlateDecode /Fl] >>", twice),
            ("<< /Filter /AHx >>", b"64617461".to_vec()),
            ("<< /Filter /RunLengthDecode >>", b"\x03data".to_vec()),
            ("<< /Filter /LZWDecode >>", lzw.clone()),
            ("<< /Filter /LZW /DecodeParms << /EarlyChange 0 >> >>", lzw),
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
            "<< /Filter /Crypt >>",
            "<< /Filter /DCTDecode >>",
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
    fn decode_image_leaves_the_last_filter_if_only_images_have_it() {
        let doc = open(two_objects());
        let read = |dict: &str, data: &[u8]| -> Result<_> {
            let image = doc.decode_image(&stream(dict, data))?;
            Ok((image.data, image.codec))
        };
        let codec = |format, parms| {
            let parms = stream(parms, b"").dict;
            Some(ImageCodec { format, parms })
        };
        assert_eq!(
            read("<< /Filter /AHx >>", b"4142"),
            Ok((b"AB".into(), None))
        );
        assert_eq!(
            read("<< /Filter [/AHx /DCT] >>", b"4142"),
            Ok((b"AB".into(), codec(ImageFormat::Jpeg, "<< >>")))
        );
        assert_eq!(
            read(
                "<< /Filter /CCITTFaxDecode /DecodeParms << /K -1 >> >>",
                b"x"
            ),
            Ok((b"x".into(), codec(ImageFormat::Fax, "<< /K -1 >>")))
        );
        for (name, format) in [
            ("JPXDecode", ImageFormat::Jpeg2000),
            ("JBIG2Decode", ImageFormat::Jbig2),
        ] {
            let (_, found) = read(&format!("<< /Filter /{name} >>"), b"").expect("known");
            assert_eq!(found, codec(format, "<< >>"));
        }
        let error = read("<< /Filter [/DCT /AHx] >>", b"").expect_err("not the last one");
        assert_eq!(error.kind, ErrorKind::UnsupportedFilter);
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

    #[test]
    fn get_reads_objects_packed_in_an_object_stream() {
        let doc = open(modern_pdf(
            &["<< /Type /Catalog >>"],
            &["(a)", "<< /K 7 >>"],
        ));
        assert_eq!(
            doc.get(ObjectId::new(2, 0)),
            Ok(Some(IndirectValue::Object(string("a"))))
        );
        let Ok(Some(IndirectValue::Object(Object::Dictionary(dict)))) =
            doc.get(ObjectId::new(3, 0))
        else {
            panic!("object 3 should be a dictionary");
        };
        assert_eq!(dict.get("K"), Some(&Object::Integer(7)));
        assert_eq!(doc.get(ObjectId::new(2, 1)), Ok(None));
    }

    #[test]
    fn pages_can_live_in_object_streams() {
        let doc = open(modern_pdf(
            &["<< /Type /Catalog /Pages 2 0 R >>"],
            &[
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
                "<< /Type /Page /Rotate 90 >>",
            ],
        ));
        let pages = doc.pages().expect("should have pages");
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].id, ObjectId::new(3, 0));
    }

    #[test]
    fn page_content_joins_its_streams() {
        let content = |contents: &str| {
            let page = format!("<< /Type /Page {contents} >>");
            let doc = open(pdf(&[
                "<< /Type /Catalog /Pages 2 0 R >>",
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
                &page,
                "<< /Length 1 >>\nstream\nq\nendstream",
                "<< /Length 1 >>\nstream\nQ\nendstream",
                "[4 0 R 5 0 R]",
            ]));
            let pages = doc.pages().expect("should have a page");
            doc.page_content(&pages[0]).expect("should have content")
        };
        assert_eq!(content("/Contents 4 0 R"), b"q\n");
        assert_eq!(content("/Contents [4 0 R 9 0 R 5 0 R]"), b"q\nQ\n");
        assert_eq!(content("/Contents 6 0 R"), b"q\nQ\n");
        assert_eq!(content(""), b"");
    }

    #[test]
    fn joined_content_has_a_size_limit() {
        let doc = open(pdf(&["<< /Length 3 >>\nstream\nabc\nendstream"]));
        let part = Object::Reference(ObjectId::new(1, 0));
        let twice = Object::Array(vec![part.clone(), part]);
        assert_eq!(doc.joined_content(&twice, 8), Ok(b"abc\nabc\n".to_vec()));
        let error = doc.joined_content(&twice, 7).expect_err("8 bytes");
        assert_eq!(error.kind, ErrorKind::DecodedTooLarge);
    }

    #[test]
    fn a_compressed_entry_must_point_to_an_object_stream() {
        // Object 1 is the xref stream itself; object 2 claims to be packed in it.
        let rows = [0, 0, 0, 1, 9, 0, 2, 1, 0];
        let error = open(raw_xref_stream("/W [1 1 1] /Size 3", &rows))
            .get(ObjectId::new(2, 0))
            .expect_err("object 1 is an xref stream, not an object stream");
        assert_eq!(error.kind, ErrorKind::InvalidObjectStream);
    }

    /// A file whose trailer has the extra entries `extra`, with object 2
    /// as a possible /Info dictionary.
    fn with_trailer(extra: &str) -> Document {
        open(pdf_with_trailer(
            &["<< /Type /Catalog >>", "<< /Title (Informe) >>"],
            extra,
        ))
    }

    #[test]
    fn info_is_the_dictionary_info_points_to_or_empty() {
        let info = with_trailer("/Info 2 0 R").info().expect("valid info");
        assert_eq!(info.get("Title"), Some(&string("Informe")));
        assert!(with_trailer("").info().expect("no info").is_empty());
        assert!(
            with_trailer("/Info 9 0 R")
                .info()
                .expect("dangling")
                .is_empty()
        );
    }

    #[test]
    fn an_update_that_omits_trailer_entries_keeps_the_older_ones() {
        let base = |extra| pdf_with_trailer(&["<< /Type /Catalog >>", "<< /Title (Old) >>"], extra);
        let doc = open(update(
            base("/Info 2 0 R /ID [(one) (two)]"),
            &[(3, "null")],
        ));
        let info = doc.info().expect("valid info");
        assert_eq!(info.get("Title"), Some(&string("Old")));
        assert!(doc.trailer().get("ID").is_some());
        assert_eq!(doc.trailer().get("Size"), Some(&Object::Integer(100)));
    }

    #[test]
    fn info_that_is_not_a_dictionary_is_rejected() {
        let error = with_trailer("/Info 5")
            .info()
            .expect_err("not a dictionary");
        assert_eq!(error.kind, ErrorKind::InvalidInfo);
    }

    #[test]
    fn an_object_stream_that_needs_itself_is_rejected() {
        // Object 2, the filter of object stream 1, is packed in stream 1.
        let mut bytes = b"%PDF-1.7\n1 0 obj\n<< /Type /ObjStm /N 1 /First 4 /Filter 2 0 R \
            /Length 8 >>\nstream\n2 0 null\nendstream\nendobj\n"
            .to_vec();
        let xref = bytes.len();
        let at = u8::try_from(xref).expect("small file");
        bytes.extend_from_slice(
            b"3 0 obj\n<< /Type /XRef /Size 4 /W [1 1 1] /Length 12 >>\nstream\n",
        );
        bytes.extend_from_slice(&[0, 0, 0, 1, 9, 0, 2, 1, 0, 1, at, 0]);
        bytes.extend_from_slice(
            format!("\nendstream\nendobj\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
        );
        let error = open(bytes)
            .get(ObjectId::new(2, 0))
            .expect_err("reading object 2 needs object 2");
        assert_eq!(error.kind, ErrorKind::InvalidObjectStream);
    }

    #[test]
    fn a_file_without_encryption_says_so() {
        assert!(!with_trailer("/Encrypt null").is_encrypted());
        assert!(!with_trailer("").is_encrypted());
    }

    #[test]
    fn the_length_of_a_stream_may_be_in_another_object() {
        // The data has an `endstream` of its own.
        let stream =
            |length: &str| format!("<< /Length {length} >>\nstream\na endstream b\r\nendstream");
        let catalog = "<< /Type /Catalog >>";
        let read = |doc: Document, number: u32| {
            let stream = doc.stream(&Object::Reference(ObjectId::new(number, 0)));
            stream.expect("readable").expect("a stream").data
        };
        let whole = b"a endstream b\r";
        assert_eq!(
            read(open(pdf(&[catalog, &stream("3 0 R"), "14"])), 2),
            whole
        );
        let packed = modern_pdf(&[catalog, &stream("3 0 R")], &["14"]);
        assert_eq!(read(open(packed), 2), whole);
        for wrong in ["2 0 R", "9 0 R", "1 0 R", "null"] {
            let doc = open(pdf(&[catalog, &stream(wrong)]));
            assert_eq!(read(doc, 2), b"a ", "{wrong}");
        }
    }
}
