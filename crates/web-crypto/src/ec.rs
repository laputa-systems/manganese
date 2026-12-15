use graviola::hashing::{Sha256, Sha384, Sha512};
use graviola::key_agreement::{p256 as agreement256, p384 as agreement384};
use graviola::signing::ecdsa::{P256, P384, SigningKey, VerifyingKey};
use p256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use p256::elliptic_curve::rand_core::{self, CryptoRng, RngCore};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p521::ecdsa::signature::hazmat::RandomizedPrehashSigner;
use pkcs8::der::asn1::{AnyRef, BitStringRef, OctetStringRef, UintRef};
use pkcs8::der::{Decode, Encode, Reader, SliceReader, Tag, TagNumber, Tagged};
use pkcs8::{AlgorithmIdentifierRef, ObjectIdentifier, PrivateKeyInfo, SubjectPublicKeyInfoRef};
use zeroize::Zeroizing;

use crate::jwk::{Expected, JwkKeyType};
use crate::key::{GraviolaRng, permitted_usages, require_some_usage};
use crate::private_key_info::ImportedPrivateKeyInfo;
use crate::{CryptoKey, DerivedKeyAlgorithm, Error, Extractability, HashAlgorithm, JsonWebKey, KeyUsage, mask_partial_byte, subtle_crypto};

