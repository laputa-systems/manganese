use std::io;

use super::{Objects, message, protocol, wide, word};
use crate::network_role::mojo::notification;

pub(in crate::network_role) const CREATE_NETWORK_CONTEXT: u32 = 0x0fb08ebf;
const PARAMS: usize = 80;
const PARAM_BYTES: usize = 264;
const USER_AGENT: usize = 8;
const LANGUAGE: usize = 16;
const VERIFIER: usize = 128;
const REPORTER: usize = 144;
const EMPTY_LISTS: [usize; 4] = [160, 168, 176, 216];

/// Default HTTP fields for a document NetworkContext. Explicit request headers take precedence.
#[derive(Clone, Debug)]
pub struct NetworkContextHeaders {
    pub user_agent: String,
    pub accept_language: String,
}

impl Default for NetworkContextHeaders {
    fn default() -> Self {
        Self { user_agent: devtools_endpoint::launch::HEADLESS_USER_AGENT.to_owned(), accept_language: crate::ACCEPT_LANGUAGE.to_owned() }
    }
}

fn inline_params() -> [u8; PARAM_BYTES] {
    let mut data = [0; PARAM_BYTES];
    data[..4].copy_from_slice(&(PARAM_BYTES as u32).to_le_bytes());
    // Version 0 packs Brotli, Zstd and both referrer switches into the low nibble,
    // PAC quick-check into byte 25, and ACAM preflight conformance into byte 26.
    data[24] = 0x0f;
    data[25] = 1;
    data[26] = 8;
    // In Mojo a null interface handle is UINT32_MAX; a null object pointer is zero.
    for at in [28, 40, 48, 64, 68, 88, 92, 100, 108, 208, 240, 256] {
        data[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    }
    data[224..232].copy_from_slice(&(-1i64).to_le_bytes());
    data
}

fn append(bytes: &mut Vec<u8>, field: usize, object: &[u8]) {
    let pointer = PARAMS + field;
    let distance = bytes.len() - pointer;
    bytes[pointer..pointer + 8].copy_from_slice(&(distance as u64).to_le_bytes());
    bytes.extend_from_slice(object);
    bytes.resize(bytes.len().next_multiple_of(8), 0);
}

impl NetworkContextHeaders {
    pub(crate) fn values(context: Option<&Self>) -> (&str, &str) {
        context.map_or((devtools_endpoint::launch::HEADLESS_USER_AGENT, crate::ACCEPT_LANGUAGE),
            |headers| (&headers.user_agent, &headers.accept_language))
    }

    pub(super) fn validate(&self) -> io::Result<()> {
        if ![&self.user_agent, &self.accept_language].iter().all(|s| http::HeaderValue::from_bytes(s.as_bytes()).is_ok()) {
            return Err(protocol("invalid network context header value"));
        }
        Ok(())
    }

    pub(in crate::network_role) fn create_message(&self) -> io::Result<Vec<u8>> {
        self.validate()?;
        if self.user_agent.len().saturating_add(self.accept_language.len()) > services::MAX_FRAME_SIZE - 1024 {
            return Err(protocol("network context parameters exceed channel capacity"));
        }
        let mut bytes = notification(CREATE_NETWORK_CONTEXT, PARAMS);
        bytes[56..60].copy_from_slice(&24u32.to_le_bytes());
        bytes[72..80].copy_from_slice(&8u64.to_le_bytes());
        bytes.extend_from_slice(&inline_params());
        for (field, text) in [(USER_AGENT, &self.user_agent), (LANGUAGE, &self.accept_language)] {
            let size = text.len() as u32 + 8;
            let mut string = size.to_le_bytes().to_vec();
            string.extend_from_slice(&(text.len() as u32).to_le_bytes());
            string.extend_from_slice(text.as_bytes());
            append(&mut bytes, field, &string);
        }
        let mut verifier = [0; 24];
        verifier[0] = 24;
        verifier[8..12].fill(0xff);
        verifier[16..20].fill(0xff);
        append(&mut bytes, VERIFIER, &verifier);
        for field in [REPORTER].into_iter().chain(EMPTY_LISTS) {
            append(&mut bytes, field, &8u64.to_le_bytes());
        }
        Ok(bytes)
    }

    pub(super) fn decode(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() < PARAMS + PARAM_BYTES || !message(bytes, CREATE_NETWORK_CONTEXT, 0, bytes.len())
            || wide(bytes, 56) != 24 || wide(bytes, 64) != 0 || wide(bytes, 72) != 8 {
            return Err(protocol("invalid NetworkContext receiver or parameters"));
        }
        let mut inline = inline_params();
        for field in [USER_AGENT, LANGUAGE, VERIFIER, REPORTER].into_iter().chain(EMPTY_LISTS) {
            inline[field..field + 8].copy_from_slice(&bytes[PARAMS + field..PARAMS + field + 8]);
        }
        if bytes[PARAMS..PARAMS + PARAM_BYTES] != inline { return Err(protocol("unsupported NetworkContext settings")); }
        let mut objects = Objects { bytes, next: PARAMS + PARAM_BYTES };
        let headers = Self { user_agent: objects.string(PARAMS + USER_AGENT)?, accept_language: objects.string(PARAMS + LANGUAGE)? };
        let verifier = objects.structure(PARAMS + VERIFIER, 24)?;
        if wide(bytes, verifier + 8) != u64::from(u32::MAX) || word(bytes, verifier + 16) != u32::MAX
            || !objects.string(PARAMS + REPORTER)?.is_empty() {
            return Err(protocol("unsupported NetworkContext verifier or reporter"));
        }
        for field in EMPTY_LISTS {
            if objects.array(PARAMS + field, 8)?.1 != 0 { return Err(protocol("unsupported NetworkContext list")); }
        }
        if objects.next != bytes.len() { return Err(protocol("unexpected trailing NetworkContext data")); }
        headers.validate()?;
        Ok(headers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_creation_rejects_unhandled_options_and_overlapping_objects() {
        let headers = NetworkContextHeaders { user_agent: "agent".into(), accept_language: String::new() };
        let message = headers.create_message().unwrap();
        assert_eq!(NetworkContextHeaders::decode(&message).unwrap().user_agent, "agent");
        for at in [64, 72, PARAMS, PARAMS + LANGUAGE, PARAMS + 40, PARAMS + 72, PARAMS + 192, PARAMS + VERIFIER] {
            let mut changed = message.clone();
            changed[at] ^= 8;
            assert!(NetworkContextHeaders::decode(&changed).is_err(), "changed parameter {at}");
        }
        let invalid = NetworkContextHeaders { accept_language: "en\r\nx: y".into(), ..headers };
        assert!(invalid.create_message().is_err());
    }
}
