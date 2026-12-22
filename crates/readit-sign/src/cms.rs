//! The message with a signature (RFC 5652), as the European standard asks
//! for in PDF files (ETSI EN 319 142-1, level B-B).

use cms::cert::{CertificateChoices, IssuerAndSerialNumber};
use cms::content_info::{CmsVersion, ContentInfo};
use cms::signed_data::{
    CertificateSet, EncapsulatedContentInfo, SignedData, SignerIdentifier, SignerInfo, SignerInfos,
};
use der::asn1::{Any, OctetString, SetOfVec};
use der::oid::ObjectIdentifier;
use der::{Decode, Encode};
use sha2::{Digest, Sha256};
use x509_cert::attr::Attribute;
use x509_cert::spki::AlgorithmIdentifierOwned;

use crate::{Algorithm, Certificate, Key};

const DATA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.1");
const SIGNED_DATA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.2");
const CONTENT_TYPE: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.3");
const MESSAGE_DIGEST: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.4");
/// Which certificate signs, so that nobody can put another in its place.
const SIGNING_CERTIFICATE: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.2.47");
const SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.1");
const SHA256_WITH_RSA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.11");
const ECDSA_WITH_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.2");

/// The signature of what has `hash`.
pub(crate) fn message(
    certificate: &Certificate,
    key: &dyn Key,
    hash: [u8; 32],
) -> Result<Vec<u8>, String> {
    let attributes = signed_attributes(certificate, &hash).map_err(|error| error.to_string())?;
    let signed = attributes.to_der().map_err(|error| error.to_string())?;
    let signature = key.sign(&Sha256::digest(&signed).into())?;
    let message = wrap(certificate, key.algorithm(), attributes, signature);
    message.map_err(|error| error.to_string())
}

/// What is signed: the hash of the document and that of the certificate.
fn signed_attributes(
    certificate: &Certificate,
    hash: &[u8; 32],
) -> der::Result<SetOfVec<Attribute>> {
    // SigningCertificateV2 (RFC 5035) with only a hash, always as long: four
    // things one inside the other.
    let mut signing = vec![0x30, 38, 0x30, 36, 0x30, 34, 0x04, 32];
    signing.extend_from_slice(&Sha256::digest(&certificate.chain()[0]));
    let attribute = |oid, value: Any| -> der::Result<Attribute> {
        let values = SetOfVec::try_from(vec![value])?;
        Ok(Attribute { oid, values })
    };
    SetOfVec::try_from(vec![
        attribute(CONTENT_TYPE, Any::encode_from(&DATA)?)?,
        attribute(
            MESSAGE_DIGEST,
            Any::encode_from(&OctetString::new(hash.to_vec())?)?,
        )?,
        attribute(SIGNING_CERTIFICATE, Any::from_der(&signing)?)?,
    ])
}

fn wrap(
    certificate: &Certificate,
    algorithm: Algorithm,
    attributes: SetOfVec<Attribute>,
    signature: Vec<u8>,
) -> der::Result<Vec<u8>> {
    let sha256 = AlgorithmIdentifierOwned {
        oid: SHA256,
        parameters: None,
    };
    let signature_algorithm = match algorithm {
        Algorithm::Rsa => AlgorithmIdentifierOwned {
            oid: SHA256_WITH_RSA,
            parameters: Some(Any::null()),
        },
        Algorithm::Ecdsa => AlgorithmIdentifierOwned {
            oid: ECDSA_WITH_SHA256,
            parameters: None,
        },
    };
    let tbs = certificate.parsed.tbs_certificate();
    let signer = SignerInfo {
        version: CmsVersion::V1,
        sid: SignerIdentifier::IssuerAndSerialNumber(IssuerAndSerialNumber {
            issuer: tbs.issuer().clone(),
            serial_number: tbs.serial_number().clone(),
        }),
        digest_alg: sha256.clone(),
        signed_attrs: Some(attributes),
        signature_algorithm,
        signature: OctetString::new(signature)?,
        unsigned_attrs: None,
    };
    let certificates = certificate.chain().iter().map(|der| {
        let certificate = x509_cert::Certificate::from_der(der)?;
        Ok(CertificateChoices::Certificate(certificate))
    });
    let certificates = certificates.collect::<der::Result<Vec<_>>>()?;
    let data = SignedData {
        version: CmsVersion::V1,
        digest_algorithms: SetOfVec::try_from(vec![sha256])?,
        encap_content_info: EncapsulatedContentInfo {
            econtent_type: DATA,
            econtent: None,
        },
        certificates: Some(CertificateSet::try_from(certificates)?),
        crls: None,
        signer_infos: SignerInfos::try_from(vec![signer])?,
    };
    let message = ContentInfo {
        content_type: SIGNED_DATA,
        content: Any::encode_from(&data)?,
    };
    message.to_der()
}
