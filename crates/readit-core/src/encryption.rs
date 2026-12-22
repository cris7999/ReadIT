//! Encrypted files: the password gives a key, and the key reads the strings
//! and the streams (ISO 32000-2 §7.6).

mod ciphers;

use std::cell::Cell;
use std::collections::HashMap;

use unicode_normalization::UnicodeNormalization;

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::lookup::{entry, sub_dictionary};
use crate::object::{Dictionary, IndirectValue, Name, Object, ObjectId, PdfString, Stream};
use ciphers::{AesKey, BLOCK, md5, rc4, sha256, slow_hash};

/// What old files add to short passwords.
const PADDING: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

/// Most bytes of a password in new files.
const MAX_PASSWORD: usize = 127;

/// Reads what a file has encrypted, once its password is known.
pub(crate) struct Decryptor {
    /// Of the whole file. `None` if only what is attached is encrypted, and
    /// the password is not known: the rest can be read.
    key: Option<Vec<u8>>,
    strings: Method,
    streams: Method,
    /// The methods that a stream may choose by their name.
    named: HashMap<Name, Method>,
    hides_metadata: bool,
}

/// How something is encrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Clear,
    Rc4,
    Aes128,
    Aes256,
}

/// Neither the key nor what depends on it is for logs.
impl std::fmt::Debug for Decryptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decryptor").finish_non_exhaustive()
    }
}

fn invalid() -> Error {
    Error::new(0, ErrorKind::InvalidEncryption)
}

fn unsupported() -> Error {
    Error::new(0, ErrorKind::UnsupportedEncryption)
}

impl Decryptor {
    /// What reads `doc`, which still shows what it has as it is in the file.
    /// The password may be that of the user or that of the owner.
    pub(crate) fn unlock(doc: &Document, password: &str) -> Result<Self> {
        let dict = sub_dictionary(doc, doc.trailer(), "Encrypt");
        if dict.is_empty() {
            return Err(invalid());
        }
        let is_standard = matches!(entry(doc, &dict, "Filter"), Object::Name(name) if name.as_bytes() == b"Standard");
        if !is_standard {
            return Err(unsupported());
        }
        let version = integer(doc, &dict, "V").unwrap_or(0);
        let hides_metadata = entry(doc, &dict, "EncryptMetadata") != Object::Boolean(false);
        let filters = match version {
            1..=3 => Filters::all(Method::Rc4),
            4 | 5 => Filters::read(doc, &dict)?,
            _ => return Err(unsupported()),
        };
        let key = match integer(doc, &dict, "R").ok_or_else(invalid)? {
            revision @ 2..=4 => {
                let old = OldLock::read(doc, &dict, revision, version, hides_metadata)?;
                let mut keys = old_passwords(password).into_iter();
                keys.find_map(|password| old.key(&password))
            }
            revision @ (5 | 6) => {
                NewLock::read(doc, &dict, revision)?.key(&new_password(password))?
            }
            _ => return Err(unsupported()),
        };
        let is_clear = [filters.strings, filters.streams] == [Method::Clear; 2];
        if key.is_none() && !is_clear {
            return Err(Error::new(0, ErrorKind::PasswordNeeded));
        }
        Ok(Self {
            key,
            strings: filters.strings,
            streams: filters.streams,
            named: filters.named,
            hides_metadata,
        })
    }

    /// Whether the password is not known, and some data may be encrypted.
    pub(crate) fn is_partial(&self) -> bool {
        self.key.is_none()
    }

    /// The object `id` as it was before being encrypted.
    pub(crate) fn read(&self, id: ObjectId, value: IndirectValue) -> IndirectValue {
        let read = |bytes: &[u8]| self.decrypt(self.strings, id, bytes);
        match value {
            IndirectValue::Object(object) => IndirectValue::Object(object.map_strings(&read)),
            // The table of objects is needed to find the key.
            IndirectValue::Stream(stream) if stream.dict.has_type("XRef") => {
                IndirectValue::Stream(stream)
            }
            IndirectValue::Stream(Stream { dict, data }) => {
                let (dict, method) = self.stream_method(dict);
                let data = match method {
                    Method::Clear => data,
                    method => self.decrypt(method, id, &data),
                };
                let dict = dict.map_strings(&read);
                IndirectValue::Stream(Stream { dict, data })
            }
        }
    }

