use rsa::pkcs1::{self, EncodeRsaPrivateKey};
use rsa::pkcs8::der::{Decode, asn1::Null};
use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, PrivateKeyInfoRef, SubjectPublicKeyInfoRef, Version};
use rsa::sha2::{Sha256, Sha384, Sha512};
use rsa::traits::PublicKeyParts;
use rsa::{BoxedUint, Oaep, Pkcs1v15Sign, PrivateKey, Pss, PublicKey};
use sha1::Sha1;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::{Error, Extractability, HashAlgorithm, KeyUsage, digest, jwk, ordered_usages};

const MIN_MODULUS_BITS: usize = 512;
const MAX_GENERATED_MODULUS_BITS: usize = 8192;
const MAX_IMPORTED_MODULUS_BITS: usize = 16_384;

struct GraviolaRng;

impl rsa::rand_core::TryRng for GraviolaRng {
    type Error = graviola::Error;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        let mut bytes = [0; 4];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u32::from_ne_bytes(bytes))
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        let mut bytes = [0; 8];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u64::from_ne_bytes(bytes))
    }

    fn try_fill_bytes(&mut self, bytes: &mut [u8]) -> Result<(), Self::Error> { graviola::random::fill(bytes) }
}

impl rsa::rand_core::TryCryptoRng for GraviolaRng {}

/// The RSA operation family and hash bound to a Web Crypto key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RsaAlgorithm {
    Pss(HashAlgorithm),
    Pkcs1v15(HashAlgorithm),
    Oaep(HashAlgorithm),
}

/// Parameters for an RSA signature operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RsaSignatureParameters {
    Pss { salt_length: u32 },
    Pkcs1v15,
}

impl RsaAlgorithm {
    fn hash(self) -> HashAlgorithm {
        match self { Self::Pss(hash) | Self::Pkcs1v15(hash) | Self::Oaep(hash) => hash }
    }

    fn public_usages(self) -> &'static [KeyUsage] {
        match self {
            Self::Pss(_) | Self::Pkcs1v15(_) => &[KeyUsage::Verify],
            Self::Oaep(_) => &[KeyUsage::Encrypt, KeyUsage::WrapKey],
        }
    }

    fn private_usages(self) -> &'static [KeyUsage] {
        match self {
            Self::Pss(_) | Self::Pkcs1v15(_) => &[KeyUsage::Sign],
            Self::Oaep(_) => &[KeyUsage::Decrypt, KeyUsage::UnwrapKey],
        }
    }

    fn jwk_name(self) -> &'static str {
        use HashAlgorithm::*;
        match self {
            Self::Pss(Sha1) => "PS1", Self::Pss(Sha256) => "PS256",
            Self::Pss(Sha384) => "PS384", Self::Pss(Sha512) => "PS512",
            Self::Pkcs1v15(Sha1) => "RS1", Self::Pkcs1v15(Sha256) => "RS256",
            Self::Pkcs1v15(Sha384) => "RS384", Self::Pkcs1v15(Sha512) => "RS512",
            Self::Oaep(Sha1) => "RSA-OAEP", Self::Oaep(Sha256) => "RSA-OAEP-256",
            Self::Oaep(Sha384) => "RSA-OAEP-384", Self::Oaep(Sha512) => "RSA-OAEP-512",
        }
    }
}

/// Two-prime RSA JSON Web Key fields after Web IDL conversion.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct RsaJsonWebKey {
    pub kty: Option<String>,
    pub n: Option<String>,
    pub e: Option<String>,
    pub d: Option<String>,
    pub p: Option<String>,
    pub q: Option<String>,
    pub dp: Option<String>,
    pub dq: Option<String>,
    pub qi: Option<String>,
    pub alg: Option<String>,
    pub key_use: Option<String>,
    pub key_ops: Option<Vec<String>>,
    pub ext: Option<bool>,
}

impl std::fmt::Debug for RsaJsonWebKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RsaJsonWebKey").field("alg", &self.alg).finish_non_exhaustive()
    }
}

impl RsaJsonWebKey {
    fn validate(&self, algorithm: RsaAlgorithm, extractable: Extractability, usages: &[KeyUsage]) -> Result<(), Error> {
        if self.kty.as_deref() != Some("RSA") || self.alg.as_deref().is_some_and(|alg| alg != algorithm.jwk_name()) {
            return Err(Error::Data);
        }
        let key_use = if matches!(algorithm, RsaAlgorithm::Oaep(_)) { "enc" } else { "sig" };
        jwk::validate_policy(self.key_use.as_deref(), self.key_ops.as_deref(), self.ext, extractable, usages, key_use)
    }

