use serde::Deserialize;
use serde_json::{Value, json};
use web_crypto::{Error, Extractability::*, HashAlgorithm, HmacKey, KeyUsage, RsaAlgorithm, RsaJsonWebKey, RsaKeyPair, RsaPrivateKey, RsaPublicKey, RsaSignatureParameters};

#[derive(Deserialize)]
enum Algorithm {
    #[serde(rename = "RSA-PSS")]
    Pss,
    #[serde(rename = "RSASSA-PKCS1-v1_5")]
    Pkcs1v15,
    #[serde(rename = "RSA-OAEP")]
    Oaep,
}

#[derive(Deserialize)]
enum Hash {
    #[serde(rename = "SHA-1")]
    Sha1,
    #[serde(rename = "SHA-256")]
    Sha256,
    #[serde(rename = "SHA-384")]
    Sha384,
    #[serde(rename = "SHA-512")]
    Sha512,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Generate,
    PrivateFormats,
    PublicFormats,
    PublicComponents,
    CrossSign,
    CrossEncrypt,
    CrossWrap,
    Encrypt,
    Decrypt,
    Sign,
    Verify,
}

#[derive(Deserialize)]
struct Case {
    name: Algorithm,
    operation: Operation,
    hash: Hash,
    input: Vec<u8>,
    label: Vec<u8>,
    exponent: Vec<u8>,
    bits: usize,
    salt: u32,
    flag: bool,
    artifact: Option<Vec<u8>>,
    components: Option<PublicComponents>,
}

#[derive(Deserialize)]
struct PublicComponents {
    n: String,
    e: String,
}

fn usage_names(usages: &[KeyUsage]) -> Vec<&'static str> {
    usages.iter().map(|usage| match usage {
        KeyUsage::Sign => "sign",
        KeyUsage::Verify => "verify",
        KeyUsage::Encrypt => "encrypt",
        KeyUsage::Decrypt => "decrypt",
        KeyUsage::WrapKey => "wrapKey",
        KeyUsage::UnwrapKey => "unwrapKey",
        _ => unreachable!("unexpected RSA usage"),
    }).collect()
}

fn jwk_value(jwk: &RsaJsonWebKey) -> Value {
    let mut value = json!({"kty": jwk.kty, "n": jwk.n, "e": jwk.e, "alg": jwk.alg, "ext": jwk.ext, "key_ops": jwk.key_ops});
    for (field, item) in [("d", &jwk.d), ("p", &jwk.p), ("q", &jwk.q), ("dp", &jwk.dp), ("dq", &jwk.dq), ("qi", &jwk.qi)] {
        if let Some(item) = item { value[field] = json!(item); }
    }
    value
}

fn target(bytes: &[u8]) -> Result<HmacKey, Error> {
    HmacKey::import_raw(bytes, HashAlgorithm::Sha256, Extractable, &[KeyUsage::Sign])
}

