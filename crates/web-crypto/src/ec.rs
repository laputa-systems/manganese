use graviola::hashing::{Sha256, Sha384, Sha512};
use graviola::key_agreement::{p256 as agreement256, p384 as agreement384};
use graviola::signing::ecdsa::{P256, P384, SigningKey, VerifyingKey};
use p256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use p256::elliptic_curve::rand_core::{self, CryptoRng, RngCore};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p521::ecdsa::signature::hazmat::RandomizedPrehashSigner;
use pkcs8::der::asn1::{AnyRef, BitStringRef};
use pkcs8::der::{Decode, Encode, Tag};
use pkcs8::{AlgorithmIdentifierRef, ObjectIdentifier, PrivateKeyInfo, SubjectPublicKeyInfoRef};
use zeroize::Zeroizing;

use crate::jwk::{Expected, JwkKeyType};
use crate::key::{GraviolaRng, permitted_usages, require_some_usage};
use crate::private_key_info::ImportedPrivateKeyInfo;
use crate::{CryptoKey, DerivedKeyAlgorithm, Error, Extractability, HashAlgorithm, JsonWebKey, KeyUsage, mask_partial_byte, subtle_crypto};

/// Chromium parses P-224 keys although no operation accepts that curve.
const P224_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.0.33");
const EC_PUBLIC_KEY_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
const P256_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7");
const P384_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.0.34");
const P521_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.0.35");

impl RngCore for GraviolaRng {
    fn next_u32(&mut self) -> u32 {
        let mut bytes = [0; 4];
        self.fill_bytes(&mut bytes);
        u32::from_ne_bytes(bytes)
    }

    fn next_u64(&mut self) -> u64 {
        let mut bytes = [0; 8];
        self.fill_bytes(&mut bytes);
        u64::from_ne_bytes(bytes)
    }

    fn fill_bytes(&mut self, bytes: &mut [u8]) { graviola::random::fill(bytes).expect("the system random source is available") }

    fn try_fill_bytes(&mut self, bytes: &mut [u8]) -> Result<(), rand_core::Error> {
        self.fill_bytes(bytes);
        Ok(())
    }
}

impl CryptoRng for GraviolaRng {}

/// Named curves supported by the EC backend.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NamedCurve {
    P256,
    P384,
    P521,
}

impl NamedCurve {
    fn coordinate_size(self) -> usize {
        match self { Self::P256 => 32, Self::P384 => 48, Self::P521 => 66 }
    }

    /// The `namedCurve` and JWK `crv` name.
    pub fn name(self) -> &'static str {
        match self { Self::P256 => "P-256", Self::P384 => "P-384", Self::P521 => "P-521" }
    }

    fn oid(self) -> &'static ObjectIdentifier {
        match self { Self::P256 => &P256_OID, Self::P384 => &P384_OID, Self::P521 => &P521_OID }
    }

    fn from_oid(oid: ObjectIdentifier) -> Option<Self> {
        [Self::P256, Self::P384, Self::P521].into_iter().find(|curve| *curve.oid() == oid)
    }

    fn identifier(self) -> AlgorithmIdentifierRef<'static> {
        let parameters = AnyRef::new(Tag::ObjectIdentifier, self.oid().as_bytes()).expect("valid named curve OID");
        AlgorithmIdentifierRef { oid: EC_PUBLIC_KEY_OID, parameters: Some(parameters) }
    }

    fn canonical_point(self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        check_point_encoding(bytes)?;
        match self {
            Self::P256 => p256::PublicKey::from_sec1_bytes(bytes).map(|point| point.to_encoded_point(false).as_bytes().to_vec()),
            Self::P384 => p384::PublicKey::from_sec1_bytes(bytes).map(|point| point.to_encoded_point(false).as_bytes().to_vec()),
            Self::P521 => p521::PublicKey::from_sec1_bytes(bytes).map(|point| point.to_encoded_point(false).as_bytes().to_vec()),
        }.map_err(|_| Error::Data)
    }

    /// Returns the curve of a DER key that is not on this one. Chromium reads
    /// such a key in full before it reports the mismatch.
    fn other_curve(self, algorithm: AlgorithmIdentifierRef<'_>) -> Result<Option<ForeignCurve>, Error> {
        if algorithm == self.identifier() { return Ok(None); }
        if algorithm.oid != EC_PUBLIC_KEY_OID { return Err(Error::Data); }
        let other = algorithm.parameters.and_then(|parameters| parameters.decode_as::<ObjectIdentifier>().ok())
            .ok_or(Error::Data)?;
        if other == P224_OID { return Ok(Some(ForeignCurve::P224)); }
        Self::from_oid(other).map(ForeignCurve::Named).map(Some).ok_or(Error::Data)
    }
}

