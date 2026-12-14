//! Keys of the post-quantum algorithms, which Web Crypto represents alike: a
//! private key is its seed, and a JWK has the `AKP` key type.

use pkcs8::der::asn1::{AnyRef, BitStringRef, OctetStringRef};
use pkcs8::der::{Decode, Encode, SliceReader, Tag, Tagged};
use pkcs8::{AlgorithmIdentifierRef, ObjectIdentifier, PrivateKeyInfo, SubjectPublicKeyInfoRef};
use zeroize::Zeroizing;

use crate::jwk::{Expected, JwkKeyType};
use crate::kem::{SHARED_KEY_LENGTH, SharedSecret};
use crate::key::{GraviolaRng, permitted_usages, require_some_usage};
use crate::{Error, Extractability, JsonWebKey, KemAlgorithm, KeyUsage, MlDsaAlgorithm, random_key_bytes};

/// The context-specific primitive tag of a PKCS#8 seed.
const SEED_TAG: u8 = 0x80;

/// An algorithm whose private keys are seeds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AkpAlgorithm {
    Kem(KemAlgorithm),
    MlDsa(MlDsaAlgorithm),
}

impl AkpAlgorithm {
    pub fn name(self) -> &'static str {
        match self {
            Self::Kem(algorithm) => algorithm.name(),
            Self::MlDsa(algorithm) => algorithm.name(),
        }
    }

    fn private_usages(self) -> &'static [KeyUsage] {
        match self {
            Self::Kem(_) => &[KeyUsage::DecapsulateKey, KeyUsage::DecapsulateBits],
            Self::MlDsa(_) => &[KeyUsage::Sign],
        }
    }

    fn public_usages(self) -> &'static [KeyUsage] {
        match self {
            Self::Kem(_) => &[KeyUsage::EncapsulateKey, KeyUsage::EncapsulateBits],
            Self::MlDsa(_) => &[KeyUsage::Verify],
        }
    }

    /// The SPKI and PKCS#8 algorithm, which the hybrid KEM does not have.
    fn identifier(self) -> Option<AlgorithmIdentifierRef<'static>> {
        let oid = match self {
            Self::Kem(KemAlgorithm::MlKem768) => "2.16.840.1.101.3.4.4.2",
            Self::Kem(KemAlgorithm::MlKem1024) => "2.16.840.1.101.3.4.4.3",
            Self::Kem(KemAlgorithm::MlKem768X25519) => return None,
            Self::MlDsa(MlDsaAlgorithm::MlDsa44) => "2.16.840.1.101.3.4.3.17",
            Self::MlDsa(MlDsaAlgorithm::MlDsa65) => "2.16.840.1.101.3.4.3.18",
            Self::MlDsa(MlDsaAlgorithm::MlDsa87) => "2.16.840.1.101.3.4.3.19",
        };
        Some(AlgorithmIdentifierRef { oid: ObjectIdentifier::new_unwrap(oid), parameters: None })
    }

    pub(crate) fn has_der_formats(self) -> bool {
        self.identifier().is_some()
    }

    fn seed_length(self) -> usize {
        match self {
            Self::Kem(algorithm) => algorithm.seed_length(),
            Self::MlDsa(_) => crate::ml_dsa::SEED_LENGTH,
        }
    }

    fn public_from_seed(self, seed: &[u8]) -> Result<Vec<u8>, Error> {
        if seed.len() != self.seed_length() { return Err(Error::Data); }
        match self {
            Self::Kem(algorithm) => algorithm.public_key(seed),
            Self::MlDsa(algorithm) => algorithm.public_key(seed),
        }
    }

    fn check_public_key(self, public_key: &[u8]) -> Result<(), Error> {
        let accepted = match self {
            Self::Kem(algorithm) => algorithm.accepts_public_key(public_key),
            Self::MlDsa(algorithm) => public_key.len() == algorithm.public_key_length(),
        };
        if accepted { Ok(()) } else { Err(Error::Data) }
    }

    /// Reads the public key of a JWK after checking its policy members.
    fn jwk_public(self, input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage],
                  allowed: &[KeyUsage]) -> Result<(Vec<KeyUsage>, Vec<u8>), Error> {
        input.check_policy(Expected { kty: JwkKeyType::Akp, extractable, usages })?;
        input.check_algorithm(&[self.name()])?;
        let usages = permitted_usages(usages, allowed)?;
        let public = input.bytes("pub")?.to_vec();
        self.check_public_key(&public)?;
        Ok((usages, public))
    }
}

/// Reads the seed of a PKCS#8 key. Like Chromium, it ignores whatever follows
/// the private key inside the structure.
fn pkcs8_seed<'a>(identifier: AlgorithmIdentifierRef<'_>, der: &'a [u8]) -> Option<&'a [u8]> {
    let outer = AnyRef::from_der(der).ok()?;
    if outer.tag() != Tag::Sequence { return None; }
    let mut body = SliceReader::new(outer.value()).ok()?;
    let version = u8::decode(&mut body).ok()?;
    let algorithm = AlgorithmIdentifierRef::decode(&mut body).ok()?;
    let private_key = OctetStringRef::decode(&mut body).ok()?;
    match private_key.as_bytes() {
        [SEED_TAG, length, seed @ ..] if version == 0 && algorithm == identifier && usize::from(*length) == seed.len() => Some(seed),
        _ => None,
    }
}