/// Chromium parses P-224 keys although no operation accepts that curve.
const P224_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.0.33");
const EC_PUBLIC_KEY_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
const PRIME_FIELD_OID: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.1.1");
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

    /// Returns the curve of a DER SPKI key that is not on this one. Chromium reads
    /// such a key in full before it reports the mismatch.
    fn other_spki_curve(self, algorithm: AlgorithmIdentifierRef<'_>) -> Result<Option<ParsedCurve>, Error> {
        if algorithm == self.identifier() { return Ok(None); }
        if algorithm.oid != EC_PUBLIC_KEY_OID { return Err(Error::Data); }
        let other = algorithm.parameters.and_then(|parameters| parameters.decode_as::<ObjectIdentifier>().ok())
            .and_then(ParsedCurve::from_oid)
            .ok_or(Error::Data)?;
        Ok(Some(other))
    }

    fn pkcs8_curve(self, algorithm: AlgorithmIdentifierRef<'_>) -> Result<ParsedCurve, Error> {
        if algorithm.oid != EC_PUBLIC_KEY_OID { return Err(Error::Data); }
        let parameters = algorithm.parameters.ok_or(Error::Data)?;
        parse_ec_parameters(parameters)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParsedCurve {
    Named(NamedCurve),
    P224,
}

impl ParsedCurve {
    fn from_oid(oid: ObjectIdentifier) -> Option<Self> {
        if oid == P224_OID { return Some(Self::P224); }
        NamedCurve::from_oid(oid).map(Self::Named)
    }

    fn check_public_key(self, point: &[u8]) -> Result<(), Error> {
        match self {
            Self::Named(curve) => curve.canonical_point(point).map(drop),
            Self::P224 => p224_point(point).map(drop),
        }
    }

    fn check_private_key(self, key: &ParsedEcPrivateKey<'_>) -> Result<(), Error> {
        if key.parameters.is_some_and(|parameters| parameters != self) { return Err(Error::Data); }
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

struct ExplicitPrimeCurve {
    curve: ParsedCurve,
    prime: &'static [u8],
    a: &'static [u8],
    b: &'static [u8],
    base_x: &'static [u8],
    base_y: &'static [u8],
    order: &'static [u8],
}

const EXPLICIT_PRIME_CURVES: [ExplicitPrimeCurve; 4] = [
    ExplicitPrimeCurve {
        curve: ParsedCurve::P224,
        prime: &[
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
        ],
        a: &[
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe,
        ],
        b: &[
            0xb4, 0x05, 0x0a, 0x85, 0x0c, 0x04, 0xb3, 0xab, 0xf5, 0x41, 0x32, 0x56, 0x50, 0x44,
            0xb0, 0xb7, 0xd7, 0xbf, 0xd8, 0xba, 0x27, 0x0b, 0x39, 0x43, 0x23, 0x55, 0xff, 0xb4,
        ],
        base_x: &[
            0xb7, 0x0e, 0x0c, 0xbd, 0x6b, 0xb4, 0xbf, 0x7f, 0x32, 0x13, 0x90, 0xb9, 0x4a, 0x03,
            0xc1, 0xd3, 0x56, 0xc2, 0x11, 0x22, 0x34, 0x32, 0x80, 0xd6, 0x11, 0x5c, 0x1d, 0x21,
        ],
        base_y: &[
            0xbd, 0x37, 0x63, 0x88, 0xb5, 0xf7, 0x23, 0xfb, 0x4c, 0x22, 0xdf, 0xe6, 0xcd, 0x43,
            0x75, 0xa0, 0x5a, 0x07, 0x47, 0x64, 0x44, 0xd5, 0x81, 0x99, 0x85, 0x00, 0x7e, 0x34,
        ],
        order: &[
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0x16, 0xa2, 0xe0, 0xb8, 0xf0, 0x3e, 0x13, 0xdd, 0x29, 0x45, 0x5c, 0x5c, 0x2a, 0x3d,
        ],
    },
    ExplicitPrimeCurve {
        curve: ParsedCurve::Named(NamedCurve::P256),
        prime: &[
            0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        ],
        a: &[
            0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfc,
        ],
        b: &[
            0x5a, 0xc6, 0x35, 0xd8, 0xaa, 0x3a, 0x93, 0xe7, 0xb3, 0xeb, 0xbd, 0x55, 0x76, 0x98, 0x86, 0xbc,
            0x65, 0x1d, 0x06, 0xb0, 0xcc, 0x53, 0xb0, 0xf6, 0x3b, 0xce, 0x3c, 0x3e, 0x27, 0xd2, 0x60, 0x4b,
        ],
        base_x: &[
            0x6b, 0x17, 0xd1, 0xf2, 0xe1, 0x2c, 0x42, 0x47, 0xf8, 0xbc, 0xe6, 0xe5, 0x63, 0xa4, 0x40, 0xf2,
            0x77, 0x03, 0x7d, 0x81, 0x2d, 0xeb, 0x33, 0xa0, 0xf4, 0xa1, 0x39, 0x45, 0xd8, 0x98, 0xc2, 0x96,
        ],
        base_y: &[
            0x4f, 0xe3, 0x42, 0xe2, 0xfe, 0x1a, 0x7f, 0x9b, 0x8e, 0xe7, 0xeb, 0x4a, 0x7c, 0x0f, 0x9e, 0x16,
            0x2b, 0xce, 0x33, 0x57, 0x6b, 0x31, 0x5e, 0xce, 0xcb, 0xb6, 0x40, 0x68, 0x37, 0xbf, 0x51, 0xf5,
        ],
        order: &[
            0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63, 0x25, 0x51,
        ],
    },
    ExplicitPrimeCurve {
        curve: ParsedCurve::Named(NamedCurve::P384),
        prime: &[
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe,
            0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff,
        ],
        a: &[
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe,
            0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xfc,
        ],
        b: &[
            0xb3, 0x31, 0x2f, 0xa7, 0xe2, 0x3e, 0xe7, 0xe4, 0x98, 0x8e, 0x05, 0x6b, 0xe3, 0xf8, 0x2d, 0x19,
            0x18, 0x1d, 0x9c, 0x6e, 0xfe, 0x81, 0x41, 0x12, 0x03, 0x14, 0x08, 0x8f, 0x50, 0x13, 0x87, 0x5a,
            0xc6, 0x56, 0x39, 0x8d, 0x8a, 0x2e, 0xd1, 0x9d, 0x2a, 0x85, 0xc8, 0xed, 0xd3, 0xec, 0x2a, 0xef,
        ],
        base_x: &[
            0xaa, 0x87, 0xca, 0x22, 0xbe, 0x8b, 0x05, 0x37, 0x8e, 0xb1, 0xc7, 0x1e, 0xf3, 0x20, 0xad, 0x74,
            0x6e, 0x1d, 0x3b, 0x62, 0x8b, 0xa7, 0x9b, 0x98, 0x59, 0xf7, 0x41, 0xe0, 0x82, 0x54, 0x2a, 0x38,
            0x55, 0x02, 0xf2, 0x5d, 0xbf, 0x55, 0x29, 0x6c, 0x3a, 0x54, 0x5e, 0x38, 0x72, 0x76, 0x0a, 0xb7,
        ],
        base_y: &[
            0x36, 0x17, 0xde, 0x4a, 0x96, 0x26, 0x2c, 0x6f, 0x5d, 0x9e, 0x98, 0xbf, 0x92, 0x92, 0xdc, 0x29,
            0xf8, 0xf4, 0x1d, 0xbd, 0x28, 0x9a, 0x14, 0x7c, 0xe9, 0xda, 0x31, 0x13, 0xb5, 0xf0, 0xb8, 0xc0,
            0x0a, 0x60, 0xb1, 0xce, 0x1d, 0x7e, 0x81, 0x9d, 0x7a, 0x43, 0x1d, 0x7c, 0x90, 0xea, 0x0e, 0x5f,
        ],
        order: &[
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xc7, 0x63, 0x4d, 0x81, 0xf4, 0x37, 0x2d, 0xdf,
            0x58, 0x1a, 0x0d, 0xb2, 0x48, 0xb0, 0xa7, 0x7a, 0xec, 0xec, 0x19, 0x6a, 0xcc, 0xc5, 0x29, 0x73,
        ],
    },
    ExplicitPrimeCurve {
        curve: ParsedCurve::Named(NamedCurve::P521),
        prime: &[
            0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff,
        ],
        a: &[
            0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xfc,
        ],
        b: &[
            0x51, 0x95, 0x3e, 0xb9, 0x61, 0x8e, 0x1c, 0x9a, 0x1f, 0x92, 0x9a, 0x21, 0xa0, 0xb6, 0x85, 0x40,
            0xee, 0xa2, 0xda, 0x72, 0x5b, 0x99, 0xb3, 0x15, 0xf3, 0xb8, 0xb4, 0x89, 0x91, 0x8e, 0xf1, 0x09,
            0xe1, 0x56, 0x19, 0x39, 0x51, 0xec, 0x7e, 0x93, 0x7b, 0x16, 0x52, 0xc0, 0xbd, 0x3b, 0xb1, 0xbf,
            0x07, 0x35, 0x73, 0xdf, 0x88, 0x3d, 0x2c, 0x34, 0xf1, 0xef, 0x45, 0x1f, 0xd4, 0x6b, 0x50, 0x3f,
            0x00,
        ],
        base_x: &[
            0xc6, 0x85, 0x8e, 0x06, 0xb7, 0x04, 0x04, 0xe9, 0xcd, 0x9e, 0x3e, 0xcb, 0x66, 0x23, 0x95,
            0xb4, 0x42, 0x9c, 0x64, 0x81, 0x39, 0x05, 0x3f, 0xb5, 0x21, 0xf8, 0x28, 0xaf, 0x60, 0x6b, 0x4d,
            0x3d, 0xba, 0xa1, 0x4b, 0x5e, 0x77, 0xef, 0xe7, 0x59, 0x28, 0xfe, 0x1d, 0xc1, 0x27, 0xa2, 0xff,
            0xa8, 0xde, 0x33, 0x48, 0xb3, 0xc1, 0x85, 0x6a, 0x42, 0x9b, 0xf9, 0x7e, 0x7e, 0x31, 0xc2, 0xe5,
            0xbd, 0x66,
        ],
        base_y: &[
            0x01, 0x18, 0x39, 0x29, 0x6a, 0x78, 0x9a, 0x3b, 0xc0, 0x04, 0x5c, 0x8a, 0x5f, 0xb4, 0x2c, 0x7d,
            0x1b, 0xd9, 0x98, 0xf5, 0x44, 0x49, 0x57, 0x9b, 0x44, 0x68, 0x17, 0xaf, 0xbd, 0x17, 0x27, 0x3e,
            0x66, 0x2c, 0x97, 0xee, 0x72, 0x99, 0x5e, 0xf4, 0x26, 0x40, 0xc5, 0x50, 0xb9, 0x01, 0x3f, 0xad,
            0x07, 0x61, 0x35, 0x3c, 0x70, 0x86, 0xa2, 0x72, 0xc2, 0x40, 0x88, 0xbe, 0x94, 0x76, 0x9f, 0xd1,
            0x66, 0x50,
        ],
        order: &[
            0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xfa, 0x51, 0x86, 0x87, 0x83, 0xbf, 0x2f, 0x96, 0x6b, 0x7f, 0xcc, 0x01, 0x48, 0xf7, 0x09,
            0xa5, 0xd0, 0x3b, 0xb5, 0xc9, 0xb8, 0x89, 0x9c, 0x47, 0xae, 0xbb, 0x6f, 0xb7, 0x1e, 0x91, 0x38,
            0x64, 0x09,
        ],
    },
];

fn strip_leading_zeros(bytes: &[u8]) -> &[u8] {
    let first = bytes.iter().position(|&byte| byte != 0).unwrap_or(bytes.len());
    &bytes[first..]
}

/// BoringSSL's `EC_KEY_parse_parameters`: accepts named curve OIDs and
/// explicit `SpecifiedECDomain` parameters matching a built-in NIST prime curve.
fn parse_ec_parameters(parameters: AnyRef<'_>) -> Result<ParsedCurve, Error> {
    match parameters.tag() {
        Tag::ObjectIdentifier => parameters.decode_as::<ObjectIdentifier>()
            .ok()
            .and_then(ParsedCurve::from_oid)
            .ok_or(Error::Data),
        Tag::Sequence => parse_explicit_prime_curve(parameters.value()),
        _ => Err(Error::Data),
    }
}

fn parse_explicit_prime_curve(bytes: &[u8]) -> Result<ParsedCurve, Error> {
    let mut reader = SliceReader::new(bytes).map_err(|_| Error::Data)?;
    let version: UintRef<'_> = reader.decode().map_err(|_| Error::Data)?;
    if version.as_bytes() != [1] { return Err(Error::Data); }

    let (field_type, prime): (ObjectIdentifier, UintRef<'_>) = reader.sequence(|field| {
        let oid = field.decode()?;
        let prime = field.decode()?;
        Ok((oid, prime))
    }).map_err(|_| Error::Data)?;
    if field_type != PRIME_FIELD_OID { return Err(Error::Data); }

    let (a, b): (OctetStringRef<'_>, OctetStringRef<'_>) = reader.sequence(|curve| {
        let a = curve.decode()?;
        let b = curve.decode()?;
        if !curve.is_finished() {
            // BoringSSL skips an optional seed BIT STRING without checking its padding bits.
            let seed: AnyRef<'_> = curve.decode()?;
            if seed.tag() != Tag::BitString {
                return Err(pkcs8::der::Error::new(pkcs8::der::ErrorKind::TagUnexpected {
                    expected: Some(Tag::BitString),
                    actual: seed.tag(),
                }, curve.position()));
            }
        }
        Ok((a, b))
    }).map_err(|_| Error::Data)?;

    let base: OctetStringRef<'_> = reader.decode().map_err(|_| Error::Data)?;
    let order: UintRef<'_> = reader.decode().map_err(|_| Error::Data)?;
    if !reader.is_finished() {
        let cofactor: UintRef<'_> = reader.decode().map_err(|_| Error::Data)?;
        if cofactor.as_bytes() != [1] { return Err(Error::Data); }
    }
    if !reader.is_finished() { return Err(Error::Data); }

    let (&form, coords) = base.as_bytes().split_first().ok_or(Error::Data)?;
    if form != 4 || !coords.len().is_multiple_of(2) { return Err(Error::Data); }
    let (base_x, base_y) = coords.split_at(coords.len() / 2);
    let base_x = strip_leading_zeros(base_x);
    let base_y = strip_leading_zeros(base_y);

    let a_trimmed = strip_leading_zeros(a.as_bytes());
    let b_trimmed = strip_leading_zeros(b.as_bytes());
    EXPLICIT_PRIME_CURVES.iter()
        .find(|candidate| {
            prime.as_bytes() == candidate.prime
                && a_trimmed == candidate.a
                && b_trimmed == candidate.b
                && base_x == candidate.base_x
                && base_y == candidate.base_y
                && order.as_bytes() == candidate.order
        })
        .map(|candidate| candidate.curve)
        .ok_or(Error::Data)
}

struct ParsedEcPrivateKey<'a> {
    private_key: &'a [u8],
    parameters: Option<ParsedCurve>,
    public_key: Option<&'a [u8]>,
}

impl<'a> ParsedEcPrivateKey<'a> {
    fn from_der(der: &'a [u8]) -> Result<Self, Error> {
        let mut outer = SliceReader::new(der).map_err(|_| Error::Data)?;
        let parsed = outer.sequence(|seq| {
            let version: UintRef<'_> = seq.decode()?;
            if version.as_bytes() != [1] {
                return Err(pkcs8::der::Error::new(pkcs8::der::ErrorKind::Value { tag: Tag::Integer }, seq.position()));
            }
            let private_key: OctetStringRef<'a> = seq.decode()?;
            let parameters = if seq.peek_tag().ok() == Some(Tag::ContextSpecific { number: TagNumber::N0, constructed: true }) {
                let wrapped: AnyRef<'a> = seq.decode()?;
                Some(AnyRef::from_der(wrapped.value())?)
            } else {
                None
            };
            let public_key = if seq.peek_tag().ok() == Some(Tag::ContextSpecific { number: TagNumber::N1, constructed: true }) {
                let wrapped: AnyRef<'a> = seq.decode()?;
                Some(BitStringRef::from_der(wrapped.value())?)
            } else {
                None
            };
            Ok((private_key.as_bytes(), parameters, public_key))
        }).map_err(|_| Error::Data)?;
        if !outer.is_finished() { return Err(Error::Data); }
        let parameters = parsed.1.map(parse_ec_parameters).transpose()?;
        let public_key = match parsed.2 {
            Some(bits) => Some(bits.as_bytes().ok_or(Error::Data)?),
            None => None,
        };
        Ok(Self { private_key: parsed.0, parameters, public_key })
    }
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
fn private_material(curve: NamedCurve, key: &ParsedEcPrivateKey<'_>) -> Result<PrivateMaterial, Error> {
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
        let key = ParsedEcPrivateKey::from_der(info.private_key)?;
        let parsed_curve = curve.pkcs8_curve(info.algorithm)?;
        if parsed_curve != ParsedCurve::Named(curve) {
            parsed_curve.check_private_key(&key)?;
            return Err(Error::EcIncorrectCurve);
        }
        if key.parameters.is_some_and(|parameters| parameters != parsed_curve) { return Err(Error::Data); }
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
        if let Some(other) = algorithm.curve().other_spki_curve(key.algorithm)? {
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