    fn public_fields(algorithm: RsaAlgorithm, key: &impl PublicKeyParts, usages: &[KeyUsage]) -> Self {
        Self {
            kty: Some("RSA".into()),
            n: Some(jwk::encode(&key.n().to_be_bytes_trimmed_vartime())),
            e: Some(jwk::encode(&key.e().to_be_bytes_trimmed_vartime())),
            alg: Some(algorithm.jwk_name().into()),
            key_ops: Some(usages.iter().map(|usage| usage.name().into()).collect()),
            ext: Some(true),
            ..Self::default()
        }
    }
}

/// An RSA signing or OAEP decryption key.
pub struct RsaPrivateKey {
    algorithm: RsaAlgorithm,
    key: PrivateKey,
    extractable: Extractability,
    usages: Vec<KeyUsage>,
}

impl std::fmt::Debug for RsaPrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RsaPrivateKey").field("algorithm", &self.algorithm).finish_non_exhaustive()
    }
}

/// An RSA verification or OAEP encryption key.
#[derive(Debug)]
pub struct RsaPublicKey {
    algorithm: RsaAlgorithm,
    key: PublicKey,
    extractable: Extractability,
    usages: Vec<KeyUsage>,
}

/// An RSA key pair generated from system entropy.
#[derive(Debug)]
pub struct RsaKeyPair {
    pub private_key: RsaPrivateKey,
    pub public_key: RsaPublicKey,
}

impl RsaKeyPair {
    pub fn generate(algorithm: RsaAlgorithm, modulus_bits: usize, exponent: &[u8],
                    extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let (public, private): (Vec<_>, Vec<_>) = usages.iter().copied().partition(|usage| algorithm.public_usages().contains(usage));
        let public_usages = ordered_usages(&public, algorithm.public_usages())?;
        let private_usages = ordered_usages(&private, algorithm.private_usages())?;
        if private_usages.is_empty() { return Err(Error::Syntax); }
        let first = exponent.iter().position(|&byte| byte != 0).unwrap_or(exponent.len());
        let exponent = match &exponent[first..] {
            [3] => 3u64,
            [1, 0, 1] => 65537,
            _ => return Err(Error::Operation),
        };
        if !(MIN_MODULUS_BITS..=MAX_GENERATED_MODULUS_BITS).contains(&modulus_bits) || !modulus_bits.is_multiple_of(8) {
            return Err(Error::Operation);
        }
        let key = if modulus_bits < PublicKey::MIN_SIZE {
            PrivateKey::new_with_exp_unchecked(&mut GraviolaRng, modulus_bits, exponent.into())
        } else {
            PrivateKey::new_with_exp(&mut GraviolaRng, modulus_bits, exponent.into())
        }.map_err(|_| Error::Operation)?;
        let public_key = RsaPublicKey { key: key.to_public_key(), algorithm, extractable: Extractability::Extractable, usages: public_usages };
        let private_key = RsaPrivateKey { key, algorithm, extractable, usages: private_usages };
        Ok(Self { private_key, public_key })
    }
}

impl RsaPrivateKey {
    pub fn algorithm(&self) -> RsaAlgorithm { self.algorithm }
    pub fn usages(&self) -> &[KeyUsage] { &self.usages }