fn exported_jwk(algorithm: AkpAlgorithm, public: &[u8], usages: &[KeyUsage]) -> JsonWebKey {
    let mut jwk = JsonWebKey::exported(JwkKeyType::Akp, usages);
    jwk.set_string("alg", algorithm.name());
    jwk.set_bytes("pub", public);
    jwk
}

/// An ML-DSA signing key or a decapsulation key.
pub struct AkpPrivateKey {
    algorithm: AkpAlgorithm,
    seed: Zeroizing<Vec<u8>>,
    public: Vec<u8>,
    extractable: Extractability,
    usages: Vec<KeyUsage>,
}

impl std::fmt::Debug for AkpPrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AkpPrivateKey").field("algorithm", &self.algorithm).finish_non_exhaustive()
    }
}

/// An ML-DSA verifying key or an encapsulation key.
pub struct AkpPublicKey {
    algorithm: AkpAlgorithm,
    public: Vec<u8>,
    extractable: Extractability,
    usages: Vec<KeyUsage>,
}

impl std::fmt::Debug for AkpPublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AkpPublicKey").field("algorithm", &self.algorithm).finish_non_exhaustive()
    }
}

/// A key pair generated from system entropy.
#[derive(Debug)]
pub struct AkpKeyPair {
    pub private_key: AkpPrivateKey,
    pub public_key: AkpPublicKey,
}

impl AkpKeyPair {
    pub fn generate(algorithm: AkpAlgorithm, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let (public, private): (Vec<_>, Vec<_>) = usages.iter().copied().partition(|usage| algorithm.public_usages().contains(usage));
        let public_usages = permitted_usages(&public, algorithm.public_usages())?;
        let private_usages = permitted_usages(&private, algorithm.private_usages())?;
        let seed = random_key_bytes(u32::try_from(algorithm.seed_length() * 8).map_err(|_| Error::Operation)?)?;
        let public = algorithm.public_from_seed(&seed)?;
        require_some_usage(&private_usages)?;
        Ok(Self {
            public_key: AkpPublicKey { algorithm, public: public.clone(), extractable: Extractability::Extractable, usages: public_usages },
            private_key: AkpPrivateKey { algorithm, seed, public, extractable, usages: private_usages },
        })
    }
}

impl AkpPrivateKey {
    pub fn algorithm(&self) -> AkpAlgorithm { self.algorithm }
    pub fn usages(&self) -> &[KeyUsage] { &self.usages }
    pub fn extractability(&self) -> Extractability { self.extractable }

    fn from_seed(algorithm: AkpAlgorithm, seed: &[u8], extractable: Extractability, usages: Vec<KeyUsage>) -> Result<Self, Error> {
        let public = algorithm.public_from_seed(seed)?;
        require_some_usage(&usages)?;
        Ok(Self { algorithm, seed: Zeroizing::new(seed.to_vec()), public, extractable, usages })
    }

    pub fn import_raw_seed(algorithm: AkpAlgorithm, seed: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = permitted_usages(usages, algorithm.private_usages())?;
        Self::from_seed(algorithm, seed, extractable, usages)
    }

    /// Imports a seed-only PKCS#8 private key. The hybrid KEM has no such format.
    pub fn import_pkcs8(algorithm: AkpAlgorithm, der: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let identifier = algorithm.identifier().ok_or(Error::UnsupportedImportFormat)?;
        let usages = permitted_usages(usages, algorithm.private_usages())?;
        let seed = pkcs8_seed(identifier, der).ok_or(Error::Data)?;
        Self::from_seed(algorithm, seed, extractable, usages)
    }

    pub fn import_jwk(algorithm: AkpAlgorithm, input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let (usages, public) = algorithm.jwk_public(input, extractable, usages, algorithm.private_usages())?;
        let seed = input.bytes("priv")?;
        if algorithm.public_from_seed(&seed)? != public { return Err(Error::Data); }
        require_some_usage(&usages)?;
        Ok(Self { algorithm, seed, public, extractable, usages })
    }

    fn check_extractable(&self) -> Result<(), Error> {
        if self.extractable == Extractability::Extractable { Ok(()) } else { Err(Error::NotExtractable) }
    }

    pub fn export_raw_seed(&self) -> Result<Vec<u8>, Error> {
        self.check_extractable()?;
        Ok(self.seed.to_vec())
    }