/// A curve that a key being imported may name instead of the requested one.
#[derive(Clone, Copy)]
enum ForeignCurve {
    Named(NamedCurve),
    P224,
}

impl ForeignCurve {
    fn check_public_key(self, point: &[u8]) -> Result<(), Error> {
        match self {
            Self::Named(curve) => curve.canonical_point(point).map(drop),
            Self::P224 => p224_point(point).map(drop),
        }
    }

    fn check_private_key(self, key: &sec1::EcPrivateKey<'_>) -> Result<(), Error> {
        let oid = match self {
            Self::Named(curve) => *curve.oid(),
            Self::P224 => P224_OID,
        };
        check_parameters(key, oid)?;
        match self {
            Self::Named(curve) => private_material(curve, key).map(drop),
            Self::P224 => {
                let scalar = padded_scalar(key.private_key, 28)?;
                let secret = p224::SecretKey::from_slice(&scalar).map_err(|_| Error::Data)?;
                if let Some(public_key) = key.public_key
                    && p224_point(public_key)? != secret.public_key() {
                    return Err(Error::Data);
                }
                Ok(())
            }
        }
    }
}

fn check_parameters(key: &sec1::EcPrivateKey<'_>, oid: ObjectIdentifier) -> Result<(), Error> {
    if key.parameters.is_some_and(|parameters| parameters.named_curve() != Some(oid)) { return Err(Error::Data); }
    Ok(())
}

/// The nonzero scalar of a DER private key, at the curve's coordinate size.
fn padded_scalar(bytes: &[u8], size: usize) -> Result<Zeroizing<Vec<u8>>, Error> {
    let first = bytes.iter().position(|&byte| byte != 0).ok_or(Error::Data)?;
    let scalar = &bytes[first..];
    let mut padded = Zeroizing::new(vec![0; size]);
    padded[size.checked_sub(scalar.len()).ok_or(Error::Data)?..].copy_from_slice(scalar);
    Ok(padded)
}

/// The private key of a DER structure, which must agree with its public key if it has one.
fn private_material(curve: NamedCurve, key: &sec1::EcPrivateKey<'_>) -> Result<PrivateMaterial, Error> {
    let scalar = padded_scalar(key.private_key, curve.coordinate_size())?;
    let material = PrivateMaterial::from_scalar(curve, &scalar).ok_or(Error::Data)?;
    if let Some(public_key) = key.public_key
        && curve.canonical_point(public_key)? != material.point() { return Err(Error::Data); }
    Ok(material)
}

/// Chromium takes compressed and uncompressed points. The `sec1` parsers also
/// take the compact form, which it rejects.
fn check_point_encoding(bytes: &[u8]) -> Result<(), Error> {
    if matches!(bytes.first(), Some(2..=4)) { Ok(()) } else { Err(Error::Data) }
}

fn p224_point(bytes: &[u8]) -> Result<p224::PublicKey, Error> {
    check_point_encoding(bytes)?;
    p224::PublicKey::from_sec1_bytes(bytes).map_err(|_| Error::Data)
}

/// BoringSSL keeps the point form of an imported private key and writes it back to PKCS#8.
#[derive(Clone, Copy)]
enum PointForm {
    Uncompressed,
    Compressed,
}

impl PointForm {
    fn of(point: Option<&[u8]>) -> Self {
        match point.and_then(<[u8]>::first) {
            Some(2 | 3) => Self::Compressed,
            _ => Self::Uncompressed,
        }
    }

