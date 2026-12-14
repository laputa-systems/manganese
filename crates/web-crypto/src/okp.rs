use graviola::key_agreement::x25519;
use graviola::signing::eddsa::{Ed25519SigningKey, Ed25519VerifyingKey};
use pkcs8::der::asn1::{BitStringRef, OctetStringRef};
use pkcs8::der::{Decode, Encode};
use pkcs8::{AlgorithmIdentifierRef, ObjectIdentifier, PrivateKeyInfo, SubjectPublicKeyInfoRef, Version};
use zeroize::Zeroizing;

use crate::jwk::{Expected, JwkKeyType};
use crate::key::{permitted_usages, require_some_usage};
use crate::{CryptoKey, DerivedKeyAlgorithm, Error, Extractability, JsonWebKey, KeyUsage, mask_partial_byte, subtle_crypto};

/// Web Crypto algorithms whose keys use the JWK OKP representation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OkpAlgorithm {
    Ed25519,
    X25519,
}

impl OkpAlgorithm {
    /// The algorithm and JWK `crv` name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ed25519 => "Ed25519",
            Self::X25519 => "X25519",
        }
    }

    fn identifier(self) -> AlgorithmIdentifierRef<'static> {
        let oid = match self {
            Self::Ed25519 => ObjectIdentifier::new_unwrap("1.3.101.112"),
            Self::X25519 => ObjectIdentifier::new_unwrap("1.3.101.110"),
        };
        AlgorithmIdentifierRef { oid, parameters: None }
    }

    fn private_usages(self) -> &'static [KeyUsage] {
        match self {
            Self::Ed25519 => &[KeyUsage::Sign],
            Self::X25519 => &[KeyUsage::DeriveKey, KeyUsage::DeriveBits],
        }
    }

    fn public_usages(self) -> &'static [KeyUsage] {
        match self {
            Self::Ed25519 => &[KeyUsage::Verify],
            Self::X25519 => &[],
        }
    }

    fn key_length_error(self) -> Error {
        match self {
            Self::Ed25519 => Error::Ed25519KeyLength,
            Self::X25519 => Error::X25519KeyLength,
        }
    }

    /// Reads the public key of a JWK after checking its policy members and curve.
    fn jwk_public(self, input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage],
                  allowed: &[KeyUsage]) -> Result<(Vec<KeyUsage>, [u8; 32]), Error> {
        input.check_policy(Expected { kty: JwkKeyType::Okp, extractable, usages })?;
        if input.required_string("crv")? != self.name() { return Err(Error::JwkIncorrectCurve); }
        if self == Self::Ed25519 { input.check_algorithm(&["Ed25519", "EdDSA"])?; }
        let usages = permitted_usages(usages, allowed)?;
        let x = input.octets("x", 32)?;
        Ok((usages, x.as_slice().try_into().expect("x has 32 bytes")))
    }
}

fn exported_jwk(algorithm: OkpAlgorithm, public: &[u8; 32], usages: &[KeyUsage]) -> JsonWebKey {
    let mut jwk = JsonWebKey::exported(JwkKeyType::Okp, usages);
    jwk.set_string("crv", algorithm.name());
    jwk.set_bytes("x", public);
    if algorithm == OkpAlgorithm::Ed25519 { jwk.set_string("alg", algorithm.name()); }
    jwk
}

struct KeyPolicy {
    extractable: Extractability,
    usages: Vec<KeyUsage>,
}

impl KeyPolicy {
    fn export(&self) -> Result<(), Error> {
        if self.extractable == Extractability::Extractable { Ok(()) } else { Err(Error::NotExtractable) }
    }

    fn require(&self, usage: KeyUsage) -> Result<(), Error> {
        if self.usages.contains(&usage) { Ok(()) } else { Err(Error::UsageNotPermitted) }
    }
}

enum PrivateMaterial {
    Ed25519(Ed25519SigningKey),
    X25519(x25519::StaticPrivateKey),
}

impl PrivateMaterial {
    fn algorithm(&self) -> OkpAlgorithm {
        match self {
            Self::Ed25519(_) => OkpAlgorithm::Ed25519,
            Self::X25519(_) => OkpAlgorithm::X25519,
        }
    }

    fn from_bytes(algorithm: OkpAlgorithm, bytes: &[u8]) -> Result<Self, Error> {
        match algorithm {
            OkpAlgorithm::Ed25519 => Ed25519SigningKey::from_bytes(bytes).map(Self::Ed25519),
            OkpAlgorithm::X25519 => x25519::StaticPrivateKey::try_from_slice(bytes).map(Self::X25519),
        }.map_err(|_| Error::Data)
    }