    pub fn export_pkcs8(&self) -> Result<Vec<u8>, Error> {
        self.check_extractable()?;
        let identifier = self.algorithm.identifier().ok_or(Error::UnsupportedExportFormat)?;
        let length = u8::try_from(self.seed.len()).map_err(|_| Error::Operation)?;
        let mut private_key = Zeroizing::new(vec![SEED_TAG, length]);
        private_key.extend_from_slice(&self.seed);
        PrivateKeyInfo::new(identifier, &private_key).to_der().map_err(|_| Error::Operation)
    }

    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> {
        self.check_extractable()?;
        let mut jwk = exported_jwk(self.algorithm, &self.public, &self.usages);
        jwk.set_bytes("priv", &self.seed);
        Ok(jwk)
    }

    /// Returns the public half with the requested usages.
    pub fn public_key(&self, usages: &[KeyUsage]) -> Result<AkpPublicKey, Error> {
        let usages = permitted_usages(usages, self.algorithm.public_usages())?;
        Ok(AkpPublicKey { algorithm: self.algorithm, public: self.public.clone(), extractable: Extractability::Extractable, usages })
    }

    /// Signs with fresh randomness. The context holds at most 255 bytes.
    pub fn sign(&self, message: &[u8], context: &[u8]) -> Result<Vec<u8>, Error> {
        if !self.usages.contains(&KeyUsage::Sign) { return Err(Error::UsageNotPermitted); }
        let AkpAlgorithm::MlDsa(algorithm) = self.algorithm else { return Err(Error::AlgorithmMismatch); };
        algorithm.sign(&self.seed, message, context, &mut GraviolaRng)
    }

    pub(crate) fn decapsulate(&self, usage: KeyUsage, ciphertext: &[u8]) -> Result<Zeroizing<[u8; SHARED_KEY_LENGTH]>, Error> {
        if !self.usages.contains(&usage) { return Err(Error::UsageNotPermitted); }
        let AkpAlgorithm::Kem(algorithm) = self.algorithm else { return Err(Error::AlgorithmMismatch); };
        algorithm.decapsulate(&self.seed, ciphertext)
    }
}

impl AkpPublicKey {
    pub fn algorithm(&self) -> AkpAlgorithm { self.algorithm }
    pub fn usages(&self) -> &[KeyUsage] { &self.usages }
    pub fn extractability(&self) -> Extractability { self.extractable }

    pub fn import_raw_public(algorithm: AkpAlgorithm, public_key: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = permitted_usages(usages, algorithm.public_usages())?;
        algorithm.check_public_key(public_key)?;
        Ok(Self { algorithm, public: public_key.to_vec(), extractable, usages })
    }

    /// Imports an SPKI public key. The hybrid KEM has no such format.
    pub fn import_spki(algorithm: AkpAlgorithm, der: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let identifier = algorithm.identifier().ok_or(Error::UnsupportedImportFormat)?;
        permitted_usages(usages, algorithm.public_usages())?;
        let key = SubjectPublicKeyInfoRef::from_der(der).map_err(|_| Error::Data)?;
        if key.algorithm != identifier { return Err(Error::Data); }
        let public = key.subject_public_key.as_bytes().ok_or(Error::Data)?;
        Self::import_raw_public(algorithm, public, extractable, usages)
    }

    pub fn import_jwk(algorithm: AkpAlgorithm, input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let (usages, public) = algorithm.jwk_public(input, extractable, usages, algorithm.public_usages())?;
        if input.contains("priv") { return Err(Error::Data); }
        Ok(Self { algorithm, public, extractable, usages })
    }

    fn check_extractable(&self) -> Result<(), Error> {
        if self.extractable == Extractability::Extractable { Ok(()) } else { Err(Error::NotExtractable) }
    }

    pub fn export_raw_public(&self) -> Result<Vec<u8>, Error> {
        self.check_extractable()?;
        Ok(self.public.clone())
    }

    pub fn export_spki(&self) -> Result<Vec<u8>, Error> {
        self.check_extractable()?;
        let algorithm = self.algorithm.identifier().ok_or(Error::UnsupportedExportFormat)?;
        let subject_public_key = BitStringRef::from_bytes(&self.public).map_err(|_| Error::Operation)?;
        SubjectPublicKeyInfoRef { algorithm, subject_public_key }.to_der().map_err(|_| Error::Operation)
    }

    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> {
        self.check_extractable()?;
        Ok(exported_jwk(self.algorithm, &self.public, &self.usages))
    }

    pub fn verify(&self, signature: &[u8], message: &[u8], context: &[u8]) -> Result<bool, Error> {
        if !self.usages.contains(&KeyUsage::Verify) { return Err(Error::UsageNotPermitted); }
        let AkpAlgorithm::MlDsa(algorithm) = self.algorithm else { return Err(Error::AlgorithmMismatch); };
        algorithm.verify(&self.public, signature, message, context)
    }

    pub(crate) fn encapsulate(&self, usage: KeyUsage) -> Result<SharedSecret, Error> {
        if !self.usages.contains(&usage) { return Err(Error::UsageNotPermitted); }
        let AkpAlgorithm::Kem(algorithm) = self.algorithm else { return Err(Error::AlgorithmMismatch); };
        algorithm.encapsulate(&self.public)
    }
}