    /// How a stream is encrypted. A stream may choose it with a first filter
    /// that is not for its data, and is taken out.
    fn stream_method(&self, mut dict: Dictionary) -> (Dictionary, Method) {
        let is_crypt =
            |name: &Object| matches!(name, Object::Name(name) if name.as_bytes() == b"Crypt");
        let first = |entry: Option<&Object>| match entry {
            Some(Object::Array(items)) => items.first().cloned(),
            other => other.cloned(),
        };
        if first(dict.get("Filter")).as_ref().is_some_and(is_crypt) {
            let parms = first(dict.get("DecodeParms"));
            let chosen = match &parms {
                Some(Object::Dictionary(parms)) => parms.get("Name"),
                _ => None,
            };
            let method = match chosen {
                Some(Object::Name(name)) => self.named.get(name).copied(),
                _ => None,
            };
            for key in ["Filter", "DecodeParms"] {
                let rest = match dict.get(key) {
                    Some(Object::Array(items)) => items.iter().skip(1).cloned().collect(),
                    _ => Vec::new(),
                };
                dict.insert(Name::from(key), Object::Array(rest));
            }
            return (dict, method.unwrap_or(Method::Clear));
        }
        let is_clear = !self.hides_metadata && dict.has_type("Metadata");
        (
            dict,
            if is_clear {
                Method::Clear
            } else {
                self.streams
            },
        )
    }

    fn decrypt(&self, method: Method, id: ObjectId, data: &[u8]) -> Vec<u8> {
        let Some(file_key) = self.key.as_deref() else {
            return data.to_vec();
        };
        match method {
            Method::Clear => data.to_vec(),
            Method::Rc4 => {
                let (key, length) = object_key(file_key, id, b"");
                rc4(&key[..length], data)
            }
            Method::Aes128 => {
                let (key, _) = object_key(file_key, id, b"sAlT");
                AesKey::Short(key).unseal(data)
            }
            Method::Aes256 => match file_key.try_into() {
                Ok(key) => AesKey::Long(key).unseal(data),
                Err(_) => Vec::new(),
            },
        }
    }
}

/// To add things to a file that is already encrypted.
impl Decryptor {
    /// The object `id` as it has to be in the file, which
    /// [`Decryptor::read`] undoes.
    pub(crate) fn write(&self, id: ObjectId, value: IndirectValue) -> Result<IndirectValue> {
        let seal = |object| try_map_strings(object, &|bytes| self.encrypt(self.strings, id, bytes));
        Ok(match value {
            IndirectValue::Object(object) => IndirectValue::Object(seal(object)?),
            IndirectValue::Stream(Stream { dict, data }) => {
                let Object::Dictionary(dict) = seal(Object::Dictionary(dict))? else {
                    return Err(invalid());
                };
                let data = self.encrypt(self.streams, id, &data)?;
                IndirectValue::Stream(Stream { dict, data })
            }
        })
    }

    fn encrypt(&self, method: Method, id: ObjectId, data: &[u8]) -> Result<Vec<u8>> {
        let Some(file_key) = self.key.as_deref() else {
            return Ok(data.to_vec());
        };
        Ok(match method {
            // The same undoes it.
            Method::Clear | Method::Rc4 => self.decrypt(method, id, data),
            Method::Aes128 => {
                let (key, _) = object_key(file_key, id, b"sAlT");
                AesKey::Short(key).seal(random()?, data)
            }
            Method::Aes256 => {
                let key = file_key.try_into().map_err(|_| invalid())?;
                AesKey::Long(key).seal(random()?, data)
            }
        })
    }
}

/// The key of an object in old files, and how many bytes of it count.
fn object_key(file_key: &[u8], id: ObjectId, salt: &[u8]) -> ([u8; 16], usize) {
    let number = &id.number.to_le_bytes()[..3];
    let key = md5(&[file_key, number, &id.generation.to_le_bytes(), salt]);
    (key, (file_key.len() + 5).min(16))
}

/// A password to protect a file: there is something in it.
pub struct Password(Vec<u8>);

