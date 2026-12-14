use serde::Deserialize;
use serde_json::{Value, json};
use web_crypto::{DerivedKeyAlgorithm, EcAlgorithm, EcKeyPair, EcPrivateKey, EcPublicKey, Error, ExportedKey, Extractability::*, HashAlgorithm, JsonWebKey, KeyFormat, KeyUsage, NamedCurve, export_key};

#[derive(Deserialize)]
enum Algorithm {
    #[serde(rename = "ECDSA")]
    Ecdsa,
    #[serde(rename = "ECDH")]
    Ecdh,
}

#[derive(Deserialize)]
enum Curve {
    #[serde(rename = "P-256")]
    P256,
    #[serde(rename = "P-384")]
    P384,
    #[serde(rename = "P-521")]
    P521,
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

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Generate,
    PrivateFormats,
    PublicFormats,
    CrossSign,
    DeriveBits,
    DeriveKey,
}

#[derive(Deserialize)]
struct Case {
    name: Algorithm,
    curve: Curve,
    operation: Operation,
    private_der: Vec<u8>,
    public_raw: Vec<u8>,
    input: Vec<u8>,
    hash: Hash,
    bits: Option<u16>,
    flag: bool,
    artifact: Option<Vec<u8>>,
}

fn usage_names(usages: &[KeyUsage]) -> Vec<&'static str> {
    usages.iter().map(|usage| match usage {
        KeyUsage::Sign => "sign",
        KeyUsage::Verify => "verify",
        KeyUsage::DeriveKey => "deriveKey",
        KeyUsage::DeriveBits => "deriveBits",
        _ => unreachable!("unexpected EC usage"),
    }).collect()
}

fn jwk_value(jwk: &JsonWebKey) -> Value {
    serde_json::from_slice(&jwk.to_json()).expect("an exported JWK is JSON")
}

fn observe(case: Case) -> Result<Value, Error> {
    use KeyUsage::{DeriveBits, DeriveKey, Encrypt, Sign, Verify};
    let curve = match case.curve { Curve::P256 => NamedCurve::P256, Curve::P384 => NamedCurve::P384, Curve::P521 => NamedCurve::P521 };
    let hash = match case.hash {
        Hash::Sha1 => HashAlgorithm::Sha1, Hash::Sha256 => HashAlgorithm::Sha256,
        Hash::Sha384 => HashAlgorithm::Sha384, Hash::Sha512 => HashAlgorithm::Sha512,
    };
    let (algorithm, private_usages, public_usages): (_, &[KeyUsage], &[KeyUsage]) = match case.name {
        Algorithm::Ecdsa => (EcAlgorithm::Ecdsa(curve), &[Sign], &[Verify]),
        Algorithm::Ecdh => (EcAlgorithm::Ecdh(curve), &[DeriveKey, DeriveBits], &[]),
    };
    let private = || EcPrivateKey::import_pkcs8(algorithm, &case.private_der, Extractable, private_usages);
    let public = || EcPublicKey::import_raw(algorithm, &case.public_raw, Extractable, public_usages);
    match case.operation {
        Operation::Generate => {
            let usages = [public_usages, private_usages].concat();
            let keys = EcKeyPair::generate(algorithm, NonExtractable, &usages)?;
            let works = match algorithm {
                EcAlgorithm::Ecdsa(_) => keys.public_key.verify(hash, &keys.private_key.sign(hash, &case.input)?, &case.input)?,
                EcAlgorithm::Ecdh(_) => keys.private_key.derive_bits(&keys.public_key, Some(256))?.len() == 32,
            };
            Ok(json!([usage_names(keys.public_key.usages()), usage_names(keys.private_key.usages()),
                keys.public_key.export_raw().is_ok(), keys.private_key.export_pkcs8().is_ok(), works]))
        }
        Operation::PrivateFormats => {
            let jwk = private()?.export_jwk()?;
            let mut input = jwk.clone();
            if case.flag { input.set_string("x", jwk.string("y").expect("an EC JWK has y")); }
            let imported = EcPrivateKey::import_jwk(algorithm, &input, Extractable, private_usages)?;
            Ok(json!([jwk_value(&jwk), imported.export_pkcs8()?]))
        }
        Operation::PublicFormats => {
            let mut spki = public()?.export_spki()?;
            if case.flag { spki.push(0); }
            let jwk = EcPublicKey::import_spki(algorithm, &spki, Extractable, public_usages)?.export_jwk()?;
            let imported = EcPublicKey::import_jwk(algorithm, &jwk, Extractable, public_usages)?;
            Ok(json!([spki, jwk_value(&jwk), imported.export_raw()?]))
        }
        Operation::CrossSign => {
            let Some(signature) = case.artifact else { return Ok(json!(private()?.sign(hash, &case.input)?)); };
            let pubkey = public()?;
            let valid = pubkey.verify(hash, &signature, &case.input)?;
            let mut changed = case.input;
            changed.push(1);
            let tampered = pubkey.verify(hash, &signature, &changed)?;
            Ok(json!({"valid": valid, "tampered": tampered}))
        }
        Operation::DeriveBits => Ok(json!(private()?.derive_bits(&public()?, case.bits.map(usize::from))?)),
        Operation::DeriveKey => {
            let algorithm = DerivedKeyAlgorithm::AesGcm(case.bits.expect("deriveKey cases name a length"));
            let key = private()?.derive_key(&public()?, algorithm, Extractable, &[Encrypt])?;
            let ExportedKey::Bytes(raw) = export_key(KeyFormat::Raw, &key)? else { unreachable!("raw export yields bytes") };
            Ok(json!(raw))
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cases: Vec<Case> = serde_json::from_reader(std::io::stdin().lock())?;
    let results: Vec<_> = cases.into_iter().map(|case| match observe(case) {
        Ok(value) => json!({"ok": value}),
        Err(error) => json!({"error": error.name()}),
    }).collect();
    serde_json::to_writer(std::io::stdout().lock(), &results)?;
    Ok(())
}
