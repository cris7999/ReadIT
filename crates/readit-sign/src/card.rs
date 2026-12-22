//! Certificates in smart cards, such as the Spanish identity card. The key
//! never leaves the card: a program that comes with it does the signing
//! (PKCS #11).

use std::path::PathBuf;

use cryptoki::context::{CInitializeArgs, CInitializeFlags, Pkcs11};
use cryptoki::error::{Error, RvError};
use cryptoki::mechanism::Mechanism;
use cryptoki::object::{Attribute, AttributeType, KeyType, ObjectClass, ObjectHandle};
use cryptoki::session::{Session, UserType};
use cryptoki::slot::Slot;
use cryptoki::types::AuthPin;

use crate::{Algorithm, Certificate, Identity, Key, Problem};

/// Another program for other cards.
const OTHER_PROGRAM: &str = "READIT_PKCS11";

/// Where the programs of the cards are installed: those of the Spanish
/// identity card and OpenSC, which knows many. Whole paths, so that nobody
/// can put another in their place.
#[cfg(windows)]
const PROGRAMS: [&str; 5] = [
    r"C:\Windows\System32\DNIE_P11.dll",
    r"C:\Windows\System32\DNIE_P11_x64.dll",
    r"C:\Windows\System32\FNMT_P11_x64.dll",
    r"C:\Windows\System32\UsrPkcs11.dll",
    r"C:\Program Files\OpenSC Project\OpenSC\pkcs11\opensc-pkcs11.dll",
];
#[cfg(not(windows))]
const PROGRAMS: [&str; 7] = [
    "/usr/lib/libpkcs11-fnmtdnie.so",
    "/usr/lib/libpkcs11-dnie.so",
    "/usr/lib64/libpkcs11-dnie.so",
    "/usr/lib/x86_64-linux-gnu/opensc-pkcs11.so",
    "/usr/lib64/opensc-pkcs11.so",
    "/usr/lib64/pkcs11/opensc-pkcs11.so",
    "/usr/lib/opensc-pkcs11.so",
];

/// The start of what is signed with RSA: it says that a SHA-256 hash follows
/// (RFC 8017 §9.2).
const SHA256_INFO: [u8; 19] = [
    0x30, 0x31, 0x30, 0x0D, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05,
    0x00, 0x04, 0x20,
];

/// A card in a reader, still closed.
pub struct Card {
    program: Pkcs11,
    slot: Slot,
    name: String,
    is_last_try: bool,
}

impl Card {
    /// The first one in any reader.
    pub fn find() -> Result<Self, Problem> {
        let other = std::env::var_os(OTHER_PROGRAM).map(PathBuf::from);
        let programs = other.into_iter().chain(PROGRAMS.map(PathBuf::from));
        let mut problem = Problem::NoCardProgram;
        for path in programs.filter(|path| path.is_absolute() && path.exists()) {
            match Self::with(path) {
                Ok(card) => return Ok(card),
                Err(found) => problem = found,
            }
        }
        Err(problem)
    }

