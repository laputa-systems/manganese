use graviola::hashing::{Sha256, Sha384, Sha512};
use graviola::key_agreement::{p256 as agreement256, p384 as agreement384};
use graviola::signing::ecdsa::{P256, P384, SigningKey, VerifyingKey};
use p256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use pkcs8::der::asn1::{AnyRef, BitStringRef};
use pkcs8::der::{Decode, Encode, Tag};
use pkcs8::{AlgorithmIdentifierRef, ObjectIdentifier, PrivateKeyInfo, SubjectPublicKeyInfoRef, Version};
use zeroize::Zeroizing;

use crate::{DerivedKey, DerivedKeyAlgorithm, Error, Extractability, HashAlgorithm, KeyUsage, jwk, mask_partial_byte, ordered_usages};

const EC_PUBLIC_KEY_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
const P256_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7");
const P384_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.0.34");

/// Named curves supported by the EC backend.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NamedCurve {
    P256,
    P384,
}

impl NamedCurve {
    fn coordinate_size(self) -> usize {
        match self { Self::P256 => 32, Self::P384 => 48 }
    }

    fn name(self) -> &'static str {
        match self { Self::P256 => "P-256", Self::P384 => "P-384" }
    }

    fn oid(self) -> &'static ObjectIdentifier {
        match self { Self::P256 => &P256_OID, Self::P384 => &P384_OID }
    }

    fn identifier(self) -> AlgorithmIdentifierRef<'static> {
        let parameters = AnyRef::new(Tag::ObjectIdentifier, self.oid().as_bytes()).expect("valid named curve OID");
        AlgorithmIdentifierRef { oid: EC_PUBLIC_KEY_OID, parameters: Some(parameters) }
    }

    fn canonical_point(self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        match self {
            Self::P256 => p256::PublicKey::from_sec1_bytes(bytes).map(|point| point.to_encoded_point(false).as_bytes().to_vec()),
            Self::P384 => p384::PublicKey::from_sec1_bytes(bytes).map(|point| point.to_encoded_point(false).as_bytes().to_vec()),
        }.map_err(|_| Error::Data)
    }
}

/// Algorithms whose keys contain points on a NIST elliptic curve.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EcAlgorithm {
    Ecdsa(NamedCurve),
    Ecdh(NamedCurve),
}

impl EcAlgorithm {
    fn curve(self) -> NamedCurve {
        match self { Self::Ecdsa(curve) | Self::Ecdh(curve) => curve }
    }

    fn private_usages(self) -> &'static [KeyUsage] {
        match self {
            Self::Ecdsa(_) => &[KeyUsage::Sign],
            Self::Ecdh(_) => &[KeyUsage::DeriveKey, KeyUsage::DeriveBits],
        }
    }

    fn public_usages(self) -> &'static [KeyUsage] {
        match self {
            Self::Ecdsa(_) => &[KeyUsage::Verify],
            Self::Ecdh(_) => &[],
        }
    }
}

/// EC JSON Web Key fields after Web IDL conversion.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct EcJsonWebKey {
    pub kty: Option<String>,
    pub crv: Option<String>,
    pub x: Option<String>,
    pub y: Option<String>,
    pub d: Option<String>,
    pub alg: Option<String>,
    pub key_use: Option<String>,
    pub key_ops: Option<Vec<String>>,
    pub ext: Option<bool>,
}

impl std::fmt::Debug for EcJsonWebKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EcJsonWebKey").field("crv", &self.crv).finish_non_exhaustive()
    }
}