    pub fn import_pkcs8(algorithm: RsaAlgorithm, der: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, algorithm.private_usages())?;
        let info = PrivateKeyInfoRef::from_der(der).map_err(|_| Error::Data)?;
        if info.version() != Version::V1 || info.algorithm.oid != pkcs1::ALGORITHM_OID
            || info.algorithm.parameters.is_some_and(|value| value != Null.into()) { return Err(Error::Data); }
        let components = pkcs1::RsaPrivateKeyRef::from_der(info.private_key.as_bytes()).map_err(|_| Error::Data)?;
        let key = checked_private_components(components)?;
        if usages.is_empty() { return Err(Error::Syntax); }
        Ok(Self { key, algorithm, extractable, usages })
    }

    pub fn export_pkcs8(&self) -> Result<Vec<u8>, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::InvalidAccess); }
        self.key.to_pkcs8_der().map(|document| document.as_bytes().to_vec()).map_err(|_| Error::Operation)
    }

    pub fn import_jwk(algorithm: RsaAlgorithm, input: &RsaJsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, algorithm.private_usages())?;
        input.validate(algorithm, extractable, &usages)?;
        let n = jwk_integer(input.n.as_deref(), Error::Data)?;
        let e = jwk_integer(input.e.as_deref(), Error::Data)?;
        let d = jwk_integer(input.d.as_deref(), Error::Data)?;
        let p = jwk_integer(input.p.as_deref(), Error::Data)?;
        let q = jwk_integer(input.q.as_deref(), Error::Data)?;
        let dp = jwk_integer(input.dp.as_deref(), Error::Data)?;
        let dq = jwk_integer(input.dq.as_deref(), Error::Data)?;
        let qi = jwk_integer(input.qi.as_deref(), Error::Data)?;
        let as_uint = |value| pkcs1::UintRef::new(value).map_err(|_| Error::Data);
        let components = pkcs1::RsaPrivateKeyRef {
            modulus: as_uint(&n)?, public_exponent: as_uint(&e)?, private_exponent: as_uint(&d)?,
            prime1: as_uint(&p)?, prime2: as_uint(&q)?, exponent1: as_uint(&dp)?, exponent2: as_uint(&dq)?,
            coefficient: as_uint(&qi)?, other_prime_infos: None,
        };
        let key = checked_private_components(components)?;
        if usages.is_empty() { return Err(Error::Syntax); }
        Ok(Self { key, algorithm, extractable, usages })
    }

    pub fn export_jwk(&self) -> Result<RsaJsonWebKey, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::InvalidAccess); }
        let mut output = RsaJsonWebKey::public_fields(self.algorithm, &self.key, &self.usages);
        let der = self.key.to_pkcs1_der().map_err(|_| Error::Operation)?;
        let parts = pkcs1::RsaPrivateKeyRef::from_der(der.as_bytes()).map_err(|_| Error::Operation)?;
        let encode = |value: pkcs1::UintRef<'_>| Some(jwk::encode(value.as_bytes()));
        output.d = encode(parts.private_exponent);
        output.p = encode(parts.prime1);
        output.q = encode(parts.prime2);
        output.dp = encode(parts.exponent1);
        output.dq = encode(parts.exponent2);
        output.qi = encode(parts.coefficient);
        Ok(output)
    }

    pub fn sign(&self, parameters: RsaSignatureParameters, message: &[u8]) -> Result<Vec<u8>, Error> {
        if !self.usages.contains(&KeyUsage::Sign) { return Err(Error::InvalidAccess); }
        let hash = self.algorithm.hash();
        let digest = digest(hash, message);
        let mut rng = GraviolaRng;
        match (self.algorithm, parameters) {
            (RsaAlgorithm::Pkcs1v15(_), RsaSignatureParameters::Pkcs1v15) => self.key.sign_with_rng(&mut rng, v15(hash), &digest),
            (RsaAlgorithm::Pss(_), RsaSignatureParameters::Pss { salt_length }) => {
                let salt = checked_salt(self.key.n().bit_width_vartime() as usize, digest.len(), salt_length).ok_or(Error::Operation)?;
                match hash {
                    HashAlgorithm::Sha1 => self.key.sign_with_rng(&mut rng, Pss::<Sha1>::new_with_salt(salt), &digest),
                    HashAlgorithm::Sha256 => self.key.sign_with_rng(&mut rng, Pss::<Sha256>::new_with_salt(salt), &digest),
                    HashAlgorithm::Sha384 => self.key.sign_with_rng(&mut rng, Pss::<Sha384>::new_with_salt(salt), &digest),
                    HashAlgorithm::Sha512 => self.key.sign_with_rng(&mut rng, Pss::<Sha512>::new_with_salt(salt), &digest),
                }
            }
            _ => return Err(Error::InvalidAccess),
        }.map_err(|_| Error::Operation)
    }

    pub fn decrypt(&self, label: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, Error> {
        self.decrypt_oaep(KeyUsage::Decrypt, label, ciphertext)
    }

    pub fn unwrap_key(&self, label: &[u8], ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.decrypt_oaep(KeyUsage::UnwrapKey, label, ciphertext).map(Zeroizing::new)
    }

    fn decrypt_oaep(&self, usage: KeyUsage, label: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, Error> {
        if !self.usages.contains(&usage) { return Err(Error::InvalidAccess); }
        let RsaAlgorithm::Oaep(hash) = self.algorithm else { return Err(Error::InvalidAccess); };
        if ciphertext.len() != self.key.size() { return Err(Error::Operation); }
        let mut rng = GraviolaRng;
        match hash {
            HashAlgorithm::Sha1 => self.key.decrypt_blinded(&mut rng, Oaep::<Sha1>::new_with_label(label), ciphertext),
            HashAlgorithm::Sha256 => self.key.decrypt_blinded(&mut rng, Oaep::<Sha256>::new_with_label(label), ciphertext),
            HashAlgorithm::Sha384 => self.key.decrypt_blinded(&mut rng, Oaep::<Sha384>::new_with_label(label), ciphertext),
            HashAlgorithm::Sha512 => self.key.decrypt_blinded(&mut rng, Oaep::<Sha512>::new_with_label(label), ciphertext),
        }.map_err(|_| Error::Operation)
    }
}

impl RsaPublicKey {
    pub fn algorithm(&self) -> RsaAlgorithm { self.algorithm }
    pub fn usages(&self) -> &[KeyUsage] { &self.usages }
    pub fn modulus_bits(&self) -> usize { self.key.n().bit_width_vartime() as usize }
    pub fn public_exponent(&self) -> Vec<u8> { self.key.e().to_be_bytes_trimmed_vartime().into_vec() }

    pub fn import_spki(algorithm: RsaAlgorithm, der: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, algorithm.public_usages())?;
        let info = SubjectPublicKeyInfoRef::from_der(der).map_err(|_| Error::Data)?;
        if info.algorithm.oid != pkcs1::ALGORITHM_OID
            || info.algorithm.parameters.is_some_and(|value| value != Null.into()) { return Err(Error::Data); }
        let encoded = info.subject_public_key.as_bytes().ok_or(Error::Data)?;
        let components = pkcs1::RsaPublicKeyRef::from_der(encoded).map_err(|_| Error::Data)?;
        let key = public_components(components.modulus.as_bytes(), components.public_exponent.as_bytes())?;
        Ok(Self { key, algorithm, extractable, usages })
    }

    pub fn export_spki(&self) -> Result<Vec<u8>, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::InvalidAccess); }
        self.key.to_public_key_der().map(|document| document.as_bytes().to_vec()).map_err(|_| Error::Operation)
    }

    pub fn import_jwk(algorithm: RsaAlgorithm, input: &RsaJsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = ordered_usages(usages, algorithm.public_usages())?;
        input.validate(algorithm, extractable, &usages)?;
        if input.d.is_some() { return Err(Error::Data); }
        let n = jwk_integer(input.n.as_deref(), Error::Operation)?;
        let e = jwk_integer(input.e.as_deref(), Error::Operation)?;
        let key = public_components(&n, &e).map_err(|_| Error::Operation)?;
        Ok(Self { key, algorithm, extractable, usages })
    }

    pub fn export_jwk(&self) -> Result<RsaJsonWebKey, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::InvalidAccess); }
        Ok(RsaJsonWebKey::public_fields(self.algorithm, &self.key, &self.usages))
    }

    pub fn verify(&self, parameters: RsaSignatureParameters, signature: &[u8], message: &[u8]) -> Result<bool, Error> {
        if !self.usages.contains(&KeyUsage::Verify) { return Err(Error::InvalidAccess); }
        let hash = self.algorithm.hash();
        let digest = digest(hash, message);
        let result = match (self.algorithm, parameters) {
            (RsaAlgorithm::Pkcs1v15(_), RsaSignatureParameters::Pkcs1v15) => self.key.verify(v15(hash), &digest, signature),
            (RsaAlgorithm::Pss(_), RsaSignatureParameters::Pss { salt_length }) => {
                i32::try_from(salt_length).map_err(|_| Error::Operation)?;
                let Some(salt) = checked_salt(self.modulus_bits(), digest.len(), salt_length) else { return Ok(false); };
                match hash {
                    HashAlgorithm::Sha1 => self.key.verify(Pss::<Sha1>::new_with_salt(salt), &digest, signature),
                    HashAlgorithm::Sha256 => self.key.verify(Pss::<Sha256>::new_with_salt(salt), &digest, signature),
                    HashAlgorithm::Sha384 => self.key.verify(Pss::<Sha384>::new_with_salt(salt), &digest, signature),
                    HashAlgorithm::Sha512 => self.key.verify(Pss::<Sha512>::new_with_salt(salt), &digest, signature),
                }
            }
            _ => return Err(Error::InvalidAccess),
        };
        Ok(result.is_ok())
    }

    pub fn encrypt(&self, label: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        self.encrypt_oaep(KeyUsage::Encrypt, label, plaintext)
    }

    /// Wraps key bytes already exported under their extractability policy.
    pub fn wrap_key(&self, label: &[u8], exported_key: &[u8]) -> Result<Vec<u8>, Error> {
        self.encrypt_oaep(KeyUsage::WrapKey, label, exported_key)
    }

    fn encrypt_oaep(&self, usage: KeyUsage, label: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        if !self.usages.contains(&usage) { return Err(Error::InvalidAccess); }
        let RsaAlgorithm::Oaep(hash) = self.algorithm else { return Err(Error::InvalidAccess); };
        let mut rng = GraviolaRng;
        match hash {
            HashAlgorithm::Sha1 => self.key.encrypt(&mut rng, Oaep::<Sha1>::new_with_label(label), plaintext),
            HashAlgorithm::Sha256 => self.key.encrypt(&mut rng, Oaep::<Sha256>::new_with_label(label), plaintext),
            HashAlgorithm::Sha384 => self.key.encrypt(&mut rng, Oaep::<Sha384>::new_with_label(label), plaintext),
            HashAlgorithm::Sha512 => self.key.encrypt(&mut rng, Oaep::<Sha512>::new_with_label(label), plaintext),
        }.map_err(|_| Error::Operation)
    }
}