    fn encode(self, mut uncompressed: Vec<u8>) -> Vec<u8> {
        if let Self::Compressed = self {
            let size = uncompressed.len() / 2;
            uncompressed[0] = 2 | (uncompressed[2 * size] & 1);
            uncompressed.truncate(1 + size);
        }
        uncompressed
    }
}

/// Algorithms whose keys contain points on a NIST elliptic curve.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EcAlgorithm {
    Ecdsa(NamedCurve),
    Ecdh(NamedCurve),
}

impl EcAlgorithm {
    pub fn curve(self) -> NamedCurve {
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

    /// Reads the public point of a JWK after checking its policy members and curve.
    fn jwk_point(self, input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage],
                 allowed: &[KeyUsage]) -> Result<(Vec<KeyUsage>, Vec<u8>), Error> {
        input.check_policy(Expected { kty: JwkKeyType::Ec, extractable, usages })?;
        match self {
            Self::Ecdsa(NamedCurve::P256) => input.check_algorithm(&["ES256"])?,
            Self::Ecdsa(NamedCurve::P384) => input.check_algorithm(&["ES384"])?,
            Self::Ecdsa(NamedCurve::P521) => input.check_algorithm(&["ES512"])?,
            Self::Ecdh(_) => {}
        }
        let curve = self.curve();
        if input.required_string("crv")? != curve.name() { return Err(Error::JwkIncorrectCurve); }
        let usages = permitted_usages(usages, allowed)?;
        let x = input.octets("x", curve.coordinate_size())?;
        let y = input.octets("y", curve.coordinate_size())?;
        let point = curve.canonical_point(&[&[4], x.as_slice(), y.as_slice()].concat())?;
        Ok((usages, point))
    }
}

fn exported_jwk(point: &[u8], curve: NamedCurve, usages: &[KeyUsage]) -> JsonWebKey {
    let (x, y) = point[1..].split_at(curve.coordinate_size());
    let mut jwk = JsonWebKey::exported(JwkKeyType::Ec, usages);
    jwk.set_string("crv", curve.name());
    jwk.set_bytes("x", x);
    jwk.set_bytes("y", y);
    jwk
}

enum PrivateMaterial {
    P256(SigningKey<P256>),
    P384(SigningKey<P384>),
    P521(p521::SecretKey),
}

impl PrivateMaterial {
    fn point(&self) -> Vec<u8> {
        match self {
            Self::P256(key) => key.private_key.public_key_uncompressed().to_vec(),
            Self::P384(key) => key.private_key.public_key_uncompressed().to_vec(),
            Self::P521(key) => key.public_key().to_encoded_point(false).as_bytes().to_vec(),
        }
    }

    /// `bytes` has the curve's coordinate size; zero and values past the group order are rejected.
    fn from_scalar(curve: NamedCurve, bytes: &[u8]) -> Option<Self> {
        match curve {
            NamedCurve::P256 => agreement256::StaticPrivateKey::from_bytes(bytes).ok()
                .map(|private_key| Self::P256(SigningKey { private_key })),
            NamedCurve::P384 => agreement384::StaticPrivateKey::from_bytes(bytes).ok()
                .map(|private_key| Self::P384(SigningKey { private_key })),
            NamedCurve::P521 => p521::SecretKey::from_slice(bytes).ok().map(Self::P521),
        }
    }

    fn generate(curve: NamedCurve) -> Result<Self, Error> {
        match curve {
            NamedCurve::P256 => SigningKey::generate().map(Self::P256),
            NamedCurve::P384 => SigningKey::generate().map(Self::P384),
            NamedCurve::P521 => Ok(Self::P521(p521::SecretKey::random(&mut GraviolaRng))),
        }.map_err(|_| Error::Operation)
    }

    fn scalar(&self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(match self {
            Self::P256(key) => Zeroizing::new(key.private_key.as_bytes()).to_vec(),
            Self::P384(key) => Zeroizing::new(key.private_key.as_bytes()).to_vec(),
            Self::P521(key) => key.to_bytes().to_vec(),
        })
    }

