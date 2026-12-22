//! Certificates in files `.p12` or `.pfx` (PKCS #12), as browsers and the
//! authorities give them.

use p12_keystore::error::Error;
use p12_keystore::{KeyStore, Pkcs12ImportPolicy};
use rsa::pkcs1v15::Pkcs1v15Sign;
use rsa::pkcs8::DecodePrivateKey;
use rsa::{PrivateKey, traits::PublicKeyParts};
use sha2::Sha256;

use crate::{Algorithm, Certificate, Identity, Key, Problem};

pub(crate) fn read(bytes: &[u8], password: &str) -> Result<Identity, Problem> {
    let policy = Pkcs12ImportPolicy::Strict;
    let store = KeyStore::from_pkcs12(bytes, password, policy).map_err(|error| match error {
        Error::MacError(_) => Problem::WrongPassword,
        _ => Problem::Broken,
    })?;
    let (_, chain) = store.private_key_chain().ok_or(Problem::NoCertificate)?;
    let mut certificates = chain.certs().iter().map(|cert| cert.as_der().to_vec());
    let own = certificates.next().ok_or(Problem::NoCertificate)?;
    let key = chain.key().as_der();
    Ok(Identity {
        certificate: Certificate::new(own, certificates.collect())?,
        key: read_key(key).ok_or(Problem::UnknownKey)?,
    })
}

fn read_key(der: &[u8]) -> Option<Box<dyn Key + Send>> {
    if let Ok(key) = PrivateKey::from_pkcs8_der(der) {
        // Shorter ones are not safe since long ago.
        return (key.size() >= 256).then(|| Box::new(key) as _);
    }
    if let Ok(key) = p256::ecdsa::SigningKey::from_pkcs8_der(der) {
        return Some(Box::new(key));
    }
    let key = p384::ecdsa::SigningKey::from_pkcs8_der(der).ok()?;
    Some(Box::new(key))
}

impl Key for PrivateKey {
    fn algorithm(&self) -> Algorithm {
        Algorithm::Rsa
    }

    fn sign(&self, hash: &[u8; 32]) -> Result<Vec<u8>, String> {
        let scheme = Pkcs1v15Sign::new::<Sha256>();
        PrivateKey::sign(self, scheme, hash).map_err(|error| error.to_string())
    }
}

impl Key for p256::ecdsa::SigningKey {
    fn algorithm(&self) -> Algorithm {
        Algorithm::Ecdsa
    }

    fn sign(&self, hash: &[u8; 32]) -> Result<Vec<u8>, String> {
        use p256::ecdsa::signature::hazmat::PrehashSigner;
        let signature: p256::ecdsa::Signature =
            self.sign_prehash(hash).map_err(|error| error.to_string())?;
        Ok(signature.to_der().as_bytes().to_vec())
    }
}

impl Key for p384::ecdsa::SigningKey {
    fn algorithm(&self) -> Algorithm {
        Algorithm::Ecdsa
    }

    fn sign(&self, hash: &[u8; 32]) -> Result<Vec<u8>, String> {
        use p384::ecdsa::signature::hazmat::PrehashSigner;
        let signature: p384::ecdsa::Signature =
            self.sign_prehash(hash).map_err(|error| error.to_string())?;
        Ok(signature.to_der().as_bytes().to_vec())
    }
}