fn checked_salt(modulus_bits: usize, digest_bytes: usize, salt_length: u32) -> Option<usize> {
    let encoded_bytes = modulus_bits.checked_sub(1)?.div_ceil(8);
    let maximum = encoded_bytes.checked_sub(digest_bytes + 2)?;
    let salt = usize::try_from(salt_length).ok()?;
    (salt <= maximum).then_some(salt)
}

fn v15(hash: HashAlgorithm) -> Pkcs1v15Sign {
    match hash {
        HashAlgorithm::Sha1 => Pkcs1v15Sign::new::<Sha1>(),
        HashAlgorithm::Sha256 => Pkcs1v15Sign::new::<Sha256>(),
        HashAlgorithm::Sha384 => Pkcs1v15Sign::new::<Sha384>(),
        HashAlgorithm::Sha512 => Pkcs1v15Sign::new::<Sha512>(),
    }
}

fn jwk_integer(input: Option<&str>, oversized: Error) -> Result<Zeroizing<Vec<u8>>, Error> {
    let input = input.ok_or(Error::Data)?;
    if input.len() > (MAX_IMPORTED_MODULUS_BITS / 8).div_ceil(3) * 4 { return Err(oversized); }
    let bytes = jwk::decode(input)?;
    if bytes.is_empty() || (bytes.len() > 1 && bytes[0] == 0) { return Err(Error::Data); }
    Ok(bytes)
}

