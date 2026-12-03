use crate::cert;
use crate::der;
use crate::der::BitString;
use crate::keys;
use crate::path::CtCompliance;
use crate::path::SctOrigin;
use crate::path::VerifiedSct;
use crate::signature::Digest;
use crate::signature::SignatureAlgorithm;
use crate::trust_data::CtLog;
use crate::trust_data::CtLogType;

const OID_EMBEDDED_SCT: &[u8] = &[0x2b, 0x06, 0x01, 0x04, 0x01, 0xd6, 0x79, 0x02, 0x04, 0x02];

/// The verifier's disposition for a signed certificate timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SctStatus { LogUnknown, InvalidSignature, Ok, InvalidTimestamp }

/// A hash algorithm identified by a signed certificate timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SctHashAlgorithm { None = 0, Md5 = 1, Sha1 = 2, Sha224 = 3, Sha256 = 4, Sha384 = 5, Sha512 = 6 }

impl SctHashAlgorithm {
    /// Returns the algorithm represented by the TLS numeric identifier.
    pub fn from_code(value: u8) -> Option<Self> {
        match value { 0 => Some(Self::None), 1 => Some(Self::Md5), 2 => Some(Self::Sha1), 3 => Some(Self::Sha224),
            4 => Some(Self::Sha256), 5 => Some(Self::Sha384), 6 => Some(Self::Sha512), _ => None }
    }
}

/// A signature algorithm identified by a signed certificate timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SctSignatureAlgorithm { Anonymous = 0, Rsa = 1, Dsa = 2, Ecdsa = 3 }

impl SctSignatureAlgorithm {
    /// Returns the algorithm represented by the TLS numeric identifier.
    pub fn from_code(value: u8) -> Option<Self> {
        match value { 0 => Some(Self::Anonymous), 1 => Some(Self::Rsa), 2 => Some(Self::Dsa), 3 => Some(Self::Ecdsa), _ => None }
    }
}

/// A parsed certificate timestamp and its verification result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedCertificateTimestamp {
    pub log_id: [u8; 32],
    pub timestamp_unix_micros: i64,
    pub extensions: Vec<u8>,
    pub hash_algorithm: SctHashAlgorithm,
    pub signature_algorithm: SctSignatureAlgorithm,
    pub signature: Vec<u8>,
    pub origin: SctOrigin,
    pub log_description: String,
    pub status: SctStatus,
}

struct ParsedSct<'a> {
    log_id: [u8; 32],
    timestamp_ms: u64,
    extensions: &'a [u8],
    hash_algorithm: u8,
    signature_algorithm: u8,
    signature: &'a [u8],
}

fn parse_sct(data: &[u8]) -> Option<ParsedSct<'_>> {
    let (version, rest) = data.split_first()?;
    if *version != 0 {
        return None;
    }
    let (id, rest) = rest.split_at_checked(32)?;
    let (timestamp, rest) = rest.split_at_checked(8)?;
    let (length, rest) = rest.split_at_checked(2)?;
    let length = usize::from(u16::from_be_bytes([length[0], length[1]]));
    let (extensions, rest) = rest.split_at_checked(length)?;
    let (hash_algorithm, rest) = rest.split_first()?;
    let (signature_algorithm, rest) = rest.split_first()?;
    let (length, rest) = rest.split_at_checked(2)?;
    let length = usize::from(u16::from_be_bytes([length[0], length[1]]));
    let (signature, _) = rest.split_at_checked(length)?;
    if *hash_algorithm > 6 || *signature_algorithm > 3 { return None; }
    let mut log_id = [0u8; 32];
    log_id.copy_from_slice(id);
    let timestamp_ms = u64::from_be_bytes([timestamp[0], timestamp[1], timestamp[2], timestamp[3], timestamp[4], timestamp[5], timestamp[6], timestamp[7]]);
    if timestamp_ms > i64::MAX as u64 { return None; }
    Some(ParsedSct {
        log_id,
        timestamp_ms,
        extensions,
        hash_algorithm: *hash_algorithm,
        signature_algorithm: *signature_algorithm,
        signature,
    })
}