    fn pkcs8(&self, curve: NamedCurve, form: PointForm) -> Result<Vec<u8>, Error> {
        let mut der = Zeroizing::new([0; 256]);
        match (self, form) {
            (Self::P256(key), PointForm::Uncompressed) => key.to_pkcs8_der(&mut *der).map(<[u8]>::to_vec).map_err(|_| Error::Operation),
            (Self::P384(key), PointForm::Uncompressed) => key.to_pkcs8_der(&mut *der).map(<[u8]>::to_vec).map_err(|_| Error::Operation),
            (Self::P256(_) | Self::P384(_), PointForm::Compressed) | (Self::P521(_), _) => {
                let (scalar, point) = (self.scalar(), form.encode(self.point()));
                let key = sec1::EcPrivateKey { private_key: &scalar, parameters: None, public_key: Some(&point) };
                let encoded = Zeroizing::new(key.to_der().map_err(|_| Error::Operation)?);
                PrivateKeyInfo::new(curve.identifier(), &encoded).to_der().map_err(|_| Error::Operation)
            }
        }
    }
}

/// An ECDSA signing key or an ECDH agreement key.
pub struct EcPrivateKey {
    algorithm: EcAlgorithm,
    material: PrivateMaterial,
    public_form: PointForm,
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
        let public_usages = permitted_usages(&public, algorithm.public_usages())?;
        let private_usages = permitted_usages(&private, algorithm.private_usages())?;
        let material = PrivateMaterial::generate(algorithm.curve())?;
        require_some_usage(&private_usages)?;
        let public_key = EcPublicKey { algorithm, point: material.point(), extractable: Extractability::Extractable, usages: public_usages };
        let private_key = EcPrivateKey { algorithm, material, public_form: PointForm::Uncompressed, extractable, usages: private_usages };
        Ok(Self { private_key, public_key })
    }
}

impl EcPrivateKey {
    pub fn algorithm(&self) -> EcAlgorithm { self.algorithm }
    pub fn usages(&self) -> &[KeyUsage] { &self.usages }
    pub fn extractability(&self) -> Extractability { self.extractable }

    pub fn import_pkcs8(algorithm: EcAlgorithm, der: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = permitted_usages(usages, algorithm.private_usages())?;
        let info = ImportedPrivateKeyInfo::from_der(der)?;
        let curve = algorithm.curve();
        let key = sec1::EcPrivateKey::from_der(info.private_key).map_err(|_| Error::Data)?;
        if let Some(other) = curve.other_curve(info.algorithm)? {
            other.check_private_key(&key)?;
            return Err(Error::EcIncorrectCurve);
        }
        check_parameters(&key, *curve.oid())?;
        let material = private_material(curve, &key)?;
        require_some_usage(&usages)?;
        Ok(Self { algorithm, material, public_form: PointForm::of(key.public_key), extractable, usages })
    }