impl EcJsonWebKey {
    fn point(&self, algorithm: EcAlgorithm, extractable: Extractability, usages: &[KeyUsage]) -> Result<Vec<u8>, Error> {
        let curve = algorithm.curve();
        if self.kty.as_deref() != Some("EC") || self.crv.as_deref() != Some(curve.name()) { return Err(Error::Data); }
        let key_use = match algorithm {
            EcAlgorithm::Ecdsa(curve) => {
                let expected_alg = match curve { NamedCurve::P256 => "ES256", NamedCurve::P384 => "ES384" };
                if self.alg.as_deref().is_some_and(|alg| alg != expected_alg) { return Err(Error::Data); }
                "sig"
            }
            EcAlgorithm::Ecdh(_) => "enc",
        };
        jwk::validate_policy(self.key_use.as_deref(), self.key_ops.as_deref(), self.ext, extractable, usages, key_use)?;
        let x = jwk::decode(self.x.as_deref().ok_or(Error::Data)?)?;
        let y = jwk::decode(self.y.as_deref().ok_or(Error::Data)?)?;
        if x.len() != curve.coordinate_size() || y.len() != curve.coordinate_size() { return Err(Error::Data); }
        Ok([&[4], x.as_slice(), y.as_slice()].concat())
    }

    fn export(point: &[u8], curve: NamedCurve, usages: &[KeyUsage]) -> Self {
        let (x, y) = point[1..].split_at(curve.coordinate_size());
        Self {
            kty: Some("EC".into()), crv: Some(curve.name().into()),
            x: Some(jwk::encode(x)), y: Some(jwk::encode(y)), d: None, alg: None, key_use: None,
            key_ops: Some(usages.iter().map(|usage| usage.name().into()).collect()), ext: Some(true),
        }
    }
}

enum PrivateMaterial {
    P256(SigningKey<P256>),
    P384(SigningKey<P384>),
}

impl PrivateMaterial {
    fn point(&self) -> Vec<u8> {
        match self {
            Self::P256(key) => key.private_key.public_key_uncompressed().to_vec(),
            Self::P384(key) => key.private_key.public_key_uncompressed().to_vec(),
        }
    }

    fn from_scalar(curve: NamedCurve, bytes: &[u8]) -> Result<Self, Error> {
        match curve {
            NamedCurve::P256 => agreement256::StaticPrivateKey::from_bytes(bytes)
                .map(|private_key| Self::P256(SigningKey { private_key })),
            NamedCurve::P384 => agreement384::StaticPrivateKey::from_bytes(bytes)
                .map(|private_key| Self::P384(SigningKey { private_key })),
        }.map_err(|_| Error::Data)
    }

    fn encode_scalar(&self) -> String {
        match self {
            Self::P256(key) => jwk::encode(&*Zeroizing::new(key.private_key.as_bytes())),
            Self::P384(key) => jwk::encode(&*Zeroizing::new(key.private_key.as_bytes())),
        }
    }
}

/// An ECDSA signing key or an ECDH agreement key.
pub struct EcPrivateKey {
    algorithm: EcAlgorithm,
    material: PrivateMaterial,
    extractable: Extractability,
    usages: Vec<KeyUsage>,
}

impl std::fmt::Debug for EcPrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EcPrivateKey").field("algorithm", &self.algorithm).finish_non_exhaustive()
    }
}

/// An ECDSA verifying key or an ECDH peer key.
#[derive(Debug)]
pub struct EcPublicKey {
    algorithm: EcAlgorithm,
    point: Vec<u8>,
    extractable: Extractability,
    usages: Vec<KeyUsage>,
}

/// An EC key pair generated from system entropy.
#[derive(Debug)]
pub struct EcKeyPair {
    pub private_key: EcPrivateKey,
    pub public_key: EcPublicKey,
}

impl EcKeyPair {
    pub fn generate(algorithm: EcAlgorithm, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let (public, private): (Vec<_>, Vec<_>) = usages.iter().copied().partition(|usage| algorithm.public_usages().contains(usage));
        let public_usages = ordered_usages(&public, algorithm.public_usages())?;
        let private_usages = ordered_usages(&private, algorithm.private_usages())?;
        if private_usages.is_empty() { return Err(Error::Syntax); }
        let material = match algorithm.curve() {
            NamedCurve::P256 => SigningKey::generate().map(PrivateMaterial::P256),
            NamedCurve::P384 => SigningKey::generate().map(PrivateMaterial::P384),
        }.map_err(|_| Error::Operation)?;
        let public_key = EcPublicKey { algorithm, point: material.point(), extractable: Extractability::Extractable, usages: public_usages };
        let private_key = EcPrivateKey { algorithm, material, extractable, usages: private_usages };
        Ok(Self { private_key, public_key })
    }
}

