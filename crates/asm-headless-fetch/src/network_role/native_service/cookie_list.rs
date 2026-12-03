//! Isolated Chromium 156 CookieManager GetCookieList request encoding.
//!
//! The generated-header layout check is in `oracle/harness/cookie-manager`.
//! This module is not yet connected to the worker's native dispatcher.

use std::io;
use profile_cookies::PartitionKey;

use super::super::mojo::{array, field, message, notification, object, string, wide, word};
use super::protocol;

// Chromium 156's scrambled message ordinal, generated from chrome/VERSION,
// CookieManager and method index 3. GetAllCookies (index 1) is 0x7e86ea8a.
pub(super) const GET_COOKIE_LIST: u32 = 0x5361_5539;
const MAX_URL_CHARS: usize = 2 * 1024 * 1024;

#[derive(Clone)]
pub(in crate::network_role) struct Query {
    pub url: url::Url,
    pub options: cookies::CookieOptions,
    pub partitions: cookies::PartitionCollection,
}

fn text(bytes: &[u8], objects: &mut super::Objects<'_>, pointer: usize) -> io::Result<String> {
    let (start, count) = objects.array(pointer, 1)?;
    let value = std::str::from_utf8(&bytes[start..start + count]).map_err(|_| protocol("invalid cookie query string"))?;
    Ok(value.to_owned())
}

pub(super) fn decode(bytes: &[u8]) -> io::Result<Query> {
    if bytes.len() < 88 || !message(bytes, GET_COOKIE_LIST, 1, bytes.len()) || wide(bytes, 56) != 32 {
        return Err(protocol("invalid GetCookieList request"));
    }
    let mut objects = super::Objects { bytes, next: 88 };
    let url = objects.structure(64, 16)?;
    let url = text(bytes, &mut objects, url + 8)?;
    if url.len() > MAX_URL_CHARS { return Err(protocol("cookie query URL too long")); }
    let url = url::Url::parse(&url).map_err(|_| protocol("invalid cookie query URL"))?;
    let options = objects.structure(72, 24)?;
    let flags = bytes[options + 8];
    if flags & !7 != 0 { return Err(protocol("invalid cookie query options")); }
    let context = objects.structure(options + 16, 32)?;
    let normal = word(bytes, context + 8);
    let schemeful = word(bytes, context + 12);
    if normal > 3 || schemeful > normal { return Err(protocol("invalid cookie query context")); }
    for pointer in [context + 16, context + 24] {
        let metadata = objects.structure(pointer, 16)?;
        if wide(bytes, metadata + 8) != 0 { return Err(protocol("unsupported cookie query context metadata")); }
    }
    let collection = objects.structure(80, 24)?;
    if bytes[collection + 8] > 1 { return Err(protocol("invalid cookie partition collection")); }
    let all = bytes[collection + 8] != 0;
    let (keys, count) = objects.array(collection + 16, 8)?;
    if count > 1 || (all && count != 0) { return Err(protocol("unsupported cookie partition collection")); }
    let partitions = if all { cookies::PartitionCollection::All } else if count == 0 { cookies::PartitionCollection::Empty } else {
        let key = objects.structure(keys, 32)?;
        if wide(bytes, key + 16) != 0 || word(bytes, key + 24) > 1 { return Err(protocol("unsupported cookie partition key")); }
        let site = objects.structure(key + 8, 16)?;
        let origin = objects.structure(site + 8, 40)?;
        let scheme = text(bytes, &mut objects, origin + 8)?;
        let host = text(bytes, &mut objects, origin + 16)?;
        if wide(bytes, origin + 24) != u64::from(net_policy::site::default_port(&scheme)) || wide(bytes, origin + 32) != 0 {
            return Err(protocol("invalid cookie partition origin"));
        }
        let top_level_site = format!("{scheme}://{host}");
        let parsed = url::Url::parse(&top_level_site).map_err(|_| protocol("invalid cookie partition site"))?;
        let canonical = net_policy::site::SchemefulSite::of_url(&parsed).ok_or_else(|| protocol("invalid cookie partition origin"))?;
        if canonical.scheme() != scheme || canonical.host() != host { return Err(protocol("noncanonical cookie partition site")); }
        cookies::PartitionCollection::One(Some(PartitionKey { top_level_site, has_cross_site_ancestor: word(bytes, key + 24) != 0 }))
    };
    if objects.next != bytes.len() { return Err(protocol("trailing cookie query data")); }
    Ok(Query { url, options: cookies::CookieOptions { exclude_httponly: flags & 1 != 0,
        update_access_time: flags & 2 != 0, return_excluded_cookies: flags & 4 != 0,
        context: cookies::ContextType::from_numeric(schemeful as u8) }, partitions })
}