fn parse_list(data: &[u8]) -> Option<Vec<Vec<u8>>> {
    let (length, rest) = data.split_at_checked(2)?;
    let length = usize::from(u16::from_be_bytes([length[0], length[1]]));
    let (list, rest) = rest.split_at_checked(length)?;
    if !rest.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    let mut remaining = list;
    while !remaining.is_empty() {
        let (length, tail) = remaining.split_at_checked(2)?;
        let size = usize::from(u16::from_be_bytes([length[0], length[1]]));
        if size == 0 {
            return None;
        }
        let (item, tail) = tail.split_at_checked(size)?;
        out.push(item.to_vec());
        remaining = tail;
    }
    Some(out)
}

fn embedded_list(leaf_der: &[u8]) -> Option<Vec<Vec<u8>>> {
    let extensions = cert::parse_extensions(cert::parse_tbs(cert::parse_outer(leaf_der)?.tbs_tlv)?.extensions_tlv?)?;
    let value = extensions.get(OID_EMBEDDED_SCT)?;
    let inner = der::Parser::new(&value.value).read_tag(der::OCTET_STRING)?;
    parse_list(inner)
}

fn algorithm(hash: u8, signature: u8) -> Option<SignatureAlgorithm> {
    match (hash, signature) {
        (4, 1) => Some(SignatureAlgorithm::RsaPkcs1(Digest::Sha256)),
        (5, 1) => Some(SignatureAlgorithm::RsaPkcs1(Digest::Sha384)),
        (6, 1) => Some(SignatureAlgorithm::RsaPkcs1(Digest::Sha512)),
        (4, 3) => Some(SignatureAlgorithm::Ecdsa(Digest::Sha256)),
        (5, 3) => Some(SignatureAlgorithm::Ecdsa(Digest::Sha384)),
        (6, 3) => Some(SignatureAlgorithm::Ecdsa(Digest::Sha512)),
        _ => None,
    }
}

fn length_prefixed24(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() > 0x00ff_ffff {
        return None;
    }
    let length = data.len();
    let mut out = Vec::with_capacity(length + 3);
    out.push((length >> 16) as u8);
    out.push((length >> 8) as u8);
    out.push(length as u8);
    out.extend_from_slice(data);
    Some(out)
}

fn precert_tbs(leaf_der: &[u8]) -> Option<Vec<u8>> {
    let tbs_tlv = cert::parse_outer(leaf_der)?.tbs_tlv;
    let mut parser = der::Parser::new(tbs_tlv).read_sequence()?;
    let mut fields = Vec::new();
    if let Some(version) = parser.read_optional_tag(der::context_constructed(0))? {
        fields.push(der::encode(der::context_constructed(0), version));
    }
    for _ in 0..6 {
        let tlv = match parser.read_raw_tlv() {
            Some(value) => value,
            None => return None,
        };
        fields.push(tlv.to_vec());
    }
    for tag in [der::context(1), der::context(2)] {
        if let Some(value) = parser.read_optional_tag(tag)? {
            fields.push(der::encode(tag, value));
        }
    }
    let extensions_tlv = match parser.read_tag(der::context_constructed(3)) {
        Some(value) => value,
        None => return None,
    };
    if parser.has_more() {
        return None;
    }
    let mut extensions = match der::Parser::new(extensions_tlv).read_sequence() {
        Some(parser) => parser,
        None => return None,
    };
    let mut kept = Vec::new();
    while extensions.has_more() {
        let extension = extensions.read_raw_tlv()?;
        let mut parser = der::Parser::new(extension);
        let mut sequence = parser.read_sequence()?;
        let oid = sequence.read_tag(der::OBJECT)?;
        if oid != OID_EMBEDDED_SCT {
            kept.push(extension.to_vec());
        }
    }
    fields.push(der::encode(der::context_constructed(3), &der::encode(der::SEQUENCE, &kept.concat())));
    Some(der::encode(der::SEQUENCE, &fields.concat()))
}

fn has_valid_leaf_index(extensions: &[u8]) -> bool {
    let mut parser = extensions;
    let mut found = false;
    while !parser.is_empty() {
        let (kind, rest) = parser.split_first().unwrap();
        let (length, rest) = match rest.split_at_checked(2) {
            Some(value) => value,
            None => return false,
        };
        let length = usize::from(u16::from_be_bytes([length[0], length[1]]));
        let (data, rest) = match rest.split_at_checked(length) {
            Some(value) => value,
            None => return false,
        };
        if *kind == 0 {
            if found || data.len() != 5 {
                return false;
            }
            found = true;
        }
        parser = rest;
    }
    found
}

