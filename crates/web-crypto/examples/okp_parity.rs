use serde::Deserialize;
use serde_json::{Value, json};
use web_crypto::{DerivedKeyAlgorithm, Error, Extractability::*, KeyUsage, OkpAlgorithm, OkpJsonWebKey, OkpKeyPair, OkpPrivateKey, OkpPublicKey};

#[derive(Clone, Copy, Deserialize)]
enum Algorithm {
    Ed25519,
    X25519,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Generate,
    PrivateFormats,
    PublicFormats,
    Sign,
    Verify,
    DeriveBits,
    DeriveKey,
}

#[derive(Deserialize)]
struct Case {
    algorithm: Algorithm,
    operation: Operation,
    private_der: Vec<u8>,
    public_raw: Vec<u8>,
    input: Vec<u8>,
    bits: Option<u16>,
    flag: bool,
}

fn usage_names(usages: &[KeyUsage]) -> Vec<&'static str> {
    usages.iter().map(|usage| match usage {
        KeyUsage::Sign => "sign",
        KeyUsage::Verify => "verify",
        KeyUsage::DeriveKey => "deriveKey",
        KeyUsage::DeriveBits => "deriveBits",
        _ => unreachable!("unexpected OKP usage"),
    }).collect()
}

fn jwk_value(jwk: &OkpJsonWebKey) -> Value {
    let mut value = json!({"kty": jwk.kty, "crv": jwk.crv, "x": jwk.x, "ext": jwk.ext, "key_ops": jwk.key_ops});
    if let Some(d) = &jwk.d { value["d"] = json!(d); }
    if let Some(alg) = &jwk.alg { value["alg"] = json!(alg); }
    value
}

fn observe(case: Case) -> Result<Value, Error> {
    use KeyUsage::{DeriveBits, DeriveKey, Encrypt, Sign, Verify};
    let (algorithm, private_usages, public_usages): (_, &[KeyUsage], &[KeyUsage]) = match case.algorithm {
        Algorithm::Ed25519 => (OkpAlgorithm::Ed25519, &[Sign], &[Verify]),
        Algorithm::X25519 => (OkpAlgorithm::X25519, &[DeriveKey, DeriveBits], &[]),
    };
    let private = || OkpPrivateKey::import_pkcs8(algorithm, &case.private_der, Extractable, private_usages);
    let public = || OkpPublicKey::import_raw(algorithm, &case.public_raw, Extractable, public_usages);
    match case.operation {
        Operation::Generate => {
            let usages = [public_usages, private_usages].concat();
            let keys = OkpKeyPair::generate(algorithm, NonExtractable, &usages)?;
            let works = match algorithm {
                OkpAlgorithm::Ed25519 => keys.public_key.verify(&keys.private_key.sign(&case.input)?, &case.input)?,
                OkpAlgorithm::X25519 => keys.private_key.derive_bits(&keys.public_key, Some(256))?.len() == 32,
            };
            Ok(json!([usage_names(keys.public_key.usages()), usage_names(keys.private_key.usages()),
                keys.public_key.export_raw().is_ok(), keys.private_key.export_pkcs8().is_ok(), works]))
        }
        Operation::PrivateFormats => {
            let jwk = private()?.export_jwk()?;
            let mut input = jwk.clone();
            if case.flag { input.x = Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into()); }
            let imported = OkpPrivateKey::import_jwk(algorithm, &input, Extractable, private_usages)?;
            Ok(json!([jwk_value(&jwk), imported.export_pkcs8()?]))
        }
        Operation::PublicFormats => {
            let mut spki = public()?.export_spki()?;
            if case.flag { spki.push(0); }
            let jwk = OkpPublicKey::import_spki(algorithm, &spki, Extractable, public_usages)?.export_jwk()?;
            let imported = OkpPublicKey::import_jwk(algorithm, &jwk, Extractable, public_usages)?;
            Ok(json!([spki, jwk_value(&jwk), imported.export_raw()?]))
        }
        Operation::Sign => Ok(json!(private()?.sign(&case.input)?.as_slice())),
        Operation::Verify => Ok(json!(public()?.verify(&case.private_der, &case.input)?)),
        Operation::DeriveBits => Ok(json!(private()?.derive_bits(&public()?, case.bits.map(usize::from))?)),
        Operation::DeriveKey => {
            let algorithm = DerivedKeyAlgorithm::AesCtr(case.bits.ok_or(Error::Type)?);
            let key = private()?.derive_key(&public()?, algorithm, Extractable, &[Encrypt])?;
            Ok(json!(key.export_raw()?))
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cases: Vec<Case> = serde_json::from_reader(std::io::stdin().lock())?;
    let results: Vec<_> = cases.into_iter().map(|case| match observe(case) {
        Ok(value) => json!({"ok": value}),
        Err(error) => json!({"error": format!("{error}Error")}),
    }).collect();
    serde_json::to_writer(std::io::stdout().lock(), &results)?;
    Ok(())
}