    pub fn export_pkcs8(&self) -> Result<Vec<u8>, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::NotExtractable); }
        self.material.pkcs8(self.algorithm.curve(), self.public_form)
    }

    pub fn import_jwk(algorithm: EcAlgorithm, input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let (usages, expected) = algorithm.jwk_point(input, extractable, usages, algorithm.private_usages())?;
        let curve = algorithm.curve();
        let scalar = input.octets("d", curve.coordinate_size())?;
        let material = PrivateMaterial::from_scalar(curve, &scalar).ok_or(Error::Operation)?;
        if material.point() != expected { return Err(Error::EcKeyInvalid); }
        require_some_usage(&usages)?;
        Ok(Self { algorithm, material, public_form: PointForm::Uncompressed, extractable, usages })
    }

    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::NotExtractable); }
        let mut jwk = exported_jwk(&self.material.point(), self.algorithm.curve(), &self.usages);
        jwk.set_bytes("d", &self.material.scalar());
        Ok(jwk)
    }

    /// Returns the public half with the requested usages.
    pub fn public_key(&self, usages: &[KeyUsage]) -> Result<EcPublicKey, Error> {
        let usages = permitted_usages(usages, self.algorithm.public_usages())?;
        Ok(EcPublicKey { algorithm: self.algorithm, point: self.material.point(), extractable: Extractability::Extractable, usages })
    }

    /// Signs and returns a fixed-width r || s signature.
    pub fn sign(&self, hash: HashAlgorithm, message: &[u8]) -> Result<Vec<u8>, Error> {
        if !self.usages.contains(&KeyUsage::Sign) { return Err(Error::UsageNotPermitted); }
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
                let sig: p256::ecdsa::Signature = key.sign_prehash(&prehash_field(hash, message, 32)).map_err(|_| Error::Operation)?;
                return Ok(sig.to_bytes().to_vec());
            }
            (PrivateMaterial::P384(key), HashAlgorithm::Sha1) => {
                let scalar = Zeroizing::new(key.private_key.as_bytes());
                let key = p384::ecdsa::SigningKey::from_slice(&*scalar).map_err(|_| Error::Operation)?;
                let sig: p384::ecdsa::Signature = key.sign_prehash(&prehash_field(hash, message, 48)).map_err(|_| Error::Operation)?;
                return Ok(sig.to_bytes().to_vec());
            }
            (PrivateMaterial::P521(key), hash) => {
                let key = p521::ecdsa::SigningKey::from_bytes(&key.to_bytes()).map_err(|_| Error::Operation)?;
                let sig: p521::ecdsa::Signature = key.sign_prehash_with_rng(&mut GraviolaRng, &prehash_field(hash, message, 66))
                    .map_err(|_| Error::Operation)?;
                return Ok(sig.to_bytes().to_vec());
            }
        }.map_err(|_| Error::Operation)?;
        Ok(encoded.to_vec())
    }

    pub fn derive_bits(&self, peer: &EcPublicKey, length_bits: Option<usize>) -> Result<Vec<u8>, Error> {
        if !self.usages.contains(&KeyUsage::DeriveBits) { return Err(Error::UsageNotPermitted); }
        self.agreed_bits(peer, length_bits).map(|mut bits| std::mem::take(&mut *bits))
    }

    pub fn derive_key(&self, peer: &EcPublicKey, algorithm: DerivedKeyAlgorithm, extractable: Extractability,
                      usages: &[KeyUsage]) -> Result<CryptoKey, Error> {
        if !self.usages.contains(&KeyUsage::DeriveKey) { return Err(Error::UsageNotPermitted); }
        subtle_crypto::derived_key(algorithm, extractable, usages, |length| self.agreed_bits(peer, length))
    }

    fn agreed_bits(&self, peer: &EcPublicKey, length_bits: Option<usize>) -> Result<Zeroizing<Vec<u8>>, Error> {
        if !matches!(peer.algorithm, EcAlgorithm::Ecdh(_)) { return Err(Error::EcdhPeerAlgorithm); }
        if self.algorithm.curve() != peer.algorithm.curve() { return Err(Error::EcdhCurveMismatch); }
        let maximum = self.algorithm.curve().coordinate_size() * 8;
        let length = length_bits.unwrap_or(maximum);
        if length == 0 { return Ok(Zeroizing::default()); }
        if length > maximum { return Err(Error::EcdhLengthTooBig { maximum }); }
        let secret = self.agree(peer)?;
        let mut output = Zeroizing::new(secret[..length.div_ceil(8)].to_vec());
        mask_partial_byte(&mut output, length);
        Ok(output)
    }

    fn agree(&self, peer: &EcPublicKey) -> Result<Zeroizing<Vec<u8>>, Error> {
        match &self.material {
            PrivateMaterial::P256(key) => {
                let peer = agreement256::PublicKey::from_x962_uncompressed(&peer.point).map_err(|_| Error::Operation)?;
                key.private_key.diffie_hellman(&peer).map(|secret| Zeroizing::new(secret.0.to_vec())).map_err(|_| Error::Operation)
            }
            PrivateMaterial::P384(key) => {
                let peer = agreement384::PublicKey::from_x962_uncompressed(&peer.point).map_err(|_| Error::Operation)?;
                key.private_key.diffie_hellman(&peer).map(|secret| Zeroizing::new(secret.0.to_vec())).map_err(|_| Error::Operation)
            }
            PrivateMaterial::P521(key) => {
                let peer = p521::PublicKey::from_sec1_bytes(&peer.point).map_err(|_| Error::Operation)?;
                // `p521::ecdh` performs this multiplication but its feature adds the `hkdf` crate.
                let shared = (peer.to_projective() * *key.to_nonzero_scalar()).to_affine().to_encoded_point(false);
                Ok(Zeroizing::new(shared.x().ok_or(Error::Operation)?.to_vec()))
            }
        }
    }
}