impl Password {
    /// `None` if it is empty, which would protect nothing.
    pub fn new(text: &str) -> Option<Self> {
        (!text.is_empty()).then(|| Self(new_password(text)))
    }
}

/// Encrypts a new file with AES-256, as PDF 2.0 says.
pub(crate) struct Encryptor {
    key: [u8; 32],
    password: Vec<u8>,
}

impl Encryptor {
    pub(crate) fn new(password: &Password) -> Result<Self> {
        Ok(Self {
            key: random()?,
            password: password.0.clone(),
        })
    }

    pub(crate) fn object(&self, object: Object) -> Result<Object> {
        try_map_strings(object, &|bytes| self.seal(bytes))
    }

    pub(crate) fn stream(&self, Stream { dict, data }: Stream) -> Result<Stream> {
        let Object::Dictionary(dict) = self.object(Object::Dictionary(dict))? else {
            return Err(invalid());
        };
        let data = self.seal(&data)?;
        Ok(Stream { dict, data })
    }

    fn seal(&self, data: &[u8]) -> Result<Vec<u8>> {
        Ok(AesKey::Long(self.key).seal(random()?, data))
    }

    /// What `/Encrypt` says, to find the key again with the password. It is
    /// the same for the user and for the owner: whoever opens the file can do
    /// everything with it.
    pub(crate) fn dictionary(&self) -> Result<Dictionary> {
        let (user, user_key) = self.lock(&[])?;
        let (owner, owner_key) = self.lock(&user)?;
        // Every permission.
        let permissions = -4i32;
        let mut sealed = [0xFF; BLOCK];
        sealed[..4].copy_from_slice(&permissions.to_le_bytes());
        sealed[8..12].copy_from_slice(b"Tadb");
        sealed[12..].copy_from_slice(&random::<4>()?);
        let sealed = AesKey::Long(self.key).encrypt([0; BLOCK], &sealed);
        let name = |text: &str| Object::Name(Name::from(text));
        let string = |bytes: Vec<u8>| Object::String(PdfString::new(bytes));
        let dictionary = |entries: Vec<(&str, Object)>| {
            let mut dict = Dictionary::new();
            for (key, value) in entries {
                dict.insert(Name::from(key), value);
            }
            dict
        };
        let filter = dictionary(vec![
            ("CFM", name("AESV3")),
            ("AuthEvent", name("DocOpen")),
            ("Length", Object::Integer(32)),
        ]);
        let filters = dictionary(vec![("StdCF", Object::Dictionary(filter))]);
        Ok(dictionary(vec![
            ("Filter", name("Standard")),
            ("V", Object::Integer(5)),
            ("R", Object::Integer(6)),
            ("Length", Object::Integer(256)),
            ("P", Object::Integer(permissions.into())),
            ("U", string(user)),
            ("UE", string(user_key)),
            ("O", string(owner)),
            ("OE", string(owner_key)),
            ("Perms", string(sealed)),
            ("CF", Object::Dictionary(filters)),
            ("StmF", name("StdCF")),
            ("StrF", name("StdCF")),
        ]))
    }

    /// What checks the password, and the key of the file closed with it. See
    /// [`NewLock`].
    fn lock(&self, user: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
        let salts: [u8; 16] = random()?;
        let (to_check, to_open) = salts.split_at(8);
        let mut lock = slow_hash(&self.password, to_check, user).to_vec();
        lock.extend_from_slice(&salts);
        let key = AesKey::Long(slow_hash(&self.password, to_open, user));
        Ok((lock, key.encrypt([0; BLOCK], &self.key)))
    }
}

/// `object` with other bytes in its strings, unless one fails.
fn try_map_strings(object: Object, change: &dyn Fn(&[u8]) -> Result<Vec<u8>>) -> Result<Object> {
    let failure = Cell::new(None);
    let change = |bytes: &[u8]| {
        change(bytes).unwrap_or_else(|error| {
            failure.set(Some(error));
            Vec::new()
        })
    };
    let object = object.map_strings(&change);
    failure.take().map_or(Ok(object), Err)
}

/// Random bytes, as good for keys as the system has.
pub(crate) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| Error::new(0, ErrorKind::NoRandomness))?;
    Ok(bytes)
}