    fn public(&self) -> [u8; 32] {
        match self {
            Self::Ed25519(key) => key.public_key().as_bytes(),
            Self::X25519(key) => key.public_key().as_bytes(),
        }
    }

    fn secret(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(match self {
            Self::Ed25519(key) => key.as_seed(),
            Self::X25519(key) => key.as_bytes(),
        })
    }
}

/// An Ed25519 signing key or an X25519 agreement key.
pub struct OkpPrivateKey {
    material: PrivateMaterial,
    policy: KeyPolicy,
}

impl std::fmt::Debug for OkpPrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OkpPrivateKey").field("algorithm", &self.algorithm()).finish_non_exhaustive()
    }
}

/// An Ed25519 verifying key or an X25519 peer key.
pub struct OkpPublicKey {
    algorithm: OkpAlgorithm,
    bytes: [u8; 32],
    policy: KeyPolicy,
}

impl std::fmt::Debug for OkpPublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OkpPublicKey").field("algorithm", &self.algorithm).finish_non_exhaustive()
    }
}

/// An OKP key pair generated from system entropy.
#[derive(Debug)]
pub struct OkpKeyPair {
    pub private_key: OkpPrivateKey,
    pub public_key: OkpPublicKey,
}

impl OkpKeyPair {
    pub fn generate(algorithm: OkpAlgorithm, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let (public, private): (Vec<_>, Vec<_>) = usages.iter().copied().partition(|usage| algorithm.public_usages().contains(usage));
        let public_usages = permitted_usages(&public, algorithm.public_usages())?;
        let private_usages = permitted_usages(&private, algorithm.private_usages())?;
        let material = match algorithm {
            OkpAlgorithm::Ed25519 => Ed25519SigningKey::generate().map(PrivateMaterial::Ed25519),
            OkpAlgorithm::X25519 => x25519::StaticPrivateKey::new_random().map(PrivateMaterial::X25519),
        }.map_err(|_| Error::Operation)?;
        require_some_usage(&private_usages)?;
        let bytes = material.public();
        Ok(Self {
            private_key: OkpPrivateKey { material, policy: KeyPolicy { extractable, usages: private_usages } },
            public_key: OkpPublicKey { algorithm, bytes, policy: KeyPolicy { extractable: Extractability::Extractable, usages: public_usages } },
        })
    }
}

impl OkpPrivateKey {
    pub fn algorithm(&self) -> OkpAlgorithm { self.material.algorithm() }
    pub fn usages(&self) -> &[KeyUsage] { &self.policy.usages }
    pub fn extractability(&self) -> Extractability { self.policy.extractable }

    /// Returns the public half with the requested usages.
    pub fn public_key(&self, usages: &[KeyUsage]) -> Result<OkpPublicKey, Error> {
        let algorithm = self.algorithm();
        let usages = permitted_usages(usages, algorithm.public_usages())?;
        let policy = KeyPolicy { extractable: Extractability::Extractable, usages };
        Ok(OkpPublicKey { algorithm, bytes: self.material.public(), policy })
    }

    /// Imports the RFC 8410 PKCS#8 private key for the selected algorithm.
    pub fn import_pkcs8(algorithm: OkpAlgorithm, der: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = permitted_usages(usages, algorithm.private_usages())?;
        let key = PrivateKeyInfo::from_der(der).map_err(|_| Error::Data)?;
        if key.algorithm != algorithm.identifier() || key.version() != Version::V1 { return Err(Error::Data); }
        let octets = OctetStringRef::from_der(key.private_key).map_err(|_| Error::Data)?;
        let material = PrivateMaterial::from_bytes(algorithm, octets.as_bytes())?;
        require_some_usage(&usages)?;
        Ok(Self { material, policy: KeyPolicy { extractable, usages } })
    }

    /// Exports a v1 RFC 8410 PKCS#8 private key.
    pub fn export_pkcs8(&self) -> Result<Vec<u8>, Error> {
        self.policy.export()?;
        let bytes = self.material.secret();
        let octets = OctetStringRef::new(&*bytes).map_err(|_| Error::Operation)?;
        let encoded = Zeroizing::new(octets.to_der().map_err(|_| Error::Operation)?);
        PrivateKeyInfo::new(self.algorithm().identifier(), &encoded).to_der().map_err(|_| Error::Operation)
    }

    pub fn import_jwk(algorithm: OkpAlgorithm, input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let (usages, expected) = algorithm.jwk_public(input, extractable, usages, algorithm.private_usages())?;
        let secret = input.octets("d", 32)?;
        let material = PrivateMaterial::from_bytes(algorithm, &secret)?;
        if expected != material.public() { return Err(Error::Data); }
        require_some_usage(&usages)?;
        Ok(Self { material, policy: KeyPolicy { extractable, usages } })
    }

    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> {
        self.policy.export()?;
        let mut jwk = exported_jwk(self.algorithm(), &self.material.public(), self.usages());
        jwk.set_bytes("d", &*self.material.secret());
        Ok(jwk)
    }