impl EcPrivateKey {
    pub fn algorithm(&self) -> EcAlgorithm { self.algorithm }
    pub fn usages(&self) -> &[KeyUsage] { &self.usages }

    pub fn import_pkcs8(algorithm: EcAlgorithm, der: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, algorithm.private_usages())?;
        let info = PrivateKeyInfo::from_der(der).map_err(|_| Error::Data)?;
        let curve = algorithm.curve();
        if info.algorithm != curve.identifier() || info.version() != Version::V1 { return Err(Error::Data); }
        let key = sec1::EcPrivateKey::from_der(info.private_key).map_err(|_| Error::Data)?;
        if key.parameters.is_some_and(|params| params.named_curve() != Some(*curve.oid())) {
            return Err(Error::Data);
        }
        let first = key.private_key.iter().position(|&byte| byte != 0).ok_or(Error::Data)?;
        let scalar = &key.private_key[first..];
        let size = curve.coordinate_size();
        let mut padded = Zeroizing::new([0; 48]);
        let offset = size.checked_sub(scalar.len()).ok_or(Error::Data)?;
        padded[offset..size].copy_from_slice(scalar);
        let material = PrivateMaterial::from_scalar(curve, &padded[..size])?;
        if let Some(public_key) = key.public_key
            && curve.canonical_point(public_key)? != material.point() { return Err(Error::Data); }
        if usages.is_empty() { return Err(Error::Syntax); }
        Ok(Self { algorithm, material, extractable, usages })
    }

    pub fn export_pkcs8(&self) -> Result<Vec<u8>, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::InvalidAccess); }
        let mut der = Zeroizing::new([0; 256]);
        let encoded = match &self.material {
            PrivateMaterial::P256(key) => key.to_pkcs8_der(&mut *der),
            PrivateMaterial::P384(key) => key.to_pkcs8_der(&mut *der),
        }.map_err(|_| Error::Operation)?;
        Ok(encoded.to_vec())
    }

    pub fn import_jwk(algorithm: EcAlgorithm, input: &EcJsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, algorithm.private_usages())?;
        let expected = input.point(algorithm, extractable, &usages)?;
        let scalar = jwk::decode(input.d.as_deref().ok_or(Error::Data)?)?;
        if scalar.len() != algorithm.curve().coordinate_size() { return Err(Error::Data); }
        let material = PrivateMaterial::from_scalar(algorithm.curve(), &scalar)?;
        if material.point() != expected { return Err(Error::Data); }
        if usages.is_empty() { return Err(Error::Syntax); }
        Ok(Self { algorithm, material, extractable, usages })
    }

    pub fn export_jwk(&self) -> Result<EcJsonWebKey, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::InvalidAccess); }
        let mut jwk = EcJsonWebKey::export(&self.material.point(), self.algorithm.curve(), &self.usages);
        jwk.d = Some(self.material.encode_scalar());
        Ok(jwk)
    }

    /// Signs and returns a fixed-width r || s signature.
    pub fn sign(&self, hash: HashAlgorithm, message: &[u8]) -> Result<Vec<u8>, Error> {
        if !self.usages.contains(&KeyUsage::Sign) { return Err(Error::InvalidAccess); }
        let mut signature = [0; 96];
        let message_parts = &[message];
        let encoded = match (&self.material, hash) {
            (PrivateMaterial::P256(key), HashAlgorithm::Sha256) => key.sign::<Sha256>(message_parts, &mut signature),
            (PrivateMaterial::P256(key), HashAlgorithm::Sha384) => key.sign::<Sha384>(message_parts, &mut signature),
            (PrivateMaterial::P256(key), HashAlgorithm::Sha512) => key.sign::<Sha512>(message_parts, &mut signature),
            (PrivateMaterial::P384(key), HashAlgorithm::Sha256) => key.sign::<Sha256>(message_parts, &mut signature),
            (PrivateMaterial::P384(key), HashAlgorithm::Sha384) => key.sign::<Sha384>(message_parts, &mut signature),
            (PrivateMaterial::P384(key), HashAlgorithm::Sha512) => key.sign::<Sha512>(message_parts, &mut signature),
            (PrivateMaterial::P256(key), HashAlgorithm::Sha1) => {
                let scalar = Zeroizing::new(key.private_key.as_bytes());
                let key = p256::ecdsa::SigningKey::from_slice(&*scalar).map_err(|_| Error::Operation)?;
                let sig: p256::ecdsa::Signature = key.sign_prehash(&sha1_field::<32>(message)).map_err(|_| Error::Operation)?;
                return Ok(sig.to_bytes().to_vec());
            }
            (PrivateMaterial::P384(key), HashAlgorithm::Sha1) => {
                let scalar = Zeroizing::new(key.private_key.as_bytes());
                let key = p384::ecdsa::SigningKey::from_slice(&*scalar).map_err(|_| Error::Operation)?;
                let sig: p384::ecdsa::Signature = key.sign_prehash(&sha1_field::<48>(message)).map_err(|_| Error::Operation)?;
                return Ok(sig.to_bytes().to_vec());
            }
        }.map_err(|_| Error::Operation)?;
        Ok(encoded.to_vec())
    }

    pub fn derive_bits(&self, peer: &EcPublicKey, length_bits: Option<usize>) -> Result<Vec<u8>, Error> {
        if !self.usages.contains(&KeyUsage::DeriveBits) { return Err(Error::InvalidAccess); }
        let maximum = self.algorithm.curve().coordinate_size() * 8;
        let length = length_bits.unwrap_or(maximum);
        if length > maximum { return Err(Error::Operation); }
        let secret = self.agree(peer)?;
        let mut output = secret[..length.div_ceil(8)].to_vec();
        mask_partial_byte(&mut output, length);
        Ok(output)
    }

    pub fn derive_key(&self, peer: &EcPublicKey, algorithm: DerivedKeyAlgorithm, extractable: Extractability,
                      usages: &[KeyUsage]) -> Result<DerivedKey, Error> {
        if !self.usages.contains(&KeyUsage::DeriveKey) { return Err(Error::InvalidAccess); }
        let length = algorithm.length_bits()?;
        if length > self.algorithm.curve().coordinate_size() * 8 { return Err(Error::Operation); }
        let secret = self.agree(peer)?;
        algorithm.import(&secret[..length.div_ceil(8)], extractable, usages)
    }

    fn agree(&self, peer: &EcPublicKey) -> Result<Zeroizing<Vec<u8>>, Error> {
        if self.algorithm != peer.algorithm { return Err(Error::InvalidAccess); }
        match &self.material {
            PrivateMaterial::P256(key) => {
                let peer = agreement256::PublicKey::from_x962_uncompressed(&peer.point).map_err(|_| Error::Operation)?;
                key.private_key.diffie_hellman(&peer).map(|secret| Zeroizing::new(secret.0.to_vec()))
            }
            PrivateMaterial::P384(key) => {
                let peer = agreement384::PublicKey::from_x962_uncompressed(&peer.point).map_err(|_| Error::Operation)?;
                key.private_key.diffie_hellman(&peer).map(|secret| Zeroizing::new(secret.0.to_vec()))
            }
        }.map_err(|_| Error::Operation)
    }
}

