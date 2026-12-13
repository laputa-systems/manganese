use graviola::key_agreement::x25519;
use graviola::signing::eddsa::{Ed25519SigningKey, Ed25519VerifyingKey};
use pkcs8::der::asn1::{BitStringRef, OctetStringRef};
use pkcs8::der::{Decode, Encode};
use pkcs8::{AlgorithmIdentifierRef, ObjectIdentifier, PrivateKeyInfo, SubjectPublicKeyInfoRef, Version};
use zeroize::Zeroizing;

use crate::{DerivedKey, DerivedKeyAlgorithm, Error, Extractability, KeyUsage, jwk, mask_partial_byte, ordered_usages};

/// Web Crypto algorithms whose keys use the JWK OKP representation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OkpAlgorithm {
    Ed25519,
    X25519,
}

impl OkpAlgorithm {
    fn name(self) -> &'static str {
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
}

/// OKP JSON Web Key fields after Web IDL conversion.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct OkpJsonWebKey {
    pub kty: Option<String>,
    pub crv: Option<String>,
    pub x: Option<String>,
    pub d: Option<String>,
    pub alg: Option<String>,
    pub key_use: Option<String>,
    pub key_ops: Option<Vec<String>>,
    pub ext: Option<bool>,
}

impl std::fmt::Debug for OkpJsonWebKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OkpJsonWebKey").field("crv", &self.crv).finish_non_exhaustive()
    }
}

impl OkpJsonWebKey {
    fn validate(&self, algorithm: OkpAlgorithm, extractable: Extractability, usages: &[KeyUsage]) -> Result<[u8; 32], Error> {
        if self.kty.as_deref() != Some("OKP") || self.crv.as_deref() != Some(algorithm.name()) {
            return Err(Error::Data);
        }
        let key_use = match algorithm {
            OkpAlgorithm::Ed25519 => {
                if self.alg.as_deref().is_some_and(|alg| alg != "Ed25519" && alg != "EdDSA") {
                    return Err(Error::Data);
                }
                "sig"
            }
            OkpAlgorithm::X25519 => "enc",
        };
        jwk::validate_policy(self.key_use.as_deref(), self.key_ops.as_deref(), self.ext, extractable, usages, key_use)?;
        let x = jwk::decode(self.x.as_deref().ok_or(Error::Data)?)?;
        x.as_slice().try_into().map_err(|_| Error::Data)
    }

    fn export(algorithm: OkpAlgorithm, public: &[u8; 32], usages: &[KeyUsage]) -> Self {
        Self {
            kty: Some("OKP".into()),
            crv: Some(algorithm.name().into()),
            x: Some(jwk::encode(public)),
            d: None,
            alg: (algorithm == OkpAlgorithm::Ed25519).then(|| "Ed25519".into()),
            key_use: None,
            key_ops: Some(usages.iter().map(|usage| usage.name().into()).collect()),
            ext: Some(true),
        }
    }
}

struct KeyPolicy {
    extractable: Extractability,
    usages: Vec<KeyUsage>,
}

impl KeyPolicy {
    fn export(&self) -> Result<(), Error> {
        if self.extractable == Extractability::Extractable { Ok(()) } else { Err(Error::InvalidAccess) }
    }

    fn require(&self, usage: KeyUsage) -> Result<(), Error> {
        if self.usages.contains(&usage) { Ok(()) } else { Err(Error::InvalidAccess) }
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
        let public_usages = ordered_usages(&public, algorithm.public_usages())?;
        let private_usages = ordered_usages(&private, algorithm.private_usages())?;
        if private_usages.is_empty() { return Err(Error::Syntax); }
        let material = match algorithm {
            OkpAlgorithm::Ed25519 => Ed25519SigningKey::generate().map(PrivateMaterial::Ed25519),
            OkpAlgorithm::X25519 => x25519::StaticPrivateKey::new_random().map(PrivateMaterial::X25519),
        }.map_err(|_| Error::Operation)?;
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

    /// Imports the RFC 8410 PKCS#8 private key for the selected algorithm.
    pub fn import_pkcs8(algorithm: OkpAlgorithm, der: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, algorithm.private_usages())?;
        let key = PrivateKeyInfo::from_der(der).map_err(|_| Error::Data)?;
        if key.algorithm != algorithm.identifier() || key.version() != Version::V1 { return Err(Error::Data); }
        let octets = OctetStringRef::from_der(key.private_key).map_err(|_| Error::Data)?;
        let material = PrivateMaterial::from_bytes(algorithm, octets.as_bytes())?;
        if usages.is_empty() { return Err(Error::Syntax); }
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

    pub fn import_jwk(algorithm: OkpAlgorithm, input: &OkpJsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, algorithm.private_usages())?;
        let expected = input.validate(algorithm, extractable, &usages)?;
        let secret = jwk::decode(input.d.as_deref().ok_or(Error::Data)?)?;
        let material = PrivateMaterial::from_bytes(algorithm, &secret)?;
        if expected != material.public() { return Err(Error::Data); }
        if usages.is_empty() { return Err(Error::Syntax); }
        Ok(Self { material, policy: KeyPolicy { extractable, usages } })
    }