    pub fn sign(&self, message: &[u8]) -> Result<[u8; 64], Error> {
        self.policy.require(KeyUsage::Sign)?;
        match &self.material {
            PrivateMaterial::Ed25519(key) => Ok(key.sign(message)),
            PrivateMaterial::X25519(_) => Err(Error::AlgorithmMismatch),
        }
    }

    /// Returns the requested leading bits of the X25519 shared secret.
    pub fn derive_bits(&self, peer: &OkpPublicKey, length_bits: Option<usize>) -> Result<Vec<u8>, Error> {
        self.policy.require(KeyUsage::DeriveBits)?;
        self.agreed_bits(peer, length_bits).map(|mut bits| std::mem::take(&mut *bits))
    }

    /// Derives a key using the private key's derive-key permission.
    pub fn derive_key(&self, peer: &OkpPublicKey, algorithm: DerivedKeyAlgorithm,
        extractable: Extractability, usages: &[KeyUsage]) -> Result<CryptoKey, Error> {
        self.policy.require(KeyUsage::DeriveKey)?;
        subtle_crypto::derived_key(algorithm, extractable, usages, |length| self.agreed_bits(peer, length))
    }

    fn agreed_bits(&self, peer: &OkpPublicKey, length_bits: Option<usize>) -> Result<Zeroizing<Vec<u8>>, Error> {
        let PrivateMaterial::X25519(key) = &self.material else { return Err(Error::AlgorithmMismatch); };
        if peer.algorithm != OkpAlgorithm::X25519 { return Err(Error::X25519PeerAlgorithm); }
        let peer = x25519::PublicKey::from_array(&peer.bytes);
        let secret = key.diffie_hellman(&peer).map_err(|_| Error::Operation)?;
        let length_bits = length_bits.unwrap_or(256);
        if length_bits > 256 { return Err(Error::X25519LengthTooLong); }
        let mut bytes = Zeroizing::new(secret.0[..length_bits.div_ceil(8)].to_vec());
        mask_partial_byte(&mut bytes, length_bits);
        Ok(bytes)
    }
}

impl OkpPublicKey {
    pub fn algorithm(&self) -> OkpAlgorithm { self.algorithm }
    pub fn usages(&self) -> &[KeyUsage] { &self.policy.usages }
    pub fn extractability(&self) -> Extractability { self.policy.extractable }

    pub fn import_raw(algorithm: OkpAlgorithm, bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = permitted_usages(usages, algorithm.public_usages())?;
        let bytes = bytes.try_into().map_err(|_| algorithm.key_length_error())?;
        Ok(Self { algorithm, bytes, policy: KeyPolicy { extractable, usages } })
    }

    pub fn export_raw(&self) -> Result<[u8; 32], Error> {
        self.policy.export()?;
        Ok(self.bytes)
    }

    pub fn import_spki(algorithm: OkpAlgorithm, der: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = permitted_usages(usages, algorithm.public_usages())?;
        let key = SubjectPublicKeyInfoRef::from_der(der).map_err(|_| Error::Data)?;
        if key.algorithm != algorithm.identifier() { return Err(Error::Data); }
        let public = key.subject_public_key.as_bytes().ok_or(Error::Data)?;
        Self::import_raw(algorithm, public, extractable, &usages)
    }

    pub fn export_spki(&self) -> Result<Vec<u8>, Error> {
        self.policy.export()?;
        let subject_public_key = BitStringRef::from_bytes(&self.bytes).map_err(|_| Error::Operation)?;
        let key = SubjectPublicKeyInfoRef { algorithm: self.algorithm.identifier(), subject_public_key };
        key.to_der().map_err(|_| Error::Operation)
    }

    pub fn import_jwk(algorithm: OkpAlgorithm, input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let (usages, bytes) = algorithm.jwk_public(input, extractable, usages, algorithm.public_usages())?;
        if input.contains("d") { return Err(Error::Data); }
        Ok(Self { algorithm, bytes, policy: KeyPolicy { extractable, usages } })
    }

    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> {
        self.policy.export()?;
        Ok(exported_jwk(self.algorithm, &self.bytes, self.usages()))
    }

    pub fn verify(&self, signature: &[u8], message: &[u8]) -> Result<bool, Error> {
        self.policy.require(KeyUsage::Verify)?;
        if self.algorithm != OkpAlgorithm::Ed25519 { return Err(Error::AlgorithmMismatch); }
        Ok(Ed25519VerifyingKey::from_bytes(&self.bytes).is_ok_and(|key| key.verify(signature, message).is_ok()))
    }
}
