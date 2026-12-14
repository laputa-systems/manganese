use serde::Deserialize;
use serde_json::{Value, json};
use web_crypto::{AesCtrKey, AesKwKey, Error, Extractability, HashAlgorithm, HmacKey, JsonWebKey, KeyUsage};

#[derive(Deserialize)]
enum Mode {
    #[serde(rename = "AES-CTR")]
    Ctr,
    #[serde(rename = "AES-KW")]
    Kw,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Operation {
    Generate,
    Jwk,
    Encrypt,
    Decrypt,
    WrapKey,
    UnwrapKey,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Usage {
    Encrypt,
    Decrypt,
    WrapKey,
    UnwrapKey,
}

impl From<Usage> for KeyUsage {
    fn from(usage: Usage) -> Self {
        match usage {
            Usage::Encrypt => Self::Encrypt,
            Usage::Decrypt => Self::Decrypt,
            Usage::WrapKey => Self::WrapKey,
            Usage::UnwrapKey => Self::UnwrapKey,
        }
    }
}

#[derive(Deserialize)]
struct Case {
    mode: Mode,
    operation: Operation,
    key: Vec<u8>,
    uses: Vec<Usage>,
    input: Vec<u8>,
    counter: Vec<u8>,
    bits: u16,
    extractable: bool,
}

fn usage_name(usage: KeyUsage) -> &'static str {
    match usage {
        KeyUsage::Encrypt => "encrypt",
        KeyUsage::Decrypt => "decrypt",
        KeyUsage::WrapKey => "wrapKey",
        KeyUsage::UnwrapKey => "unwrapKey",
        _ => unreachable!("unexpected AES usage"),
    }
}

fn jwk_value(jwk: &JsonWebKey) -> Value {
    serde_json::from_slice(&jwk.to_json()).expect("an exported JWK is JSON")
}

fn target_key(bytes: &[u8]) -> Result<HmacKey, Error> {
    HmacKey::import_raw(bytes, HashAlgorithm::Sha256, Extractability::Extractable, &[KeyUsage::Sign])
}

fn observe(case: Case) -> Result<Value, Error> {
    let Case { mode, operation, key, uses, input, counter, bits, extractable } = case;
    let policy = if extractable { Extractability::Extractable } else { Extractability::NonExtractable };
    let usages: Vec<KeyUsage> = uses.into_iter().map(KeyUsage::from).collect();
    match mode {
        Mode::Ctr => {
            if operation == Operation::Generate {
                let key = AesCtrKey::generate(bits, policy, &usages)?;
                return Ok(json!([key.length_bits(), extractable, key.usages().iter().copied().map(usage_name).collect::<Vec<_>>()]));
            }
            let key = AesCtrKey::import_raw(&key, policy, &usages)?;
            let bits = u8::try_from(bits).expect("AES-CTR cases name an octet counter length");
            match operation {
                Operation::Jwk => {
                    let jwk = key.export_jwk()?;
                    let imported = AesCtrKey::import_jwk(&jwk, policy, &usages)?;
                    Ok(json!([jwk_value(&jwk), imported.export_raw()?]))
                }
                Operation::Encrypt => Ok(json!(key.encrypt(&counter, bits, &input)?)),
                Operation::Decrypt => Ok(json!(key.decrypt(&counter, bits, &input)?)),
                Operation::WrapKey => Ok(json!(key.wrap_key(&counter, bits, &target_key(&input)?.export_raw()?)?)),
                Operation::UnwrapKey => Ok(json!(target_key(&key.unwrap_key(&counter, bits, &input)?)?.export_raw()?)),
                Operation::Generate => unreachable!("generation has no imported key"),
            }
        }
        Mode::Kw => {
            if operation == Operation::Generate {
                let key = AesKwKey::generate(bits, policy, &usages)?;
                return Ok(json!([key.length_bits(), extractable, key.usages().iter().copied().map(usage_name).collect::<Vec<_>>()]));
            }
            let key = AesKwKey::import_raw(&key, policy, &usages)?;
            match operation {
                Operation::Jwk => {
                    let jwk = key.export_jwk()?;
                    let imported = AesKwKey::import_jwk(&jwk, policy, &usages)?;
                    Ok(json!([jwk_value(&jwk), imported.export_raw()?]))
                }
                Operation::WrapKey => Ok(json!(key.wrap_key(&target_key(&input)?.export_raw()?)?)),
                Operation::UnwrapKey => Ok(json!(target_key(&key.unwrap_key(&input)?)?.export_raw()?)),
                Operation::Encrypt | Operation::Decrypt => unreachable!("AES-KW has no encrypt or decrypt cases"),
                Operation::Generate => unreachable!("generation has no imported key"),
            }
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cases: Vec<Case> = serde_json::from_reader(std::io::stdin().lock())?;
    let outcomes: Vec<_> = cases.into_iter().map(|case| match observe(case) {
        Ok(value) => json!({"ok": value}),
        Err(error) => json!({"error": error.name()}),
    }).collect();
    serde_json::to_writer(std::io::stdout().lock(), &outcomes)?;
    Ok(())
}