/// The methods of `/CF`, and which ones strings and streams use.
struct Filters {
    strings: Method,
    streams: Method,
    named: HashMap<Name, Method>,
}

impl Filters {
    fn all(method: Method) -> Self {
        Self {
            strings: method,
            streams: method,
            named: HashMap::new(),
        }
    }

    fn read(doc: &Document, dict: &Dictionary) -> Result<Self> {
        let filters = sub_dictionary(doc, dict, "CF");
        let mut named = HashMap::new();
        for (name, _) in filters.iter() {
            let filter = sub_dictionary(doc, &filters, &String::from_utf8_lossy(name.as_bytes()));
            let method = match entry(doc, &filter, "CFM") {
                Object::Name(method) => match method.as_bytes() {
                    b"V2" => Method::Rc4,
                    b"AESV2" => Method::Aes128,
                    b"AESV3" => Method::Aes256,
                    b"None" => Method::Clear,
                    _ => return Err(unsupported()),
                },
                _ => Method::Clear,
            };
            named.insert(name.clone(), method);
        }
        let used = |key: &str| match entry(doc, dict, key) {
            Object::Name(name) => named.get(&name).copied().unwrap_or(Method::Clear),
            _ => Method::Clear,
        };
        Ok(Self {
            strings: used("StrF"),
            streams: used("StmF"),
            named,
        })
    }
}

/// From bits to bytes: from 5 to 16.
fn key_length(bits: i64) -> Result<usize> {
    let length = usize::try_from(bits / 8).map_err(|_| invalid())?;
    let is_valid = bits % 8 == 0 && (5..=16).contains(&length);
    is_valid.then_some(length).ok_or_else(invalid)
}

fn integer(doc: &Document, dict: &Dictionary, key: &str) -> Option<i64> {
    match entry(doc, dict, key) {
        Object::Integer(value) => Some(value),
        _ => None,
    }
}

fn string(doc: &Document, dict: &Dictionary, key: &str) -> Result<Vec<u8>> {
    match entry(doc, dict, key) {
        Object::String(string) => Ok(string.as_bytes().to_vec()),
        _ => Err(invalid()),
    }
}