pub(crate) fn disqualified_at(log: &CtLog, time: i64) -> bool {
    log.disqualified.is_some_and(|when| time * 1_000_000 >= when)
}

fn operator<'a>(log: &'a CtLog, timestamp_ms: u64) -> &'a [u8] {
    let moment = (timestamp_ms / 1000) as i64;
    for (name, end) in &log.previous {
        if moment < *end {
            return name;
        }
    }
    &log.operator
}

pub(crate) fn verify_scts(logs: &[CtLog], leaf_der: &[u8], issuer_der: Option<&[u8]>, tls: &[u8], time: i64) -> (Vec<VerifiedSct>, Vec<SignedCertificateTimestamp>) {
    if logs.is_empty() { return (Vec::new(), Vec::new()); }
    let precert = precert_tbs(leaf_der).and_then(|tbs| {
        let issuer = issuer_der?;
        let spki = cert::parse_tbs(cert::parse_outer(issuer)?.tbs_tlv)?.spki_tlv;
        let hash = keys::sha256(spki);
        let mut entry = vec![0, 1];
        entry.extend_from_slice(&hash);
        entry.extend_from_slice(&length_prefixed24(&tbs)?);
        Some(entry)
    });
    let x509_entry = length_prefixed24(leaf_der).map(|mut entry| {
        let mut result = vec![0, 0];
        result.append(&mut entry);
        result
    });
    let mut inputs: Vec<(Vec<u8>, SctOrigin, Vec<u8>)> = Vec::new();
    if let Some(list) = precert {
        for sct in embedded_list(leaf_der).unwrap_or_default() {
            inputs.push((sct, SctOrigin::Embedded, list.clone()));
        }
    }
    if let Some(entry) = &x509_entry {
        if !tls.is_empty() {
            for sct in parse_list(tls).unwrap_or_default() {
                inputs.push((sct, SctOrigin::Tls, entry.clone()));
            }
        }
    }
    let mut valid = Vec::new();
    let mut observed = Vec::new();
    for (bytes, origin, entry) in inputs {
        let Some(sct) = parse_sct(&bytes) else { continue };
        let index = logs.iter().position(|log| log.id == sct.log_id);
        let mut description = String::new();
        let status = if let Some(index) = index {
            let log = &logs[index];
            description.clone_from(&log.description);
            let mut signed = vec![0, 0];
            signed.extend_from_slice(&sct.timestamp_ms.to_be_bytes());
            signed.extend_from_slice(&entry);
            signed.extend_from_slice(&(sct.extensions.len() as u16).to_be_bytes());
            signed.extend_from_slice(sct.extensions);
            let signature_valid = algorithm(sct.hash_algorithm, sct.signature_algorithm).and_then(|algorithm| {
                let key = keys::parse_public_key(&log.key)?;
                Some(keys::verify_signed_data(algorithm, &signed, BitString { bytes: sct.signature, unused_bits: 0 }, &key, &log.key))
            }).unwrap_or(false) && (log.log_type != CtLogType::Static || has_valid_leaf_index(sct.extensions));
            if !signature_valid { SctStatus::InvalidSignature }
            else if i128::from(sct.timestamp_ms) > (i128::from(time) + 60) * 1000 { SctStatus::InvalidTimestamp }
            else {
                valid.push(VerifiedSct { log_index: index, timestamp_ms: sct.timestamp_ms, origin });
                SctStatus::Ok
            }
        } else { SctStatus::LogUnknown };
        let micros = (i128::from(sct.timestamp_ms) * 1000).min(i128::from(i64::MAX) - 11_644_473_600_000_000);
        observed.push(SignedCertificateTimestamp { log_id: sct.log_id, timestamp_unix_micros: micros as i64,
            extensions: sct.extensions.to_vec(), hash_algorithm: SctHashAlgorithm::from_code(sct.hash_algorithm).expect("parsed SCT hash algorithm"),
            signature_algorithm: SctSignatureAlgorithm::from_code(sct.signature_algorithm).expect("parsed SCT signature algorithm"),
            signature: sct.signature.to_vec(), origin, log_description: description, status });
    }
    (valid, observed)
}

fn is_timely(time: i64, log_list_micros: i64) -> bool {
    (time * 1_000_000 - log_list_micros) / (86_400 * 1_000_000) < 70
}

