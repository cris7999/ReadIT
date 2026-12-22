//! The PDF object model (ISO 32000-2 §7.3). Terms follow `docs/GLOSSARY.md`.

use std::collections::HashMap;

/// Identity of an indirect object: the `12 0` in `12 0 obj` and `12 0 R`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectId {
    pub number: u32,
    pub generation: u16,
}

impl ObjectId {
    pub fn new(number: u32, generation: u16) -> Self {
        Self { number, generation }
    }
}

/// A name such as `/Type`: stored without the slash, with `#xx` escapes decoded.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(Vec<u8>);

impl Name {
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl From<&str> for Name {
    fn from(s: &str) -> Self {
        Self::new(s.as_bytes())
    }
}

/// The bytes of a string object, after escape or hex decoding.
/// The text encoding is not interpreted at this level.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PdfString(Vec<u8>);

impl PdfString {
    /// A string for people, in plain ASCII if it is enough and in UTF-16 if
    /// not.
    pub fn from_text(text: &str) -> Self {
        if text.bytes().all(|byte| matches!(byte, b' '..=b'~')) {
            return Self::new(text);
        }
        let units = [0xFEFF].into_iter().chain(text.encode_utf16());
        Self(units.flat_map(u16::to_be_bytes).collect())
    }

    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The string read as a text string (metadata, bookmarks...): UTF-16BE
    /// or UTF-8 with a byte order mark, PDFDocEncoding otherwise.
    pub fn to_text(&self) -> String {
        crate::text::decode_text(&self.0)
    }
}

/// A mapping from names to objects, written `<< ... >>`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Dictionary(HashMap<Name, Object>);

impl Dictionary {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, key: Name, value: Object) {
        self.0.insert(key, value);
    }

    pub fn get(&self, key: &str) -> Option<&Object> {
        self.0.get(&Name::from(key))
    }

    /// Whether `/Type` is the name `type_name`, as in `/Type /XRef`.
    pub fn has_type(&self, type_name: &str) -> bool {
        matches!(self.get("Type"), Some(Object::Name(name)) if name.as_bytes() == type_name.as_bytes())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Name, &Object)> {
        self.0.iter()
    }

    /// The same with other bytes in its strings, also in those inside, as
    /// encryption needs: the bytes of a signature are never encrypted.
    pub(crate) fn map_strings(self, change: &dyn Fn(&[u8]) -> Vec<u8>) -> Self {
        let is_signature = self.get("ByteRange").is_some();
        let is_kept = |name: &Name| is_signature && name.as_bytes() == b"Contents";
        let entries = self.0.into_iter().map(|(name, value)| {
            let value = if is_kept(&name) {
                value
            } else {
                value.map_strings(change)
            };
            (name, value)
        });
        Self(entries.collect())
    }
}

/// A stream: a dictionary plus raw bytes, still encoded by its `/Filter`.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub dict: Dictionary,
    pub data: Vec<u8>,
}

/// The body of an indirect object: a direct object or a stream.
#[derive(Debug, Clone, PartialEq)]
pub enum IndirectValue {
    Object(Object),
    Stream(Stream),
}

/// A direct PDF object. Streams are not here on purpose: a stream can only
/// be the body of an indirect object, so it cannot appear inside an array or
/// a dictionary.
#[derive(Debug, Clone, PartialEq)]
pub enum Object {
    Null,
    Boolean(bool),
    Integer(i64),
    Real(f64),
    String(PdfString),
    Name(Name),
    Array(Vec<Object>),
    Dictionary(Dictionary),
    Reference(ObjectId),
}

impl Object {
    /// See [`Dictionary::map_strings`].
    pub(crate) fn map_strings(self, change: &dyn Fn(&[u8]) -> Vec<u8>) -> Self {
        match self {
            Object::String(string) => Object::String(PdfString::new(change(string.as_bytes()))),
            Object::Array(items) => {
                let items = items.into_iter().map(|item| item.map_strings(change));
                Object::Array(items.collect())
            }
            Object::Dictionary(dict) => Object::Dictionary(dict.map_strings(change)),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_type_compares_the_type_entry_by_name() {
        let mut dict = Dictionary::new();
        assert!(!dict.has_type("XRef"));
        dict.insert(Name::new("Type"), Object::Name(Name::new("XRef")));
        assert!(dict.has_type("XRef"));
        assert!(!dict.has_type("ObjStm"));
        dict.insert(Name::new("Type"), Object::String(PdfString::new("XRef")));
        assert!(!dict.has_type("XRef"));
    }

    #[test]
    fn strings_are_changed_everywhere_but_in_a_signature() {
        let read = |text: &str| crate::parser::parse_object(text.as_bytes()).expect("an object");
        let object = read("[(a) << /A (b) /B [1 (c)] >> << /ByteRange [] /Contents (d) /M (e) >>]");
        let changed = object.map_strings(&|bytes| bytes.to_ascii_uppercase());
        let expected = "[(A) << /A (B) /B [1 (C)] >> << /ByteRange [] /Contents (d) /M (E) >>]";
        assert_eq!(changed, read(expected));
    }

    #[test]
    fn strings_give_their_bytes_and_their_text() {
        let string = PdfString::new(b"caf\xE9".to_vec());
        assert_eq!(string.as_bytes(), b"caf\xE9");
        assert_eq!(string.to_text(), "caf\u{e9}");
    }

    #[test]
    fn a_dictionary_lists_its_entries() {
        let mut dict = Dictionary::new();
        assert!(dict.is_empty());
        dict.insert(Name::new("A"), Object::Integer(1));
        dict.insert(Name::new("B"), Object::Null);
        assert!(!dict.is_empty());
        assert_eq!(dict.len(), 2);
        let mut entries: Vec<_> = dict.iter().collect();
        entries.sort_by_key(|(name, _)| name.as_bytes().to_vec());
        assert_eq!(
            entries,
            [
                (&Name::new("A"), &Object::Integer(1)),
                (&Name::new("B"), &Object::Null)
            ]
        );
    }
}
