use std::io::{self, Read};

use crate::network_role::mojo::{message, notification, wide};
use super::{Route, protocol};

pub(in crate::network_role) const CREATE_FACTORY: u32 = 0x6e5bda1c;
pub(in crate::network_role) const CLONE: u32 = 0x73a2c0de;

#[derive(Debug)]
pub(super) struct BrowserFactory {
    pub(super) receivers: Vec<Route>,
    _opaque_site: [u8; 16],
}

fn field(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn object(bytes: &mut Vec<u8>, pointer: usize, size: usize) -> usize {
    let start = bytes.len();
    field(bytes, pointer, (start - pointer) as u64);
    bytes.resize(start + size, 0);
    field(bytes, start, size as u64);
    start
}

fn browser_parameters(mut bytes: Vec<u8>, opaque_site: [u8; 16]) -> Vec<u8> {
    field(&mut bytes, 56, 24);
    let params = object(&mut bytes, 72, 200);
    field(&mut bytes, params + 8, 16);
    object(&mut bytes, params + 16, 8);
    // Browser process, trusted factory, automatic isolation assignment, no isolated-world override.
    bytes[params + 32] = 0xa2;
    bytes[params + 36] = 1;
    bytes[params + 152] = 1;
    for remote in [48, 88, 96, 104, 112, 120, 128, 136, 144] {
        field(&mut bytes, params + remote, u64::from(u32::MAX));
    }
    let isolation = object(&mut bytes, params + 56, 56);
    field(&mut bytes, isolation + 8, 2);
    let cookies = object(&mut bytes, isolation + 40, 24);
    let site = object(&mut bytes, cookies + 8, 16);
    let origin = object(&mut bytes, site + 8, 40);
    object(&mut bytes, origin + 8, 8);
    object(&mut bytes, origin + 16, 8);
    let nonce = object(&mut bytes, origin + 32, 24);
    bytes[nonce + 8..nonce + 24].copy_from_slice(&opaque_site);
    object(&mut bytes, params + 160, 8);
    object(&mut bytes, params + 168, 16);
    object(&mut bytes, params + 176, 16);
    bytes
}

pub(in crate::network_role) fn create_message() -> io::Result<Vec<u8>> {
    let mut token = [0; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut token)?;
    if token == [0; 16] { return Err(protocol("invalid opaque site nonce")); }
    Ok(browser_parameters(notification(CREATE_FACTORY, 80), token))
}

fn opaque_site(bytes: &[u8]) -> io::Result<[u8; 16]> {
    if !message(bytes, CREATE_FACTORY, 0, 504) { return Err(protocol("invalid browser factory message")); }
    let token: [u8; 16] = bytes[448..464].try_into().unwrap();
    if token == [0; 16] || bytes[56..] != browser_parameters(vec![0; 80], token)[56..] {
        return Err(protocol("unsupported browser factory isolation or permissions"));
    }
    Ok(token)
}

impl BrowserFactory {
    pub(super) fn bind(bytes: &[u8], receiver: Route) -> io::Result<Self> {
        let token = opaque_site(bytes)?;
        Ok(Self { receivers: vec![receiver], _opaque_site: token })
    }
}

pub(in crate::network_role) fn clone_message() -> Vec<u8> {
    let mut bytes = notification(CLONE, 72);
    field(&mut bytes, 56, 16);
    bytes
}

pub(super) fn clones(bytes: &[u8]) -> bool {
    message(bytes, CLONE, 0, 72) && wide(bytes, 56) == 16 && wide(bytes, 64) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_factory_retains_hydrogen_settings_without_optional_observer_or_restrictions_id() {
        let frozen = include_bytes!("../../../../services/tests/data/hydrogen-browser-factory.bin");
        let token = frozen[448..464].try_into().unwrap();
        let candidate = browser_parameters(notification(CREATE_FACTORY, 80), token);
        let mut reference = frozen[..504].to_vec();
        field(&mut reference, 208, u64::from(u32::MAX));
        field(&mut reference, 264, 0);
        assert_eq!(&candidate[..20], &reference[..20]);
        assert_eq!(&candidate[24..], &reference[24..]);
        assert_eq!(opaque_site(&candidate).unwrap(), token);
        for field in [64, 92, 112, 208, 264, 416] {
            let mut changed = candidate.clone();
            changed[field] ^= 8;
            assert!(opaque_site(&changed).is_err(), "accepted altered factory field {field}");
        }
    }
}