pub(in crate::network_role) fn reply(route: u64, sequence: u64, request: &[u8], list: &cookies::CookieList) -> io::Result<super::super::mojo::Reply> {
    let mut reply = super::super::mojo::Reply::new(route, sequence, request, 80);
    field(&mut reply.payload, 56, 24);
    for (pointer, entries) in [(64, &list.0), (72, &list.1)] {
        if entries.len() > (services::MAX_FRAME_SIZE - 80) / 8 { return Err(protocol("cookie list exceeds channel capacity")); }
        let slots = array(&mut reply.payload, pointer, entries.len(), 8);
        for (index, (cookie, access)) in entries.iter().enumerate() {
            let entry = object(&mut reply.payload, slots + index * 8, 24);
            super::cookie_manager::encode_cookie(&mut reply.payload, entry + 8, cookie)?;
            let result = object(&mut reply.payload, entry + 16, 32);
            reply.payload[result + 8..result + 12].copy_from_slice(&access.effective_same_site.numeric().to_le_bytes());
            reply.payload[result + 12..result + 16].copy_from_slice(&access.access_semantics.numeric().to_le_bytes());
            // The current jar has no scope delegate and reports unknown semantics.
            reply.payload[result + 16..result + 20].copy_from_slice(&(-1i32).to_le_bytes());
            reply.payload[result + 20] = u8::from(access.allowed_to_access_secure_cookies);
            let status = object(&mut reply.payload, result + 24, 32);
            let (exclusions, warnings) = access.status.reason_bits();
            let exclusion = object(&mut reply.payload, status + 8, 16);
            field(&mut reply.payload, exclusion + 8, exclusions);
            let warning = object(&mut reply.payload, status + 16, 16);
            field(&mut reply.payload, warning + 8, warnings);
            if reply.payload.len() > services::MAX_FRAME_SIZE { return Err(protocol("cookie list exceeds channel capacity")); }
        }
    }
    Ok(reply)
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(in crate::network_role) enum SameSiteContext { CrossSite, LaxMethodUnsafe, Lax, Strict }

#[cfg(test)]
impl SameSiteContext {
    const fn value(self) -> i32 {
        match self { Self::CrossSite => 0, Self::LaxMethodUnsafe => 1, Self::Lax => 2, Self::Strict => 3 }
    }
}

#[cfg(test)]
pub(in crate::network_role) struct CookieListOptions {
    pub(in crate::network_role) exclude_http_only: bool,
    pub(in crate::network_role) update_access_time: bool,
    pub(in crate::network_role) return_excluded: bool,
    pub(in crate::network_role) context: SameSiteContext,
    pub(in crate::network_role) schemeful_context: SameSiteContext,
}

/// Encodes a single request with no partition key or one explicit partition key.
/// This supports no nonce or all-partitions collection.
#[cfg(test)]
pub(in crate::network_role) fn request(url: &str, options: &CookieListOptions, partition: Option<&PartitionKey>, request_id: u64) -> io::Result<Vec<u8>> {
    if url.len() > MAX_URL_CHARS || url::Url::parse(url).is_err() { return Err(protocol("invalid CookieManager URL")); }
    let mut bytes = notification(GET_COOKIE_LIST, 88);
    bytes[16..20].copy_from_slice(&1u32.to_le_bytes());
    field(&mut bytes, 24, request_id);
    field(&mut bytes, 56, 32);
    let url_object = object(&mut bytes, 64, 16);
    string(&mut bytes, url_object + 8, url.as_bytes());
    let opts = object(&mut bytes, 72, 24);
    bytes[opts + 8] = u8::from(options.exclude_http_only) | (u8::from(options.update_access_time) << 1)
        | (u8::from(options.return_excluded) << 2);
    let context = object(&mut bytes, opts + 16, 32);
    bytes[context + 8..context + 12].copy_from_slice(&options.context.value().to_le_bytes());
    bytes[context + 12..context + 16].copy_from_slice(&options.schemeful_context.value().to_le_bytes());
    object(&mut bytes, context + 16, 16);
    object(&mut bytes, context + 24, 16);
    let collection = object(&mut bytes, 80, 24);
    let keys = array(&mut bytes, collection + 16, usize::from(partition.is_some()), 8);
    if let Some(partition) = partition {
        let parsed = url::Url::parse(&partition.top_level_site).map_err(|_| protocol("invalid cookie partition site"))?;
        let origin = net_policy::site::Origin::of(&parsed);
        let site = net_policy::site::SchemefulSite::of(&origin).ok_or_else(|| protocol("invalid cookie partition origin"))?;
        if parsed.origin().ascii_serialization() != partition.top_level_site
            || parsed.host_str() != Some(site.host()) || parsed.scheme() != site.scheme()
        { return Err(protocol("noncanonical cookie partition site")); }
        let key = object(&mut bytes, keys, 32);
        bytes[key + 24..key + 28].copy_from_slice(&i32::from(partition.has_cross_site_ancestor).to_le_bytes());
        let schemeful = object(&mut bytes, key + 8, 16);
        let origin = object(&mut bytes, schemeful + 8, 40);
        string(&mut bytes, origin + 8, site.scheme().as_bytes());
        string(&mut bytes, origin + 16, site.host().as_bytes());
        field(&mut bytes, origin + 24, u64::from(net_policy::site::default_port(site.scheme())));
    }
    if bytes.len() > services::MAX_FRAME_SIZE { return Err(protocol("CookieManager request exceeds channel capacity")); }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_role::mojo::{wide, word};

    fn pointed(bytes: &[u8], field: usize) -> usize { field + wide(bytes, field) as usize }

    #[test]
    fn request_matches_pinned_chromium_proxy() {
        let reference = match std::env::var_os("MANGANESE_COOKIE_LIST_REFERENCE") {
            Some(path) => std::fs::read(path).unwrap(),
            None => include_bytes!("../../../../../oracle/harness/cookie-manager/fixtures/get-cookie-list.mojo").to_vec(),
        };
        let options = CookieListOptions { exclude_http_only: false, update_access_time: true, return_excluded: true,
            context: SameSiteContext::Lax, schemeful_context: SameSiteContext::CrossSite };
        let partition = PartitionKey { top_level_site: "https://example.test".into(), has_cross_site_ancestor: true };
        let actual = request("https://example.test/path", &options, Some(&partition), 0).unwrap();
        assert_eq!(actual.len(), reference.len());
        // Chromium chooses a trace nonce and occasionally samples a creation timestamp.
        assert_eq!(actual[..20], reference[..20]);
        assert_eq!(actual[24..48], reference[24..48]);
        assert_eq!(actual[56..], reference[56..]);
    }

    #[test]
    fn reply_matches_pinned_chromium_serializer() {
        use profile_cookies::{CanonicalCookie, ChromeTime, Priority, SameSite, SourceScheme, SourceType};
        let mut reference = include_bytes!("fixtures/cookie_list_reply.bin").to_vec();
        let entries = pointed(&reference, 64);
        let entry = pointed(&reference, entries + 8);
        let at = pointed(&reference, entry + 8);
        let updated = pointed(&reference, at + 64);
        let cookie = CanonicalCookie { name: "sample".into(), value: "value".into(), domain: "example.test".into(), path: "/".into(),
            creation: ChromeTime::from_windows_epoch_micros(13_300_000_000_000_000), expiry: ChromeTime::from_windows_epoch_micros(0),
            last_access: ChromeTime::from_windows_epoch_micros(13_300_000_000_000_000),
            last_update: ChromeTime::from_windows_epoch_micros(wide(&reference, updated + 8) as i64), secure: true, http_only: true,
            same_site: SameSite::Lax, priority: Priority::Medium, partition_key: None, source_scheme: SourceScheme::Secure,
            source_port: 443, source_type: SourceType::Http };
        let access = cookies::AccessResult { effective_same_site: cookies::EffectiveSameSite::LaxMode,
            status: cookies::InclusionStatus::default(), access_semantics: cookies::AccessSemantics::Unknown,
            allowed_to_access_secure_cookies: true };
        let options = CookieListOptions { exclude_http_only: false, update_access_time: true, return_excluded: true,
            context: SameSiteContext::Lax, schemeful_context: SameSiteContext::CrossSite };
        let request = request("https://example.test/path", &options, None, 17).unwrap();
        let mut actual = reply(1, 0, &request, &(vec![(cookie, access)], Vec::new())).unwrap().payload;
        actual[20..24].fill(0);
        reference[20..24].fill(0);
        actual[48..56].fill(0);
        reference[48..56].fill(0);
        assert_eq!(actual, reference);
    }

    #[test]
    fn pinned_request_layout_includes_explicit_options_and_partition() {
        let options = CookieListOptions { exclude_http_only: false, update_access_time: true, return_excluded: true,
            context: SameSiteContext::Lax, schemeful_context: SameSiteContext::CrossSite };
        let partition = PartitionKey { top_level_site: "https://example.test".into(), has_cross_site_ancestor: true };
        let bytes = request("https://example.test/path", &options, Some(&partition), 42).unwrap();
        let decoded = decode(&bytes).unwrap();
        assert_eq!(decoded.url.as_str(), "https://example.test/path");
        assert_eq!(decoded.options.context, cookies::ContextType::CrossSite);
        assert!(decoded.options.update_access_time && decoded.options.return_excluded_cookies);
        assert_eq!(decoded.partitions, cookies::PartitionCollection::One(Some(partition)));
        assert_eq!((word(&bytes, 12), word(&bytes, 16), wide(&bytes, 24), wide(&bytes, 56)), (GET_COOKIE_LIST, 1, 42, 32));
        let url = pointed(&bytes, 64);
        assert_eq!(wide(&bytes, url), 16);
        let opts = pointed(&bytes, 72);
        assert_eq!((wide(&bytes, opts), bytes[opts + 8]), (24, 6));
        let context = pointed(&bytes, opts + 16);
        assert_eq!((wide(&bytes, context), word(&bytes, context + 8), word(&bytes, context + 12)), (32, 2, 0));
        assert_eq!(wide(&bytes, pointed(&bytes, context + 16)), 16);
        assert_eq!(wide(&bytes, pointed(&bytes, context + 24)), 16);
        let collection = pointed(&bytes, 80);
        assert_eq!(wide(&bytes, collection), 24);
        let keys = pointed(&bytes, collection + 16);
        assert_eq!((word(&bytes, keys), word(&bytes, keys + 4)), (16, 1));
        let key = pointed(&bytes, keys + 8);
        assert_eq!((wide(&bytes, key), word(&bytes, key + 24)), (32, 1));
    }

    #[test]
    fn empty_partition_collection_and_bad_partition_are_distinct() {
        let options = CookieListOptions { exclude_http_only: true, update_access_time: false, return_excluded: false,
            context: SameSiteContext::Strict, schemeful_context: SameSiteContext::LaxMethodUnsafe };
        let bytes = request("http://example.test/", &options, None, 1).unwrap();
        assert_eq!(decode(&bytes).unwrap().partitions, cookies::PartitionCollection::Empty);
        let collection = pointed(&bytes, 80);
        let keys = pointed(&bytes, collection + 16);
        assert_eq!((word(&bytes, keys), word(&bytes, keys + 4)), (8, 0));
        let bad = PartitionKey { top_level_site: "https://sub.example.test/path".into(), has_cross_site_ancestor: false };
        assert!(request("https://example.test/", &options, Some(&bad), 1).is_err());
        let mut malformed = bytes;
        malformed[64..72].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(decode(&malformed).is_err());
    }
}
