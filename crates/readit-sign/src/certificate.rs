//! What a certificate says of its owner (RFC 5280).

use std::time::SystemTime;

use der::oid::ObjectIdentifier;
use der::{Decode, Encode};
use x509_cert::ext::pkix::{KeyUsage, KeyUsages};
use x509_cert::name::Name;

use crate::Problem;

/// `commonName`.
const COMMON_NAME: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.4.3");

/// The certificate of a person, and those of the authorities that vouch for
/// it.
#[derive(Clone)]
pub struct Certificate {
    pub(crate) parsed: x509_cert::Certificate,
    /// As they are written, and first that of the person.
    chain: Vec<Vec<u8>>,
    name: String,
    issuer: String,
}

impl Certificate {
    pub(crate) fn new(own: Vec<u8>, authorities: Vec<Vec<u8>>) -> Result<Self, Problem> {
        let parsed = x509_cert::Certificate::from_der(&own).map_err(|_| Problem::Broken)?;
        let tbs = parsed.tbs_certificate();
        Ok(Self {
            name: person(&common_name(tbs.subject())).to_string(),
            issuer: common_name(tbs.issuer()),
            parsed,
            chain: [vec![own], authorities].concat(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Who says that the person is who they say.
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    pub fn expires(&self) -> SystemTime {
        let validity = self.parsed.tbs_certificate().validity();
        validity.not_after.to_system_time()
    }

    /// Whether `time` is between its first and its last moments.
    pub fn is_valid_at(&self, time: SystemTime) -> bool {
        let validity = self.parsed.tbs_certificate().validity();
        validity.not_before.to_system_time() <= time && time <= self.expires()
    }

    /// Whether it is meant to sign documents, and not only to say who
    /// somebody is: a card has one for each thing.
    pub(crate) fn is_for_documents(&self) -> bool {
        let usage = self.parsed.tbs_certificate().get_extension::<KeyUsage>();
        matches!(usage, Ok(Some((_, usage))) if usage.0.contains(KeyUsages::NonRepudiation))
    }

    pub(crate) fn chain(&self) -> &[Vec<u8>] {
        &self.chain
    }
}

/// The name without what the Spanish identity card adds to tell its
/// certificates apart.
fn person(name: &str) -> &str {
    name.trim_end_matches(" (FIRMA)")
}

/// The name of a person or of an authority, or all that is said of them if
/// they have none.
fn common_name(name: &Name) -> String {
    let named = name.iter().find(|part| part.oid == COMMON_NAME);
    let text = named.and_then(|part| {
        // Every kind of text goes after its tag and its length.
        let der = part.value.to_der().ok()?;
        let any = der::asn1::AnyRef::from_der(&der).ok()?;
        let bytes = any.value();
        Some(match std::str::from_utf8(bytes) {
            Ok(text) => text.to_string(),
            Err(_) => bytes.iter().map(|byte| char::from(*byte)).collect(),
        })
    });
    text.unwrap_or_else(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_of_a_card_is_only_that_of_the_person() {
        let name = "PEÑA PÉREZ, ANA";
        assert_eq!(person(&format!("{name} (FIRMA)")), name);
        assert_eq!(person(name), name);
    }
}
