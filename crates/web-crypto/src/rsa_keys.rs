use rsa::pkcs1::{self, EncodeRsaPrivateKey};
use pkcs8::der::asn1::AnyRef;
use rsa::pkcs8::der::{Decode, asn1::Null};
use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, SubjectPublicKeyInfoRef};
use rsa::sha2::{Sha256, Sha384, Sha512};
use rsa::traits::PublicKeyParts;
use rsa::{BoxedUint, Oaep, Pkcs1v15Sign, PrivateKey, Pss, PublicKey};
use sha1::Sha1;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::jwk::{Expected, JwkKeyType};
use crate::key::{GraviolaRng, permitted_usages, require_some_usage};
use crate::private_key_info::ImportedPrivateKeyInfo;
use crate::{Error, Extractability, HashAlgorithm, JsonWebKey, KeyUsage, digest};

const MIN_MODULUS_BITS: usize = 512;
const MIN_REQUESTED_MODULUS_BITS: usize = 256;
const MAX_GENERATED_MODULUS_BITS: usize = 8192;
const MAX_IMPORTED_MODULUS_BITS: usize = 16_384;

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

/// Checks the policy members and reads the public integers of an RSA JWK.
fn jwk_public_integers(algorithm: RsaAlgorithm, input: &JsonWebKey, extractable: Extractability,
                       usages: &[KeyUsage]) -> Result<[Zeroizing<Vec<u8>>; 2], Error> {
    input.check_policy(Expected { kty: JwkKeyType::Rsa, extractable, usages })?;
    input.check_algorithm(&[algorithm.jwk_name()])?;
    Ok([input.integer("n")?, input.integer("e")?])
}

