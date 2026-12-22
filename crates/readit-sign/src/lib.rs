//! Signs with the certificate of a person, whose key is in a file or in a
//! smart card.

pub mod card;
mod certificate;
mod cms;
mod file;

use std::fmt;

use readit_core::signature::Signer;
use sha2::{Digest, Sha256};

pub use certificate::Certificate;

#[cfg(test)]
mod tests;

/// A person that can sign: a certificate and its key.
pub struct Identity {
    certificate: Certificate,
    key: Box<dyn Key + Send>,
}

/// A private key, wherever it is.
pub(crate) trait Key {
    fn algorithm(&self) -> Algorithm;
    /// Signs something by its SHA-256 hash.
    fn sign(&self, hash: &[u8; 32]) -> Result<Vec<u8>, String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Algorithm {
    /// PKCS #1 v1.5.
    Rsa,
    Ecdsa,
}

/// Why there is no identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    WrongPassword,
    /// The file or the card has no certificate with its key.
    NoCertificate,
    /// The key is of a kind that is not known.
    UnknownKey,
    /// The file is not what it should.
    Broken,
    /// The program of the card is not installed.
    NoCardProgram,
    /// There is no reader, or no card in it.
    NoCard,
    /// Too many wrong passwords.
    LockedCard,
    /// The program of the card fails.
    Card(String),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Problem {}

/// Nothing of the key is for logs.
impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut shown = f.debug_struct("Identity");
        shown.field("name", &self.certificate.name());
        shown.finish_non_exhaustive()
    }
}

impl Identity {
    /// The one in a file `.p12` or `.pfx`.
    pub fn from_file(bytes: &[u8], password: &str) -> Result<Self, Problem> {
        file::read(bytes, password)
    }

    pub fn certificate(&self) -> &Certificate {
        &self.certificate
    }
}

impl Signer for Identity {
    fn name(&self) -> String {
        self.certificate.name().to_string()
    }

    fn max_len(&self) -> usize {
        // The rest is a signature of up to 512 bytes, a few names and
        // numbers. The name of who issues goes twice.
        let certificates = self.certificate.chain().iter();
        2048 + certificates.map(|der| der.len() + 16).sum::<usize>()
            + self.certificate.chain()[0].len()
    }

    fn sign(&self, data: [&[u8]; 2]) -> Result<Vec<u8>, String> {
        let mut hash = Sha256::new();
        data.iter().for_each(|part| hash.update(part));
        cms::message(&self.certificate, self.key.as_ref(), hash.finalize().into())
    }
}