impl EcPublicKey {
    pub fn algorithm(&self) -> EcAlgorithm { self.algorithm }
    pub fn usages(&self) -> &[KeyUsage] { &self.usages }
    pub fn extractability(&self) -> Extractability { self.extractable }

    pub fn import_raw(algorithm: EcAlgorithm, bytes: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = permitted_usages(usages, algorithm.public_usages())?;
        let point = algorithm.curve().canonical_point(bytes)?;
        Ok(Self { algorithm, point, extractable, usages })
    }

    pub fn export_raw(&self) -> Result<Vec<u8>, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::NotExtractable); }
        Ok(self.point.clone())
    }

    pub fn import_spki(algorithm: EcAlgorithm, der: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        permitted_usages(usages, algorithm.public_usages())?;
        let key = SubjectPublicKeyInfoRef::from_der(der).map_err(|_| Error::Data)?;
        let point = key.subject_public_key.as_bytes().ok_or(Error::Data)?;
        if let Some(other) = algorithm.curve().other_curve(key.algorithm)? {
            other.check_public_key(point)?;
            return Err(Error::EcIncorrectCurve);
        }
        Self::import_raw(algorithm, point, extractable, usages)
    }

    pub fn export_spki(&self) -> Result<Vec<u8>, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::NotExtractable); }
        let subject_public_key = BitStringRef::from_bytes(&self.point).map_err(|_| Error::Operation)?;
        let key = SubjectPublicKeyInfoRef { algorithm: self.algorithm.curve().identifier(), subject_public_key };
        key.to_der().map_err(|_| Error::Operation)
    }

    pub fn import_jwk(algorithm: EcAlgorithm, input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let (usages, point) = algorithm.jwk_point(input, extractable, usages, algorithm.public_usages())?;
        if input.contains("d") { return Err(Error::Data); }
        Ok(Self { algorithm, point, extractable, usages })
    }

    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::NotExtractable); }
        Ok(exported_jwk(&self.point, self.algorithm.curve(), &self.usages))
    }

    pub fn verify(&self, hash: HashAlgorithm, signature: &[u8], message: &[u8]) -> Result<bool, Error> {
        if !self.usages.contains(&KeyUsage::Verify) { return Err(Error::UsageNotPermitted); }
        let message_parts = &[message];
        match (self.algorithm.curve(), hash) {
            (NamedCurve::P256, HashAlgorithm::Sha1) => {
                let Ok(signature) = p256::ecdsa::Signature::from_slice(signature) else { return Ok(false); };
                let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(&self.point).map_err(|_| Error::Operation)?;
                Ok(key.verify_prehash(&prehash_field(hash, message, 32), &signature).is_ok())
            }
            (NamedCurve::P384, HashAlgorithm::Sha1) => {
                let Ok(signature) = p384::ecdsa::Signature::from_slice(signature) else { return Ok(false); };
                let key = p384::ecdsa::VerifyingKey::from_sec1_bytes(&self.point).map_err(|_| Error::Operation)?;
                Ok(key.verify_prehash(&prehash_field(hash, message, 48), &signature).is_ok())
            }
            (NamedCurve::P521, hash) => {
                let Ok(signature) = p521::ecdsa::Signature::from_slice(signature) else { return Ok(false); };
                let key = p521::ecdsa::VerifyingKey::from_sec1_bytes(&self.point).map_err(|_| Error::Operation)?;
                Ok(key.verify_prehash(&prehash_field(hash, message, 66), &signature).is_ok())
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

/// The message digest, left-padded with zeros to the curve's field size.
fn prehash_field(hash: HashAlgorithm, message: &[u8], size: usize) -> Vec<u8> {
    let digest = crate::digest(hash, message);
    let mut field = vec![0; size];
    field[size - digest.len()..].copy_from_slice(&digest);
    field
}
