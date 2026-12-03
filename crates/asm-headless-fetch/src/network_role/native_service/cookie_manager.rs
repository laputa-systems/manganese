//! Source-backed CookieManager messages for the isolated network-owned jar prototype.

use std::io;

use profile_cookies::{CanonicalCookie, SourceType};

use super::super::mojo::{Reply, array, field, message, object, string, wide};
use super::protocol;

pub(in crate::network_role) const GET_COOKIE_MANAGER: u32 = 0x668d_49f1;
const GET_ALL_COOKIES: u32 = 0x7e86_ea8a;

pub(super) fn bind_request(bytes: &[u8]) -> bool {
    message(bytes, GET_COOKIE_MANAGER, 0, 72) && wide(bytes, 56) == 16 && wide(bytes, 64) == 0
}

pub(super) fn all_cookies_reply(route: u64, sequence: u64, bytes: &[u8], cookies: &[CanonicalCookie]) -> io::Result<Reply> {
    if !message(bytes, GET_ALL_COOKIES, 1, 64) || wide(bytes, 56) != 8 {
        return Err(protocol("unsupported CookieManager request"));
    }
    if cookies.len() > (services::MAX_FRAME_SIZE - 80) / 8 { return Err(protocol("CookieManager reply exceeds channel capacity")); }
    let mut reply = Reply::new(route, sequence, bytes, 72);
    field(&mut reply.payload, 56, 16);
    let entries = array(&mut reply.payload, 64, cookies.len(), 8);
    for (index, cookie) in cookies.iter().enumerate() {
        encode_cookie(&mut reply.payload, entries + index * 8, cookie)?;
        if reply.payload.len() > services::MAX_FRAME_SIZE { return Err(protocol("CookieManager reply exceeds channel capacity")); }
    }
    Ok(reply)
}

pub(super) fn encode_cookie(payload: &mut Vec<u8>, pointer: usize, cookie: &CanonicalCookie) -> io::Result<()> {
        let at = object(payload, pointer, 104);
        for (offset, value) in [(8, &cookie.name), (16, &cookie.value), (24, &cookie.domain), (32, &cookie.path)] {
            string(payload, at + offset, value.as_bytes());
        }
        for (offset, value) in [(40, cookie.creation), (48, cookie.expiry), (56, cookie.last_access), (64, cookie.last_update)] {
            let time = object(payload, at + offset, 16);
            field(payload, time + 8, value.windows_epoch_micros() as u64);
        }
        payload[at + 72] = u8::from(cookie.secure) | (u8::from(cookie.http_only) << 1);
        payload[at + 76..at + 80].copy_from_slice(&(cookie.same_site.to_db() as i32).to_le_bytes());
        payload[at + 80..at + 84].copy_from_slice(&(cookie.priority.to_db() as i32).to_le_bytes());
        payload[at + 84..at + 88].copy_from_slice(&(cookie.source_scheme.to_db() as i32).to_le_bytes());
        if let Some(partition) = &cookie.partition_key {
            let parsed = url::Url::parse(&partition.top_level_site).map_err(|_| protocol("invalid cookie partition site"))?;
            let origin = net_policy::site::Origin::of(&parsed);
            let site = net_policy::site::SchemefulSite::of(&origin).ok_or_else(|| protocol("invalid cookie partition origin"))?;
            let key = object(payload, at + 88, 32);
            payload[key + 24..key + 28].copy_from_slice(&i32::from(partition.has_cross_site_ancestor).to_le_bytes());
            let schemeful = object(payload, key + 8, 16);
            let origin = object(payload, schemeful + 8, 40);
            string(payload, origin + 8, site.scheme().as_bytes());
            string(payload, origin + 16, site.host().as_bytes());
            field(payload, origin + 24, u64::from(net_policy::site::default_port(site.scheme())));
        }
        payload[at + 96..at + 100].copy_from_slice(&cookie.source_port.to_le_bytes());
        let source: i32 = match cookie.source_type { SourceType::Http => 0, SourceType::Script => 1, SourceType::Other => 2 };
        payload[at + 100..at + 104].copy_from_slice(&source.to_le_bytes());
        Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_context_never_selects_two_cookie_owners() {
        let mut owner = super::super::super::WorkerCookies::default();
        owner.browser_owned().unwrap();
        assert!(owner.activate().is_err());
        let mut owner = super::super::super::WorkerCookies::default();
        owner.activate().unwrap();
        assert!(owner.browser_owned().is_err());
    }

    #[test]
    fn canonical_cookie_encoding_matches_pinned_chromium() {
        use profile_cookies::{CanonicalCookie, ChromeTime, PartitionKey, Priority, SameSite, SourceScheme, SourceType};
        for (variable, partition_key) in [
            ("MANGANESE_CANONICAL_COOKIE_REFERENCE", None),
            ("MANGANESE_PARTITIONED_COOKIE_REFERENCE", Some(PartitionKey { top_level_site: "https://example.test".into(), has_cross_site_ancestor: true })),
        ] {
            let Some(path) = std::env::var_os(variable) else { continue; };
            let reference = std::fs::read(path).unwrap();
            let update = 64 + super::wide(&reference, 64) as usize;
            let cookie = CanonicalCookie {
                name: "sample".into(), value: "value".into(), domain: "example.test".into(), path: "/".into(),
                creation: ChromeTime::from_windows_epoch_micros(13_300_000_000_000_000),
                expiry: ChromeTime::from_windows_epoch_micros(0),
                last_access: ChromeTime::from_windows_epoch_micros(13_300_000_000_000_000),
                last_update: ChromeTime::from_windows_epoch_micros(super::wide(&reference, update + 8) as i64),
                secure: true, http_only: true, same_site: SameSite::Lax, priority: Priority::Medium,
                partition_key, source_scheme: SourceScheme::Secure, source_port: 443, source_type: SourceType::Http,
            };
            let mut request = super::super::super::mojo::notification(super::GET_ALL_COOKIES, 64);
            request[16..20].copy_from_slice(&1u32.to_le_bytes());
            super::field(&mut request, 56, 8);
            let reply = super::all_cookies_reply(1, 0, &request, &[cookie]).unwrap();
            let array = 64 + super::wide(&reply.payload, 64) as usize;
            let pointer = array + 8;
            let root = pointer + super::wide(&reply.payload, pointer) as usize;
            assert_eq!(&reply.payload[root..], reference);
        }
    }
}
