//! Errors produced while reading a PDF.

use std::fmt;

/// What went wrong, and at which byte offset of the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub offset: usize,
    pub kind: ErrorKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    UnexpectedEof,
    UnexpectedToken,
    UnterminatedString,
    InvalidHexString,
    DictionaryKeyNotName,
    TooDeeplyNested,
    UnterminatedStream,
    /// No `startxref` keyword followed by an offset near the end of the file.
    MissingStartXref,
    /// An xref section or its trailer is not where or what it should be.
    InvalidXref,
    /// The `/Prev` chain of xref sections visits the same offset twice.
    XrefLoop,
    /// The file does not start with a `%PDF-x.y` header.
    InvalidHeader,
    /// The xref points to an object whose `N G obj` names another object.
    ObjectIdMismatch,
    /// A chain of references is longer than any real file needs: a loop.
    ReferenceLoop,
    /// A stream was found where a direct object was expected.
    UnexpectedStream,
    /// `/Root` of the trailer is missing or is not a dictionary.
    InvalidCatalog,
    /// `/Pages`, a node or its `/Kids` are not what a page tree needs.
    InvalidPageTree,
    /// The page tree reaches the same node twice.
    PageTreeCycle,
    /// A page attribute (`/MediaBox`, `/CropBox`, `/Rotate`, `/Resources`) is malformed.
    InvalidPage,
    /// `/Filter` names a filter ReadIT does not implement, or is malformed.
    UnsupportedFilter,
    /// FlateDecode data is not valid zlib.
    InvalidFlate,
    /// LZWDecode data is empty or corrupt from the start.
    InvalidLzw,
    /// A stream decodes to more bytes than the limit allows.
    DecodedTooLarge,
    /// `/DecodeParms` has values no predictor can use.
    InvalidDecodeParms,
    /// A PNG-predicted row starts with a type byte other than 0 to 4.
    InvalidPredictor,
    /// An object stream is malformed or does not hold the object asked for.
    InvalidObjectStream,
    /// `/Info` of the trailer is not a dictionary.
    InvalidInfo,
    /// The file is encrypted, and the password is another one.
    PasswordNeeded,
    /// `/Encrypt` lacks what is needed to read the file.
    InvalidEncryption,
    /// The file is encrypted in a way ReadIT does not know, as with a
    /// certificate.
    UnsupportedEncryption,
    /// The system gives no random bytes, which the keys need.
    NoRandomness,
}

impl Error {
    pub fn new(offset: usize, kind: ErrorKind) -> Self {
        Self { offset, kind }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} at byte {}", self.kind, self.offset)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_names_the_problem_and_the_offset() {
        let error = Error::new(7, ErrorKind::UnexpectedEof);
        assert_eq!(error.to_string(), "UnexpectedEof at byte 7");
    }
}
