use std::borrow::Cow;
use std::sync::Arc;

use ml_dsa::{MlDsa44, MlDsa65, MlDsa87, MlDsaParams};
use rustls::crypto::{Credentials, Identity, SignatureScheme, Signer, SigningKey, SingleCredential};
use rustls::error::Error;
use rustls::pki_types::{CertificateDer, SubjectPublicKeyInfoDer};
use rustls::ServerConfig;

#[derive(Clone, Copy, Debug)]
pub enum CertificateVerify {
    Signed,
    Corrupted,
}

/// An ML-DSA key read from seed-only PKCS#8, which names its parameter set and ends with its seed.
#[derive(Clone, Copy, Debug)]
pub struct OriginKey {
    pub scheme: SignatureScheme,
    seed: [u8; 32],
    certificate_verify: CertificateVerify,
}

impl OriginKey {
    pub fn from_pkcs8(der: &[u8], certificate_verify: CertificateVerify) -> Self {
        let (head, seed) = der.split_last_chunk::<32>().expect("a seed-only key ends with its seed");
        let scheme = match head.get(17) {
            Some(0x11) => SignatureScheme::ML_DSA_44,
            Some(0x12) => SignatureScheme::ML_DSA_65,
            Some(0x13) => SignatureScheme::ML_DSA_87,
            _ => panic!("not an ML-DSA private key"),
        };
        Self { scheme, seed: *seed, certificate_verify }
    }

    fn sign_with<P: MlDsaParams>(&self, message: &[u8]) -> Vec<u8> {
        let key = ml_dsa::SigningKey::<P>::from_seed(&self.seed.into());
        key.expanded_key().sign_deterministic(message, &[]).expect("an empty context is in range").encode().to_vec()
    }
}

impl SigningKey for OriginKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        offered.contains(&self.scheme).then(|| Box::new(*self) as Box<dyn Signer>)
    }

    fn public_key(&self) -> Option<SubjectPublicKeyInfoDer<'_>> {
        None
    }
}

impl Signer for OriginKey {
    fn sign(self: Box<Self>, message: &[u8]) -> Result<Vec<u8>, Error> {
        let mut signature = match self.scheme {
            SignatureScheme::ML_DSA_44 => self.sign_with::<MlDsa44>(message),
            SignatureScheme::ML_DSA_65 => self.sign_with::<MlDsa65>(message),
            SignatureScheme::ML_DSA_87 => self.sign_with::<MlDsa87>(message),
            other => unreachable!("{other:?} is not a scheme `from_pkcs8` assigns"),
        };
        if matches!(self.certificate_verify, CertificateVerify::Corrupted) {
            signature[0] ^= 1;
        }
        Ok(signature)
    }

    fn scheme(&self) -> SignatureScheme {
        self.scheme
    }
}

/// Puts any scheme on arbitrary signature bytes, whatever the leaf's key is.
#[derive(Clone, Copy, Debug)]
pub struct ForgedSignature(pub SignatureScheme);

impl SigningKey for ForgedSignature {
    fn choose_scheme(&self, _: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        Some(Box::new(*self))
    }

    fn public_key(&self) -> Option<SubjectPublicKeyInfoDer<'_>> {
        None
    }
}

impl Signer for ForgedSignature {
    fn sign(self: Box<Self>, _: &[u8]) -> Result<Vec<u8>, Error> {
        Ok(vec![0x5a; 64])
    }

    fn scheme(&self) -> SignatureScheme {
        self.0
    }
}

/// The only protocol version an origin accepts.
#[derive(Clone, Copy, Debug)]
pub enum OriginVersion {
    Tls12,
    Tls13,
}

pub fn server_config(leaf: CertificateDer<'static>, key: impl SigningKey + 'static, version: OriginVersion) -> Arc<ServerConfig> {
    let identity = Identity::from_cert_chain(vec![leaf]).expect("a leaf");
    let credentials = Credentials::new_unchecked(Arc::new(identity), Box::new(key));
    let mut provider = rustls_graviola::default_provider();
    match version {
        OriginVersion::Tls12 => provider.tls13_cipher_suites = Cow::Borrowed(&[]),
        OriginVersion::Tls13 => provider.tls12_cipher_suites = Cow::Borrowed(&[]),
    }
    let config = ServerConfig::builder(Arc::new(provider))
        .with_no_client_auth()
        .with_server_credential_resolver(Arc::new(SingleCredential::from(credentials)))
        .expect("an origin configuration");
    Arc::new(config)
}