    pub fn export_jwk(&self) -> Result<OkpJsonWebKey, Error> {
        self.policy.export()?;
        let mut jwk = OkpJsonWebKey::export(self.algorithm(), &self.material.public(), self.usages());
        jwk.d = Some(jwk::encode(&*self.material.secret()));
        Ok(jwk)
    }

    pub fn sign(&self, message: &[u8]) -> Result<[u8; 64], Error> {
        self.policy.require(KeyUsage::Sign)?;
        match &self.material {
            PrivateMaterial::Ed25519(key) => Ok(key.sign(message)),
            PrivateMaterial::X25519(_) => Err(Error::InvalidAccess),
        }
    }

    /// Returns the requested leading bits of the X25519 shared secret.
    pub fn derive_bits(&self, peer: &OkpPublicKey, length_bits: Option<usize>) -> Result<Vec<u8>, Error> {
        self.policy.require(KeyUsage::DeriveBits)?;
        let length_bits = length_bits.unwrap_or(256);
        if length_bits > 256 { return Err(Error::Operation); }
        let secret = self.shared_secret(peer)?;
        let mut bytes = secret.0[..length_bits.div_ceil(8)].to_vec();
        mask_partial_byte(&mut bytes, length_bits);
        Ok(bytes)
    }

    /// Derives a symmetric key using the private key's derive-key permission.
    pub fn derive_key(&self, peer: &OkpPublicKey, algorithm: DerivedKeyAlgorithm,
        extractable: Extractability, usages: &[KeyUsage]) -> Result<DerivedKey, Error> {
        self.policy.require(KeyUsage::DeriveKey)?;
        let length = algorithm.length_bits()?;
        if length > 256 { return Err(Error::Operation); }
        let secret = self.shared_secret(peer)?;
        algorithm.import(&secret.0[..length.div_ceil(8)], extractable, usages)
    }

    fn shared_secret(&self, peer: &OkpPublicKey) -> Result<x25519::SharedSecret, Error> {
        let PrivateMaterial::X25519(key) = &self.material else { return Err(Error::InvalidAccess); };
        if peer.algorithm != OkpAlgorithm::X25519 { return Err(Error::InvalidAccess); }
        let peer = x25519::PublicKey::from_array(&peer.bytes);
        key.diffie_hellman(&peer).map_err(|_| Error::Operation)
    }
}

impl OkpPublicKey {
    pub fn algorithm(&self) -> OkpAlgorithm { self.algorithm }
    pub fn usages(&self) -> &[KeyUsage] { &self.policy.usages }

    pub fn import_raw(algorithm: OkpAlgorithm, bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, algorithm.public_usages())?;
        let bytes = bytes.try_into().map_err(|_| Error::Data)?;
        Ok(Self { algorithm, bytes, policy: KeyPolicy { extractable, usages } })
    }

    pub fn export_raw(&self) -> Result<[u8; 32], Error> {
        self.policy.export()?;
        Ok(self.bytes)
    }

    pub fn import_spki(algorithm: OkpAlgorithm, der: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, algorithm.public_usages())?;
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

    pub fn import_jwk(algorithm: OkpAlgorithm, input: &OkpJsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, algorithm.public_usages())?;
        let bytes = input.validate(algorithm, extractable, &usages)?;
        if input.d.is_some() { return Err(Error::Data); }
        Self::import_raw(algorithm, &bytes, extractable, &usages)
    }

    pub fn export_jwk(&self) -> Result<OkpJsonWebKey, Error> {
        self.policy.export()?;
        Ok(OkpJsonWebKey::export(self.algorithm, &self.bytes, self.usages()))
    }

    pub fn verify(&self, signature: &[u8], message: &[u8]) -> Result<bool, Error> {
        self.policy.require(KeyUsage::Verify)?;
        if self.algorithm != OkpAlgorithm::Ed25519 { return Err(Error::InvalidAccess); }
        Ok(Ed25519VerifyingKey::from_bytes(&self.bytes).is_ok_and(|key| key.verify(signature, message).is_ok()))
    }
}