pub(crate) fn compliance(logs: &[CtLog], scts: &[VerifiedSct], time: i64, valid_start: i64, valid_end: i64, log_list_micros: i64) -> CtCompliance {
    if !is_timely(time, log_list_micros) {
        return CtCompliance::BuildNotTimely;
    }
    let issuance = scts
        .iter()
        .filter(|sct| !disqualified_at(&logs[sct.log_index], time))
        .map(|sct| sct.timestamp_ms / 1000)
        .min();
    let mut has_embedded = false;
    let mut has_nonembedded = false;
    let mut diverse = false;
    let mut first_operator: Option<&[u8]> = None;
    let mut embedded_ids = Vec::new();
    for sct in scts {
        let log = &logs[sct.log_index];
        let disqualified = disqualified_at(log, time);
        if disqualified && sct.origin != SctOrigin::Embedded {
            continue;
        }
        if sct.origin != SctOrigin::Embedded {
            has_nonembedded = true;
        } else {
            has_embedded |= !disqualified;
            let disqualification = log.disqualified.unwrap_or(i64::MAX).try_into().unwrap_or(u64::MAX);
            if !disqualified || (issuance.is_some_and(|when| when * 1000 < disqualification) && (sct.timestamp_ms / 1000) * 1000 < disqualification) {
                embedded_ids.push(log.id);
            }
        }
        let name = operator(log, sct.timestamp_ms);
        match first_operator {
            None => first_operator = Some(name),
            Some(first) if first != name => diverse = true,
            Some(_) => {}
        }
    }
    if has_nonembedded && diverse {
        return CtCompliance::Complies;
    }
    if !has_embedded {
        return if has_nonembedded { CtCompliance::NotDiverseScts } else { CtCompliance::NotEnoughScts };
    }
    if !diverse {
        return CtCompliance::NotDiverseScts;
    }
    embedded_ids.sort();
    embedded_ids.dedup();
    let required = if (valid_end - valid_start) > 180 * 86_400 { 3 } else { 2 };
    if embedded_ids.len() >= required {
        CtCompliance::Complies
    } else {
        CtCompliance::NotEnoughScts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for item in items {
            bytes.extend_from_slice(&(item.len() as u16).to_be_bytes());
            bytes.extend_from_slice(item);
        }
        let mut list = (bytes.len() as u16).to_be_bytes().to_vec();
        list.extend(bytes);
        list
    }

    fn timestamp(id: [u8; 32], signature: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0];
        bytes.extend(id);
        bytes.extend(1234u64.to_be_bytes());
        bytes.extend(0u16.to_be_bytes());
        bytes.extend([4, 3]);
        bytes.extend((signature.len() as u16).to_be_bytes());
        bytes.extend(signature);
        bytes
    }

    #[test]
    fn sct_dispositions_retain_unknown_and_bad_signatures() {
        let logs = crate::load_trust_data().ct_logs;
        let unknown = timestamp([0x5a; 32], b"x");
        let invalid = timestamp(logs[0].id, b"bad");
        let malformed = vec![1];
        let (valid, observed) = verify_scts(&logs, b"leaf", None, &list(&[unknown, invalid, malformed]), 10);
        assert!(valid.is_empty());
        assert_eq!(observed.len(), 2);
        assert_eq!(observed[0].status, SctStatus::LogUnknown);
        assert_eq!(observed[0].origin, SctOrigin::Tls);
        assert!(observed[0].log_description.is_empty());
        assert_eq!(observed[1].status, SctStatus::InvalidSignature);
        assert_eq!(observed[1].log_description, logs[0].description);
        assert_eq!(observed[1].signature, b"bad");
    }

    #[test]
    fn valid_public_scts_become_invalid_when_future_dated() {
        let pem = include_str!("../../../oracle/harness/cert-verify/fixtures/ct-public-chain.pem");
        let certs: Vec<_> = pem.split("-----BEGIN CERTIFICATE-----").skip(1).map(|part| {
            let encoded: String = part.split("-----END CERTIFICATE-----").next().unwrap().lines().collect();
            crate::trust_data::base64(&encoded)
        }).collect();
        let logs = crate::load_trust_data().ct_logs;
        let (_, observed) = verify_scts(&logs, &certs[0], Some(&certs[1]), &[], 1_795_000_000);
        assert!(observed.iter().any(|sct| sct.status == SctStatus::Ok));
        let (_, future) = verify_scts(&logs, &certs[0], Some(&certs[1]), &[], 0);
        assert!(future.iter().any(|sct| sct.status == SctStatus::InvalidTimestamp));
    }
}
