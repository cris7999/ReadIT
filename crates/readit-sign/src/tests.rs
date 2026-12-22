//! Signs with certificates made by OpenSSL, and checks it as a reader would.

use std::time::{Duration, SystemTime};

use cms::content_info::ContentInfo;
use cms::signed_data::SignedData;
use der::{Decode, Encode};
use readit_core::signature::Signer;
use sha2::{Digest, Sha256};
use x509_cert::spki::DecodePublicKey;

use crate::{Certificate, Identity, Problem};

const PASSWORD: &str = "clave ñ";
const FILES: [(&str, &[u8]); 4] = [
    ("rsa", include_bytes!("../assets/test/rsa.p12")),
    ("old", include_bytes!("../assets/test/old.p12")),
    ("curve", include_bytes!("../assets/test/curve.p12")),
    ("curve384", include_bytes!("../assets/test/curve384.p12")),
];

/// Whether `message` is the signature of `data` by the owner of the
/// certificate it brings.
pub(crate) fn is_signature_of(message: &[u8], data: &[u8]) -> bool {
    let message = ContentInfo::from_der(message).expect("a message");
    let signed: SignedData = message.content.decode_as().expect("signed data");
    let signer = signed.signer_infos.0.get(0).expect("a signer");
    let attributes = signer.signed_attrs.as_ref().expect("attributes");
    let hash = Sha256::digest(data);
    let has_hash = attributes.iter().any(|attribute| {
        let value = attribute.values.get(0).expect("a value");
        value.value() == &hash[..]
    });
    let signed_bytes = attributes.to_der().expect("written");
    let hash = Sha256::digest(&signed_bytes);
    let signature = signer.signature.as_bytes();
    let certificates = signed.certificates.expect("certificates").0;
    has_hash
        && certificates.iter().any(|certificate| {
            let cms::cert::CertificateChoices::Certificate(certificate) = certificate else {
                return false;
            };
            let key = certificate.tbs_certificate().subject_public_key_info();
            is_signed_by(&key.to_der().expect("written"), &hash, signature)
        })
}

fn is_signed_by(key: &[u8], hash: &[u8], signature: &[u8]) -> bool {
    use p256::ecdsa::signature::hazmat::PrehashVerifier;
    if let Ok(key) = rsa::PublicKey::from_public_key_der(key) {
        let scheme = rsa::pkcs1v15::Pkcs1v15Sign::new::<Sha256>();
        return key.verify(scheme, hash, signature).is_ok();
    }
    if let Ok(key) = p256::ecdsa::VerifyingKey::from_public_key_der(key) {
        let signature = p256::ecdsa::DerSignature::from_bytes(signature).expect("a signature");
        return key.verify_prehash(hash, &signature).is_ok();
    }
    let key = p384::ecdsa::VerifyingKey::from_public_key_der(key).expect("a known key");
    let signature = p384::ecdsa::DerSignature::from_bytes(signature).expect("a signature");
    key.verify_prehash(hash, &signature).is_ok()
}

#[test]
fn every_kind_of_file_signs() {
    for (name, bytes) in FILES {
        let identity = Identity::from_file(bytes, PASSWORD).expect(name);
        let message = identity.sign([b"some ", b"data"]).expect("signed");
        assert!(message.len() <= identity.max_len(), "{name}");
        assert!(is_signature_of(&message, b"some data"), "{name}");
        assert!(!is_signature_of(&message, b"other data"), "{name}");
        // The one of the person and those of the two authorities.
        assert_eq!(identity.certificate().chain().len(), 3, "{name}");
    }
}

#[test]
fn a_certificate_says_whose_it_is_and_until_when() {
    let identity = Identity::from_file(FILES[0].1, PASSWORD).expect("good");
    let certificate = identity.certificate();
    assert_eq!(identity.name(), "PEÑA PÉREZ ANA - 00000000T");
    assert_eq!(certificate.issuer(), "Usuarios de pruebas");
    assert!(certificate.is_for_documents());
    let year = Duration::from_secs(365 * 86_400);
    let now = SystemTime::now();
    assert!(certificate.is_valid_at(now + year));
    assert!(!certificate.is_valid_at(SystemTime::UNIX_EPOCH));
    assert!(!certificate.is_valid_at(certificate.expires() + year));
}

#[test]
fn what_does_not_open_says_why() {
    for (name, bytes) in FILES {
        for wrong in ["", "clave"] {
            let problem = Identity::from_file(bytes, wrong).expect_err(name);
            assert_eq!(problem, Problem::WrongPassword, "{name}");
        }
        let problem = Identity::from_file(&bytes[..99], PASSWORD).expect_err(name);
        assert_eq!(problem, Problem::Broken, "{name}");
    }
}

#[test]
fn the_certificate_of_an_authority_is_not_to_sign_documents() {
    let identity = Identity::from_file(FILES[0].1, PASSWORD).expect("good");
    for authority in &identity.certificate().chain()[1..] {
        let authority = Certificate::new(authority.clone(), Vec::new()).expect("good");
        assert!(!authority.is_for_documents(), "{}", authority.name());
    }
}

#[test]
fn only_the_name_of_an_identity_goes_to_logs() {
    let identity = Identity::from_file(FILES[0].1, PASSWORD).expect("good");
    let expected = r#"Identity { name: "PEÑA PÉREZ ANA - 00000000T", .. }"#;
    assert_eq!(format!("{identity:?}"), expected);
}