    fn with(path: PathBuf) -> Result<Self, Problem> {
        let program = Pkcs11::new(path)?;
        let arguments = CInitializeArgs::new(CInitializeFlags::OS_LOCKING_OK);
        match program.initialize(arguments) {
            // It stays ready from one time to the next.
            Ok(()) | Err(Error::Pkcs11(RvError::CryptokiAlreadyInitialized, _)) => {}
            Err(error) => return Err(error.into()),
        }
        for slot in program.get_slots_with_token()? {
            let info = program.get_token_info(slot)?;
            if info.token_initialized() {
                return Ok(Self {
                    slot,
                    name: info.label().trim().to_string(),
                    is_last_try: info.user_pin_final_try(),
                    program,
                });
            }
        }
        Err(Problem::NoCard)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether another wrong password locks the card.
    pub fn is_last_try(&self) -> bool {
        self.is_last_try
    }

    /// The person of the card, with its password.
    pub fn unlock(&self, pin: &str) -> Result<Identity, Problem> {
        let session = self.program.open_ro_session(self.slot)?;
        match session.login(UserType::User, Some(&AuthPin::from(pin))) {
            Ok(()) | Err(Error::Pkcs11(RvError::UserAlreadyLoggedIn, _)) => {}
            Err(error) => return Err(error.into()),
        }
        let (handle, certificate) = signer(&session)?;
        let algorithm = match key_type(&session, handle)? {
            KeyType::RSA => Algorithm::Rsa,
            KeyType::EC => Algorithm::Ecdsa,
            _ => return Err(Problem::UnknownKey),
        };
        let key = CardKey {
            session,
            handle,
            algorithm,
        };
        Ok(Identity {
            certificate,
            key: Box::new(key),
        })
    }
}

/// The key to sign documents, and its certificate with those that vouch for
/// it.
fn signer(session: &Session) -> Result<(ObjectHandle, Certificate), Problem> {
    let certificates = session.find_objects(&[Attribute::Class(ObjectClass::CERTIFICATE)])?;
    let certificates: Vec<(Vec<u8>, Vec<u8>)> = certificates
        .into_iter()
        .filter_map(|object| read_certificate(session, object))
        .collect();
    let keys = session.find_objects(&[
        Attribute::Class(ObjectClass::PRIVATE_KEY),
        Attribute::Sign(true),
    ])?;
    let people = keys.into_iter().filter_map(|handle| {
        let id = value(session, handle, AttributeType::Id)?;
        let (_, own) = certificates.iter().find(|(owner, _)| *owner == id)?;
        Some((handle, Certificate::new(own.clone(), Vec::new()).ok()?))
    });
    // A card may have other certificates, only to say who somebody is.
    let (handle, own) = people
        .min_by_key(|(_, own)| !own.is_for_documents())
        .ok_or(Problem::NoCertificate)?;
    let others = certificates.iter().map(|(_, der)| der.clone());
    let chain = authorities(&own, others);
    Ok((handle, Certificate::new(own.chain()[0].clone(), chain)?))
}

/// Those of `certificates` that vouch for `own`, each for the one before.
fn authorities(own: &Certificate, certificates: impl Iterator<Item = Vec<u8>>) -> Vec<Vec<u8>> {
    let parsed = certificates.filter_map(|der| Certificate::new(der, Vec::new()).ok());
    let mut others: Vec<Certificate> = parsed.collect();
    let mut chain = Vec::new();
    let mut last = own.clone();
    let signs = |by: &Certificate, last: &Certificate| {
        let (by, last) = (by.parsed.tbs_certificate(), last.parsed.tbs_certificate());
        by.subject() == last.issuer() && last.subject() != last.issuer()
    };
    while let Some(index) = others.iter().position(|other| signs(other, &last)) {
        last = others.swap_remove(index);
        chain.push(last.chain()[0].clone());
    }
    chain
}

/// Who it belongs to and what it says.
fn read_certificate(session: &Session, object: ObjectHandle) -> Option<(Vec<u8>, Vec<u8>)> {
    let der = value(session, object, AttributeType::Value)?;
    let id = value(session, object, AttributeType::Id).unwrap_or_default();
    Some((id, der))
}

fn value(session: &Session, object: ObjectHandle, kind: AttributeType) -> Option<Vec<u8>> {
    match session.get_attributes(object, &[kind]).ok()?.pop()? {
        Attribute::Id(bytes) | Attribute::Value(bytes) => Some(bytes),
        _ => None,
    }
}

fn key_type(session: &Session, key: ObjectHandle) -> Result<KeyType, Problem> {
    let mut found = session.get_attributes(key, &[AttributeType::KeyType])?;
    match found.pop() {
        Some(Attribute::KeyType(kind)) => Ok(kind),
        _ => Err(Problem::UnknownKey),
    }
}

struct CardKey {
    /// Open while the key is used.
    session: Session,
    handle: ObjectHandle,
    algorithm: Algorithm,
}

impl Key for CardKey {
    fn algorithm(&self) -> Algorithm {
        self.algorithm
    }