fn uint(bytes: &[u8]) -> Result<BoxedUint, Error> {
    if bytes.is_empty() || bytes.len() > MAX_IMPORTED_MODULUS_BITS / 8 { return Err(Error::Data); }
    let bits = u32::try_from(bytes.len() * 8).map_err(|_| Error::Data)?;
    BoxedUint::from_be_slice(bytes, bits).map_err(|_| Error::Data)
}

fn public_components(n: &[u8], e: &[u8]) -> Result<PublicKey, Error> {
    PublicKey::new_with_size_limits(uint(n)?, uint(e)?, MIN_MODULUS_BITS..=MAX_IMPORTED_MODULUS_BITS).map_err(|_| Error::Data)
}

fn checked_private_components(parts: pkcs1::RsaPrivateKeyRef<'_>) -> Result<PrivateKey, Error> {
    if parts.other_prime_infos.is_some() { return Err(Error::Data); }
    let n = parts.modulus.as_bytes();
    let e = parts.public_exponent.as_bytes();
    public_components(n, e)?;
    let key = PrivateKey::from_components(uint(n)?, uint(e)?, uint(parts.private_exponent.as_bytes())?,
        vec![uint(parts.prime1.as_bytes())?, uint(parts.prime2.as_bytes())?]).map_err(|_| Error::Data)?;
    let der = key.to_pkcs1_der().map_err(|_| Error::Data)?;
    let recomputed = pkcs1::RsaPrivateKeyRef::from_der(der.as_bytes()).map_err(|_| Error::Data)?;
    let dp = parts.exponent1.as_bytes().ct_eq(recomputed.exponent1.as_bytes());
    let dq = parts.exponent2.as_bytes().ct_eq(recomputed.exponent2.as_bytes());
    let qi = parts.coefficient.as_bytes().ct_eq(recomputed.coefficient.as_bytes());
    if !bool::from(dp & dq & qi) { return Err(Error::Data); }
    Ok(key)
}
