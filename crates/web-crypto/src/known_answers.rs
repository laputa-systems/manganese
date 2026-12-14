//! Published known answers: NIST ACVP, Wycheproof seed-based cases and the
//! hybrid KEM draft's vectors.

use serde_json::Value;

use crate::MlDsaAlgorithm;

pub(crate) fn vectors() -> Value {
    serde_json::from_str(include_str!("../tests/data/post-quantum-vectors.json")).unwrap()
}

pub(crate) fn bytes(value: &Value) -> Vec<u8> {
    value.as_str().unwrap().as_bytes().as_chunks::<2>().0.iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

pub(crate) fn parameter_set(name: &Value) -> MlDsaAlgorithm {
    [MlDsaAlgorithm::MlDsa44, MlDsaAlgorithm::MlDsa65, MlDsaAlgorithm::MlDsa87].into_iter()
        .find(|algorithm| algorithm.name() == name.as_str().unwrap()).unwrap()
}