fn observe(case: Case, pkcs8: &[u8], spki: &[u8]) -> Result<Value, Error> {
    use KeyUsage::{Decrypt, Encrypt, Sign, UnwrapKey, Verify, WrapKey};
    let hash = match case.hash {
        Hash::Sha1 => HashAlgorithm::Sha1, Hash::Sha256 => HashAlgorithm::Sha256,
        Hash::Sha384 => HashAlgorithm::Sha384, Hash::Sha512 => HashAlgorithm::Sha512,
    };
    let (algorithm, private_usages, public_usages): (_, &[KeyUsage], &[KeyUsage]) = match case.name {
        Algorithm::Pss => (RsaAlgorithm::Pss(hash), &[Sign], &[Verify]),
        Algorithm::Pkcs1v15 => (RsaAlgorithm::Pkcs1v15(hash), &[Sign], &[Verify]),
        Algorithm::Oaep => (RsaAlgorithm::Oaep(hash), &[Decrypt, UnwrapKey], &[Encrypt, WrapKey]),
    };
    let signing = match case.name {
        Algorithm::Pss => RsaSignatureParameters::Pss { salt_length: case.salt },
        _ => RsaSignatureParameters::Pkcs1v15,
    };
    let private = || RsaPrivateKey::import_pkcs8(algorithm, pkcs8, Extractable, private_usages);
    let public = || RsaPublicKey::import_spki(algorithm, spki, Extractable, public_usages);
    match case.operation {
        Operation::Generate => {
            let usages = [private_usages, public_usages].concat();
            let keys = RsaKeyPair::generate(algorithm, case.bits, &case.exponent, NonExtractable, &usages)?;
            Ok(json!([keys.public_key.modulus_bits(), keys.public_key.public_exponent(), usage_names(keys.public_key.usages()),
                usage_names(keys.private_key.usages()), keys.public_key.export_spki().is_ok(), keys.private_key.export_pkcs8().is_ok()]))
        }
        Operation::PrivateFormats => {
            let jwk = private()?.export_jwk()?;
            let mut input = jwk.clone();
            if case.flag { input.qi.clone_from(&input.dp); }
            let imported = RsaPrivateKey::import_jwk(algorithm, &input, Extractable, private_usages)?;
            Ok(json!([jwk_value(&jwk), imported.export_pkcs8()?]))
        }
        Operation::PublicFormats => {
            let mut der = spki.to_vec();
            if case.flag { der.push(0); }
            let jwk = RsaPublicKey::import_spki(algorithm, &der, Extractable, public_usages)?.export_jwk()?;
            let imported = RsaPublicKey::import_jwk(algorithm, &jwk, Extractable, public_usages)?;
            Ok(json!([jwk_value(&jwk), imported.export_spki()?]))
        }
        Operation::PublicComponents => {
            let components = case.components.expect("fixture provides RSA public components");
            let jwk = RsaJsonWebKey { kty: Some("RSA".into()), n: Some(components.n), e: Some(components.e),
                ..RsaJsonWebKey::default() };
            let key = RsaPublicKey::import_jwk(algorithm, &jwk, NonExtractable, public_usages)?;
            Ok(json!([key.modulus_bits(), key.public_exponent()]))
        }
        Operation::CrossSign => {
            let Some(signature) = case.artifact else { return Ok(json!(private()?.sign(signing, &case.input)?)); };
            let key = public()?;
            let valid = key.verify(signing, &signature, &case.input)?;
            let mut changed = case.input;
            changed.push(1);
            let tampered = key.verify(signing, &signature, &changed)?;
            Ok(json!({"valid": valid, "tampered": tampered}))
        }
        Operation::CrossEncrypt | Operation::CrossWrap => {
            let wrap = case.operation == Operation::CrossWrap;
            let Some(artifact) = case.artifact else {
                let key = public()?;
                let result = if wrap {
                    key.wrap_key(&case.label, &target(&case.input)?.export_raw()?)?
                } else {
                    key.encrypt(&case.label, &case.input)?
                };
                return Ok(json!(result));
            };
            let key = private()?;
            let decrypt = |label: &[u8]| {
                if wrap {
                    target(&key.unwrap_key(label, &artifact)?)?.export_raw()
                } else {
                    key.decrypt(label, &artifact)
                }
            };
            let valid = decrypt(&case.label)? == case.input;
            let mut changed = case.label;
            changed.push(1);
            let tampered = match decrypt(&changed) {
                Ok(_) => true,
                Err(Error::Operation) => false,
                Err(other) => return Err(other),
            };
            Ok(json!({"valid": valid, "tampered": tampered}))
        }
        Operation::Encrypt => Ok(json!(public()?.encrypt(&case.label, &case.input)?)),
        Operation::Decrypt => Ok(json!(private()?.decrypt(&case.label, &case.input)?)),
        Operation::Sign => Ok(json!(private()?.sign(signing, &case.input)?)),
        Operation::Verify => Ok(json!(public()?.verify(signing, &case.input, &[])?)),
    }
}

fn anchor_der(anchor: &Value, field: &str) -> Vec<u8> {
    anchor[field].as_str().unwrap().as_bytes().chunks_exact(2).map(|pair| {
        u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()
    }).collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let anchor: Value = serde_json::from_str(include_str!("../tests/data/rsa-hydrogen.json"))?;
    let pkcs8 = anchor_der(&anchor, "pkcs8");
    let spki = anchor_der(&anchor, "spki");
    let cases: Vec<Case> = serde_json::from_reader(std::io::stdin().lock())?;
    let results: Vec<_> = cases.into_iter().map(|case| match observe(case, &pkcs8, &spki) {
        Ok(value) => json!({"ok": value}),
        Err(error) => json!({"error": format!("{error}Error")}),
    }).collect();
    serde_json::to_writer(std::io::stdout().lock(), &results)?;
    Ok(())
}