/// The first part of `/ID`; many files that need none have none.
fn file_id(doc: &Document) -> Vec<u8> {
    match entry(doc, doc.trailer(), "ID") {
        Object::Array(parts) => match parts.first() {
            Some(Object::String(id)) => id.as_bytes().to_vec(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// `password` in the encodings that old files may have used.
fn old_passwords(password: &str) -> Vec<Vec<u8>> {
    let latin: Option<Vec<u8>> = password.chars().map(|c| u8::try_from(c).ok()).collect();
    let utf8 = password.as_bytes().to_vec();
    latin.into_iter().chain([utf8]).collect()
}

/// `password` as new files write it.
fn new_password(password: &str) -> Vec<u8> {
    let mut bytes: Vec<u8> = password.nfkc().collect::<String>().into();
    bytes.truncate(MAX_PASSWORD);
    bytes
}

/// What checks the password up to PDF 1.7: revisions 2 to 4.
struct OldLock {
    /// Whether it is of revision 2, simpler than the others.
    is_first: bool,
    key_length: usize,
    owner: Vec<u8>,
    user: Vec<u8>,
    permissions: u32,
    file_id: Vec<u8>,
    has_clear_metadata: bool,
}

impl OldLock {
    fn read(
        doc: &Document,
        dict: &Dictionary,
        revision: i64,
        version: i64,
        hides_metadata: bool,
    ) -> Result<Self> {
        let bits = match version {
            1 => 40,
            4 => 128,
            _ => integer(doc, dict, "Length").unwrap_or(40),
        };
        Ok(Self {
            is_first: revision == 2,
            key_length: key_length(bits)?,
            owner: string(doc, dict, "O")?,
            user: string(doc, dict, "U")?,
            permissions: integer(doc, dict, "P").ok_or_else(invalid)? as u32,
            file_id: file_id(doc),
            has_clear_metadata: revision == 4 && !hides_metadata,
        })
    }

    /// The key of the file, if the password is right.
    fn key(&self, password: &[u8]) -> Option<Vec<u8>> {
        let from_owner = self.user_password(password);
        self.key_of_user(password)
            .or_else(|| self.key_of_user(&from_owner))
    }

    fn key_of_user(&self, password: &[u8]) -> Option<Vec<u8>> {
        let clear: &[u8] = if self.has_clear_metadata {
            &[0xFF; 4]
        } else {
            &[]
        };
        let owner = &self.owner[..self.owner.len().min(32)];
        let hash = md5(&[
            &padded(password),
            owner,
            &self.permissions.to_le_bytes(),
            &self.file_id,
            clear,
        ]);
        let key = self.repeat(hash);
        let (expected, checked) = if self.is_first {
            (rc4(&key, &PADDING), 32)
        } else {
            let hash = md5(&[&PADDING, &self.file_id]);
            let seal = |data: Vec<u8>, round: u8| rc4(&changed(&key, round), &data);
            ((0..20).fold(hash.to_vec(), seal), 16)
        };
        let is_right = self.user.get(..checked)? == &expected[..checked];
        is_right.then_some(key)
    }

    /// The password of the user, as that of the owner tells it.
    fn user_password(&self, owner: &[u8]) -> Vec<u8> {
        let key = self.repeat(md5(&[&padded(owner)]));
        let sealed = self.owner[..self.owner.len().min(32)].to_vec();
        if self.is_first {
            return rc4(&key, &sealed);
        }
        let open = |data: Vec<u8>, round: u8| rc4(&changed(&key, round), &data);
        (0..20).rev().fold(sealed, open)
    }

    /// A key from a hash, which later revisions make slower to guess.
    fn repeat(&self, mut hash: [u8; 16]) -> Vec<u8> {
        if !self.is_first {
            for _ in 0..50 {
                hash = md5(&[&hash[..self.key_length]]);
            }
        }
        hash[..self.key_length].to_vec()
    }
}

fn padded(password: &[u8]) -> [u8; 32] {
    let mut bytes = password.iter().chain(&PADDING);
    std::array::from_fn(|_| bytes.next().copied().unwrap_or(0))
}

fn changed(key: &[u8], round: u8) -> Vec<u8> {
    key.iter().map(|byte| byte ^ round).collect()
}

/// What checks the password since PDF 2.0, and just before: revisions 5
/// and 6. Each of `/U` and `/O` has a hash, what goes with the password to
/// check it, and what goes with it to open the key.
struct NewLock {
    /// Whether its hash is slow to guess: revision 5 forgot that.
    is_slow: bool,
    owner: Vec<u8>,
    owner_key: Vec<u8>,
    user: Vec<u8>,
    user_key: Vec<u8>,
}

impl NewLock {
    fn read(doc: &Document, dict: &Dictionary, revision: i64) -> Result<Self> {
        Ok(Self {
            is_slow: revision == 6,
            owner: string(doc, dict, "O")?,
            owner_key: string(doc, dict, "OE")?,
            user: string(doc, dict, "U")?,
            user_key: string(doc, dict, "UE")?,
        })
    }

    /// The key of the file, or `None` if the password is wrong.
    fn key(&self, password: &[u8]) -> Result<Option<Vec<u8>>> {
        let user = self.user.get(..48).ok_or_else(invalid)?;
        let owner = self.owner.get(..48).ok_or_else(invalid)?;
        for (lock, sealed, extra) in [
            (user, &self.user_key, &[][..]),
            (owner, &self.owner_key, user),
        ] {
            let sealed = sealed.get(..32).ok_or_else(invalid)?;
            if self.hash(password, &lock[32..40], extra) == lock[..32] {
                let key = AesKey::Long(self.hash(password, &lock[40..48], extra));
                return Ok(Some(key.decrypt([0; BLOCK], sealed)));
            }
        }
        Ok(None)
    }

    fn hash(&self, password: &[u8], salt: &[u8], user: &[u8]) -> [u8; 32] {
        if self.is_slow {
            slow_hash(password, salt, user)
        } else {
            sha256(&[password, salt, user])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Files made by qpdf: see `scripts/make_test_encrypted.py`.
    const FILES: [(&str, &[u8]); 7] = [
        ("rc4_40", include_bytes!("../assets/test/rc4_40.pdf")),
        ("rc4_128", include_bytes!("../assets/test/rc4_128.pdf")),
        (
            "rc4_filter",
            include_bytes!("../assets/test/rc4_filter.pdf"),
        ),
        ("aes_128", include_bytes!("../assets/test/aes_128.pdf")),
        (
            "aes_256_old",
            include_bytes!("../assets/test/aes_256_old.pdf"),
        ),
        ("aes_256", include_bytes!("../assets/test/aes_256.pdf")),
        ("packed", include_bytes!("../assets/test/packed.pdf")),
    ];
    const EMPTY: &[u8] = include_bytes!("../assets/test/empty.pdf");

    fn check(name: &str, doc: &Document) {
        assert!(doc.is_encrypted(), "{name}");
        let info = doc.info().expect("should have metadata");
        let Some(Object::String(title)) = info.get("Title") else {
            panic!("{name} has no title");
        };
        assert_eq!(title.to_text(), "Título secreto", "{name}");
        let pages = doc.pages().expect("should have pages");
        let content = doc.page_content(&pages[0]).expect("should have content");
        assert_eq!(content, b"1 2 30 40 re f\n", "{name}");
        let catalog = doc.catalog().expect("should have a catalog");
        let metadata = doc.stream(catalog.get("Metadata").expect("metadata"));
        let metadata = metadata.expect("readable").expect("a stream");
        let metadata = doc.decode_stream(&metadata).expect("readable metadata");
        let metadata = String::from_utf8(metadata).expect("some XML");
        assert!(metadata.contains("Título secreto"), "{name}: {metadata}");
    }

    #[test]
    fn files_open_with_either_password() {
        for (name, bytes) in FILES {
            for password in ["abrir", "dueño"] {
                let doc = Document::open(bytes.to_vec(), password);
                check(name, &doc.unwrap_or_else(|e| panic!("{name}: {e}")));
            }
        }
        check(
            "empty",
            &Document::from_bytes(EMPTY.to_vec()).expect("open"),
        );
    }

    #[test]
    fn a_wrong_password_is_told_apart_from_a_damaged_file() {
        for (name, bytes) in FILES {
            for password in ["", "Abrir", "dueno"] {
                let error = Document::open(bytes.to_vec(), password).expect_err("should fail");
                assert_eq!(error.kind, ErrorKind::PasswordNeeded, "{name}");
            }
        }
    }

    #[test]
    fn a_damaged_table_does_not_matter() {
        for (name, bytes) in FILES {
            let mut bytes = bytes.to_vec();
            let end = crate::test_pdf::offset_of(&bytes, b"startxref");
            bytes.truncate(end);
            let doc = Document::open(bytes, "abrir");
            check(name, &doc.unwrap_or_else(|e| panic!("{name}: {e}")));
        }
    }

    fn open_with(encrypt: &str) -> Result<Document> {
        let trailer = format!("/Encrypt {encrypt}");
        let pages = "<< /Type /Pages /Kids [] /Count 0 >>";
        let catalog = "<< /Type /Catalog /Pages 2 0 R >>";
        let bytes = crate::test_pdf::pdf_with_trailer(&[catalog, pages], &trailer);
        Document::from_bytes(bytes)
    }

    fn error(encrypt: &str) -> ErrorKind {
        open_with(encrypt).expect_err("should fail").kind
    }

    #[test]
    fn a_file_with_only_its_attachments_encrypted_opens() {
        let zeros = "0".repeat(96);
        let doc = open_with(&format!(
            "<< /Filter /Standard /V 5 /R 6 /CF << /A << /CFM /AESV3 >> >> /StmF /Identity \
             /O <{zeros}> /U <{zeros}> /OE <{zeros}> /UE <{zeros}> >>"
        ));
        let doc = doc.expect("should open");
        assert_eq!(doc.pages().expect("pages").len(), 0);
        // What is attached could be lost.
        let error = doc.protected(&Password::new("a").expect("a password"));
        assert_eq!(
            error.map_err(|error| error.kind),
            Err(ErrorKind::PasswordNeeded)
        );
    }

    #[test]
    fn unknown_and_broken_encryption_are_errors() {
        use ErrorKind::{InvalidEncryption, UnsupportedEncryption};
        let zeros = "0".repeat(96);
        for (encrypt, expected) in [
            ("(what)", InvalidEncryption),
            ("9 0 R", InvalidEncryption),
            ("<< /Filter /Adobe.PubSec /V 4 >>", UnsupportedEncryption),
            ("<< /Filter /Standard >>", UnsupportedEncryption),
            ("<< /Filter /Standard /V 9 /R 9 >>", UnsupportedEncryption),
            ("<< /Filter /Standard /V 2 >>", InvalidEncryption),
            ("<< /Filter /Standard /V 2 /R 9 >>", UnsupportedEncryption),
            (
                "<< /Filter /Standard /V 2 /R 3 /Length 0 /O () /U () /P 0 >>",
                InvalidEncryption,
            ),
            (
                "<< /Filter /Standard /V 2 /R 3 /Length 41 /O () /U () /P 0 >>",
                InvalidEncryption,
            ),
            (
                "<< /Filter /Standard /V 2 /R 3 /O () /U () /P 0 >>",
                ErrorKind::PasswordNeeded,
            ),
            (
                "<< /Filter /Standard /V 2 /R 3 /O () /U () >>",
                InvalidEncryption,
            ),
            (
                "<< /Filter /Standard /V 5 /R 6 /O () /U () /OE () /UE () >>",
                InvalidEncryption,
            ),
            (
                "<< /Filter /Standard /V 4 /R 4 /CF << /A << /CFM /New >> >> >>",
                UnsupportedEncryption,
            ),
        ] {
            assert_eq!(error(encrypt), expected, "{encrypt}");
        }
        let short_key =
            format!("<< /Filter /Standard /V 5 /R 6 /O <{zeros}> /U <{zeros}> /OE () /UE () >>");
        assert_eq!(error(&short_key), InvalidEncryption);
    }

    #[test]
    fn files_with_filters_have_keys_of_128_bits() {
        let mut bytes = include_bytes!("../assets/test/aes_128.pdf").to_vec();
        let length = b"/Length 128";
        let at = bytes.windows(length.len()).position(|part| part == length);
        // They need not say it.
        bytes[at.expect("a length") + 1] = b'X';
        assert!(Document::open(bytes, "abrir").is_ok());
    }

    #[test]
    fn a_stream_may_choose_not_to_be_encrypted() {
        let decryptor = Decryptor {
            key: Some(vec![1; 16]),
            strings: Method::Rc4,
            streams: Method::Rc4,
            named: HashMap::from([(Name::from("Std"), Method::Rc4)]),
            hides_metadata: false,
        };
        let id = ObjectId::new(3, 0);
        let sealed = decryptor.decrypt(Method::Rc4, id, b"data");
        let read = |dict: &str, data: &[u8]| {
            let Ok(Object::Dictionary(dict)) = crate::parser::parse_object(dict.as_bytes()) else {
                panic!("valid dictionary");
            };
            let data = data.to_vec();
            match decryptor.read(id, IndirectValue::Stream(Stream { dict, data })) {
                IndirectValue::Stream(stream) => (stream.data, stream.dict),
                IndirectValue::Object(_) => panic!("should be a stream"),
            }
        };
        for (dict, data) in [
            ("<< >>", &sealed[..]),
            ("<< /Type /Metadata >>", b"data"),
            ("<< /Type /XRef >>", b"data"),
            ("<< /Filter /Crypt >>", b"data"),
            (
                "<< /Filter [/Crypt] /DecodeParms [<< /Name /Identity >>] >>",
                b"data",
            ),
            (
                "<< /Filter /Crypt /DecodeParms << /Name /Std >> >>",
                &sealed[..],
            ),
        ] {
            assert_eq!(read(dict, data).0, b"data", "{dict}");
        }
        let (_, dict) = read(
            "<< /Filter [/Crypt /ASCIIHexDecode] /DecodeParms [null 1] >>",
            b"",
        );
        let hex = Object::Name(Name::from("ASCIIHexDecode"));
        assert_eq!(dict.get("Filter"), Some(&Object::Array(vec![hex])));
        assert_eq!(
            dict.get("DecodeParms"),
            Some(&Object::Array(vec![Object::Integer(1)]))
        );
    }
}