impl EcPublicKey {
    pub fn algorithm(&self) -> EcAlgorithm { self.algorithm }
    pub fn usages(&self) -> &[KeyUsage] { &self.usages }

    pub fn import_raw(algorithm: EcAlgorithm, bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, algorithm.public_usages())?;
        let point = algorithm.curve().canonical_point(bytes)?;
        Ok(Self { algorithm, point, extractable, usages })
    }

    pub fn export_raw(&self) -> Result<Vec<u8>, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::InvalidAccess); }
        Ok(self.point.clone())
    }

    pub fn import_spki(algorithm: EcAlgorithm, der: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        ordered_usages(usages, algorithm.public_usages())?;
        let key = SubjectPublicKeyInfoRef::from_der(der).map_err(|_| Error::Data)?;
        if key.algorithm != algorithm.curve().identifier() { return Err(Error::Data); }
        let point = key.subject_public_key.as_bytes().ok_or(Error::Data)?;
        Self::import_raw(algorithm, point, extractable, usages)
    }

    pub fn export_spki(&self) -> Result<Vec<u8>, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::InvalidAccess); }
        let subject_public_key = BitStringRef::from_bytes(&self.point).map_err(|_| Error::Operation)?;
        let key = SubjectPublicKeyInfoRef { algorithm: self.algorithm.curve().identifier(), subject_public_key };
        key.to_der().map_err(|_| Error::Operation)
    }

    pub fn import_jwk(algorithm: EcAlgorithm, input: &EcJsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, algorithm.public_usages())?;
        let point = input.point(algorithm, extractable, &usages)?;
        if input.d.is_some() { return Err(Error::Data); }
        Self::import_raw(algorithm, &point, extractable, &usages)
    }

    pub fn export_jwk(&self) -> Result<EcJsonWebKey, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::InvalidAccess); }
        Ok(EcJsonWebKey::export(&self.point, self.algorithm.curve(), &self.usages))
    }

    pub fn verify(&self, hash: HashAlgorithm, signature: &[u8], message: &[u8]) -> Result<bool, Error> {
        if !self.usages.contains(&KeyUsage::Verify) { return Err(Error::InvalidAccess); }
        let message_parts = &[message];
        match (self.algorithm.curve(), hash) {
            (NamedCurve::P256, HashAlgorithm::Sha1) => {
                let Ok(signature) = p256::ecdsa::Signature::from_slice(signature) else { return Ok(false); };
                let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(&self.point).map_err(|_| Error::Operation)?;
                Ok(key.verify_prehash(&sha1_field::<32>(message), &signature).is_ok())
            }
            (NamedCurve::P384, HashAlgorithm::Sha1) => {
                let Ok(signature) = p384::ecdsa::Signature::from_slice(signature) else { return Ok(false); };
                let key = p384::ecdsa::VerifyingKey::from_sec1_bytes(&self.point).map_err(|_| Error::Operation)?;
                Ok(key.verify_prehash(&sha1_field::<48>(message), &signature).is_ok())
            }
            (NamedCurve::P256, hash) => {
                let key = VerifyingKey::<P256>::from_x962_uncompressed(&self.point).map_err(|_| Error::Operation)?;
                Ok(match hash {
                    HashAlgorithm::Sha256 => key.verify::<Sha256>(message_parts, signature),
                    HashAlgorithm::Sha384 => key.verify::<Sha384>(message_parts, signature),
                    HashAlgorithm::Sha512 => key.verify::<Sha512>(message_parts, signature),
                    HashAlgorithm::Sha1 => unreachable!("SHA-1 handled separately"),
                }.is_ok())
            }
            (NamedCurve::P384, hash) => {
                let key = VerifyingKey::<P384>::from_x962_uncompressed(&self.point).map_err(|_| Error::Operation)?;
                Ok(match hash {
                    HashAlgorithm::Sha256 => key.verify::<Sha256>(message_parts, signature),
                    HashAlgorithm::Sha384 => key.verify::<Sha384>(message_parts, signature),
                    HashAlgorithm::Sha512 => key.verify::<Sha512>(message_parts, signature),
                    HashAlgorithm::Sha1 => unreachable!("SHA-1 handled separately"),
                }.is_ok())
            }
        }
    }
}

fn sha1_field<const N: usize>(message: &[u8]) -> [u8; N] {
    let digest = crate::digest(HashAlgorithm::Sha1, message);
    let mut field = [0; N];
    field[N - digest.len()..].copy_from_slice(&digest);
    field
}