fn exported_jwk(algorithm: RsaAlgorithm, key: &impl PublicKeyParts, usages: &[KeyUsage]) -> JsonWebKey {
    let mut jwk = JsonWebKey::exported(JwkKeyType::Rsa, usages);
    jwk.set_bytes("n", &key.n().to_be_bytes_trimmed_vartime());
    jwk.set_bytes("e", &key.e().to_be_bytes_trimmed_vartime());
    jwk.set_string("alg", algorithm.jwk_name());
    jwk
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

/// Checks the parameters of a key pair to generate and returns its public exponent.
pub(crate) fn generation_exponent(modulus_bits: usize, exponent: &[u8]) -> Result<u64, Error> {
    if !(MIN_REQUESTED_MODULUS_BITS..=MAX_GENERATED_MODULUS_BITS).contains(&modulus_bits) || !modulus_bits.is_multiple_of(8) {
        return Err(Error::RsaModulusLength);
    }
    let first = exponent.iter().position(|&byte| byte != 0).unwrap_or(exponent.len());
    match &exponent[first..] {
        [3] => Ok(3),
        [1, 0, 1] => Ok(65537),
        _ => Err(Error::RsaPublicExponent),
    }
}

impl RsaKeyPair {
    pub fn generate(algorithm: RsaAlgorithm, modulus_bits: usize, exponent: &[u8],
                    extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let (public, private): (Vec<_>, Vec<_>) = usages.iter().copied().partition(|usage| algorithm.public_usages().contains(usage));
        let public_usages = permitted_usages(&public, algorithm.public_usages())?;
        let private_usages = permitted_usages(&private, algorithm.private_usages())?;
        let exponent = generation_exponent(modulus_bits, exponent)?;
        if modulus_bits < MIN_MODULUS_BITS { return Err(Error::Operation); }
        let key = if modulus_bits < PublicKey::MIN_SIZE {
            PrivateKey::new_with_exp_unchecked(&mut GraviolaRng, modulus_bits, exponent.into())
        } else {
            PrivateKey::new_with_exp(&mut GraviolaRng, modulus_bits, exponent.into())
        }.map_err(|_| Error::Operation)?;
        require_some_usage(&private_usages)?;
        let public_key = RsaPublicKey { key: key.to_public_key(), algorithm, extractable: Extractability::Extractable, usages: public_usages };
        let private_key = RsaPrivateKey { key, algorithm, extractable, usages: private_usages };
        Ok(Self { private_key, public_key })
    }
}

impl RsaPrivateKey {
    pub fn algorithm(&self) -> RsaAlgorithm { self.algorithm }
    pub fn usages(&self) -> &[KeyUsage] { &self.usages }
    pub fn extractability(&self) -> Extractability { self.extractable }
    pub fn modulus_bits(&self) -> usize { self.key.n().bit_width_vartime() as usize }
    pub fn public_exponent(&self) -> Vec<u8> { self.key.e().to_be_bytes_trimmed_vartime().into_vec() }

    /// Returns the public half with the requested usages.
    pub fn public_key(&self, usages: &[KeyUsage]) -> Result<RsaPublicKey, Error> {
        let usages = permitted_usages(usages, self.algorithm.public_usages())?;
        Ok(RsaPublicKey { key: self.key.to_public_key(), algorithm: self.algorithm, extractable: Extractability::Extractable, usages })
    }

    pub fn import_pkcs8(algorithm: RsaAlgorithm, der: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = permitted_usages(usages, algorithm.private_usages())?;
        let info = ImportedPrivateKeyInfo::from_der(der)?;
        if info.algorithm.oid.as_bytes() != pkcs1::ALGORITHM_OID.as_bytes() || info.algorithm.parameters != Some(AnyRef::NULL) {
            return Err(Error::Data);
        }
        let components = pkcs1::RsaPrivateKeyRef::from_der(info.private_key).map_err(|_| Error::Data)?;
        let key = checked_private_components(components)?;
        require_some_usage(&usages)?;
        Ok(Self { key, algorithm, extractable, usages })
    }

    pub fn export_pkcs8(&self) -> Result<Vec<u8>, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::NotExtractable); }
        self.key.to_pkcs8_der().map(|document| document.as_bytes().to_vec()).map_err(|_| Error::Operation)
    }

    pub fn import_jwk(algorithm: RsaAlgorithm, input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let [n, e] = jwk_public_integers(algorithm, input, extractable, usages)?;
        let d = input.integer("d")?;
        let p = input.integer("p")?;
        let q = input.integer("q")?;
        let dp = input.integer("dp")?;
        let dq = input.integer("dq")?;
        let qi = input.integer("qi")?;
        let usages = permitted_usages(usages, algorithm.private_usages())?;
        let as_uint = |value| pkcs1::UintRef::new(value).map_err(|_| Error::Data);
        let components = pkcs1::RsaPrivateKeyRef {
            modulus: as_uint(&n)?, public_exponent: as_uint(&e)?, private_exponent: as_uint(&d)?,
            prime1: as_uint(&p)?, prime2: as_uint(&q)?, exponent1: as_uint(&dp)?, exponent2: as_uint(&dq)?,
            coefficient: as_uint(&qi)?, other_prime_infos: None,
        };
        let key = checked_private_components(components)?;
        require_some_usage(&usages)?;
        Ok(Self { key, algorithm, extractable, usages })
    }

    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::NotExtractable); }
        let mut output = exported_jwk(self.algorithm, &self.key, &self.usages);
        let der = self.key.to_pkcs1_der().map_err(|_| Error::Operation)?;
        let parts = pkcs1::RsaPrivateKeyRef::from_der(der.as_bytes()).map_err(|_| Error::Operation)?;
        for (member, value) in [("d", parts.private_exponent), ("p", parts.prime1), ("q", parts.prime2),
            ("dp", parts.exponent1), ("dq", parts.exponent2), ("qi", parts.coefficient)] {
            output.set_bytes(member, value.as_bytes());
        }
        Ok(output)
    }

    pub fn sign(&self, parameters: RsaSignatureParameters, message: &[u8]) -> Result<Vec<u8>, Error> {
        if !self.usages.contains(&KeyUsage::Sign) { return Err(Error::UsageNotPermitted); }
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
            _ => return Err(Error::AlgorithmMismatch),
        }.map_err(|_| Error::Operation)
    }

    pub fn decrypt(&self, label: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, Error> {
        self.decrypt_oaep(KeyUsage::Decrypt, label, ciphertext)
    }

    pub fn unwrap_key(&self, label: &[u8], ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.decrypt_oaep(KeyUsage::UnwrapKey, label, ciphertext).map(Zeroizing::new)
    }

    fn decrypt_oaep(&self, usage: KeyUsage, label: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, Error> {
        if !self.usages.contains(&usage) { return Err(Error::UsageNotPermitted); }
        let RsaAlgorithm::Oaep(hash) = self.algorithm else { return Err(Error::AlgorithmMismatch); };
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
    pub fn extractability(&self) -> Extractability { self.extractable }
    pub fn modulus_bits(&self) -> usize { self.key.n().bit_width_vartime() as usize }
    pub fn public_exponent(&self) -> Vec<u8> { self.key.e().to_be_bytes_trimmed_vartime().into_vec() }

    pub fn import_spki(algorithm: RsaAlgorithm, der: &[u8], extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let usages = permitted_usages(usages, algorithm.public_usages())?;
        let info = SubjectPublicKeyInfoRef::from_der(der).map_err(|_| Error::Data)?;
        if info.algorithm.oid != pkcs1::ALGORITHM_OID
            || info.algorithm.parameters.is_some_and(|value| value != Null.into()) { return Err(Error::Data); }
        let encoded = info.subject_public_key.as_bytes().ok_or(Error::Data)?;
        let components = pkcs1::RsaPublicKeyRef::from_der(encoded).map_err(|_| Error::Data)?;
        let key = public_components(components.modulus.as_bytes(), components.public_exponent.as_bytes())?;
        Ok(Self { key, algorithm, extractable, usages })
    }

    pub fn export_spki(&self) -> Result<Vec<u8>, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::NotExtractable); }
        self.key.to_public_key_der().map(|document| document.as_bytes().to_vec()).map_err(|_| Error::Operation)
    }

    pub fn import_jwk(algorithm: RsaAlgorithm, input: &JsonWebKey, extractable: Extractability, usages: &[KeyUsage]) -> Result<Self, Error> {
        let [n, e] = jwk_public_integers(algorithm, input, extractable, usages)?;
        if input.contains("d") { return Err(Error::Data); }
        let usages = permitted_usages(usages, algorithm.public_usages())?;
        let key = public_components(&n, &e).map_err(|_| Error::Operation)?;
        Ok(Self { key, algorithm, extractable, usages })
    }

    pub fn export_jwk(&self) -> Result<JsonWebKey, Error> {
        if self.extractable == Extractability::NonExtractable { return Err(Error::NotExtractable); }
        Ok(exported_jwk(self.algorithm, &self.key, &self.usages))
    }

    pub fn verify(&self, parameters: RsaSignatureParameters, signature: &[u8], message: &[u8]) -> Result<bool, Error> {
        if !self.usages.contains(&KeyUsage::Verify) { return Err(Error::UsageNotPermitted); }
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
            _ => return Err(Error::AlgorithmMismatch),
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
        if !self.usages.contains(&usage) { return Err(Error::UsageNotPermitted); }
        let RsaAlgorithm::Oaep(hash) = self.algorithm else { return Err(Error::AlgorithmMismatch); };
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