    fn sign(&self, hash: &[u8; 32]) -> Result<Vec<u8>, String> {
        let sign = |mechanism, data: &[u8]| {
            let signature = self.session.sign(&mechanism, self.handle, data);
            signature.map_err(|error| error.to_string())
        };
        match self.algorithm {
            Algorithm::Rsa => sign(Mechanism::RsaPkcs, &[&SHA256_INFO[..], hash].concat()),
            Algorithm::Ecdsa => {
                let numbers = sign(Mechanism::Ecdsa, hash)?;
                curve_signature(&numbers).ok_or_else(|| "unknown curve".into())
            }
        }
    }
}

/// The two numbers of a signature as certificates write them.
fn curve_signature(numbers: &[u8]) -> Option<Vec<u8>> {
    if let Ok(signature) = p256::ecdsa::Signature::from_slice(numbers) {
        return Some(signature.to_der().as_bytes().to_vec());
    }
    let signature = p384::ecdsa::Signature::from_slice(numbers).ok()?;
    Some(signature.to_der().as_bytes().to_vec())
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        match error {
            Error::Pkcs11(RvError::PinIncorrect | RvError::PinLenRange, _) => {
                Problem::WrongPassword
            }
            Error::Pkcs11(RvError::PinLocked, _) => Problem::LockedCard,
            Error::Pkcs11(RvError::TokenNotPresent | RvError::DeviceRemoved, _) => Problem::NoCard,
            Error::LibraryLoading(_) => Problem::NoCardProgram,
            error => Problem::Card(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::is_signature_of;
    use readit_core::signature::Signer;
    use rsa::pkcs8::DecodePrivateKey;
    use rsa::traits::{PrivateKeyParts, PublicKeyParts};

    #[test]
    fn numbers_of_known_curves_are_signatures() {
        assert!(curve_signature(&[1; 64]).is_some_and(|der| der[0] == 0x30));
        assert!(curve_signature(&[1; 96]).is_some_and(|der| der[0] == 0x30));
        assert_eq!(curve_signature(&[1; 65]), None);
    }

    /// Puts in the card what a file has. `id` tells one person from another.
    fn store(session: &Session, id: u8, bytes: &[u8]) {
        use p12_keystore::{KeyStore, Pkcs12ImportPolicy};
        let store = KeyStore::from_pkcs12(bytes, "clave ñ", Pkcs12ImportPolicy::Strict);
        let store = store.expect("a good file");
        let (_, chain) = store.private_key_chain().expect("a key");
        let key = rsa::PrivateKey::from_pkcs8_der(chain.key().as_der()).expect("an RSA key");
        for (index, certificate) in chain.certs().iter().enumerate() {
            let id = if index == 0 { vec![id] } else { Vec::new() };
            let object = [
                Attribute::Class(ObjectClass::CERTIFICATE),
                Attribute::CertificateType(cryptoki::object::CertificateType::X_509),
                Attribute::Token(true),
                Attribute::Id(id),
                Attribute::Subject(Vec::new()),
                Attribute::Value(certificate.as_der().to_vec()),
            ];
            session.create_object(&object).expect("stored");
        }
        let bytes = |number: &rsa::BoxedUint| number.to_be_bytes_trimmed_vartime().to_vec();
        let object = [
            Attribute::Class(ObjectClass::PRIVATE_KEY),
            Attribute::KeyType(KeyType::RSA),
            Attribute::Token(true),
            Attribute::Private(true),
            Attribute::Sign(true),
            Attribute::Id(vec![id]),
            Attribute::Modulus(bytes(key.n())),
            Attribute::PublicExponent(bytes(key.e())),
            Attribute::PrivateExponent(bytes(key.d())),
            Attribute::Prime1(bytes(&key.primes()[0])),
            Attribute::Prime2(bytes(&key.primes()[1])),
        ];
        session.create_object(&object).expect("stored");
    }

    #[test]
    #[ignore = "needs a card: run scripts/test_card.sh"]
    fn a_card_signs_with_its_password() {
        let card = Card::find().expect("a card");
        assert_eq!(card.name(), "Pruebas");
        assert!(!card.is_last_try());
        assert_eq!(card.unlock("0000").map(|_| ()), Err(Problem::WrongPassword));
        assert_eq!(card.unlock("1234").map(|_| ()), Err(Problem::NoCertificate));
        let session = card.program.open_rw_session(card.slot).expect("a session");
        let pin = AuthPin::from("1234");
        session.login(UserType::User, Some(&pin)).expect("right");
        store(&session, 7, include_bytes!("../assets/test/rsa.p12"));
        drop(session);
        let card = Card::find().expect("a card");
        let person = card.unlock("1234").expect("a person");
        assert_eq!(person.name(), "PEÑA PÉREZ ANA - 00000000T");
        assert_eq!(person.certificate().chain().len(), 3);
        let message = person.sign([b"some ", b"data"]).expect("signed");
        assert!(message.len() <= person.max_len());
        assert!(is_signature_of(&message, b"some data"));
    }
}
