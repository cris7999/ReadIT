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
