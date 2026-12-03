//! Isolated Chromium 156 CookieManager GetCookieList request encoding.
//!
//! The generated-header layout check is in `oracle/harness/cookie-manager`.
//! This module is not yet connected to the worker's native dispatcher.

use std::io;
use profile_cookies::PartitionKey;

use super::super::mojo::{array, field, notification, object, string};
use super::protocol;

// Chromium 156's scrambled message ordinal, generated from chrome/VERSION,
// CookieManager and method index 3. GetAllCookies (index 1) is 0x7e86ea8a.
const GET_COOKIE_LIST: u32 = 0x5361_5539;
const MAX_URL_CHARS: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) enum SameSiteContext { CrossSite, LaxMethodUnsafe, Lax, Strict }

impl SameSiteContext {
    const fn value(self) -> i32 {
        match self { Self::CrossSite => 0, Self::LaxMethodUnsafe => 1, Self::Lax => 2, Self::Strict => 3 }
    }
}

pub(super) struct CookieListOptions {
    pub(super) exclude_http_only: bool,
    pub(super) update_access_time: bool,
    pub(super) return_excluded: bool,
    pub(super) context: SameSiteContext,
    pub(super) schemeful_context: SameSiteContext,
}

/// Encodes a single request with no partition key or one explicit partition key.
/// This supports no nonce or all-partitions collection.
pub(super) fn request(url: &str, options: &CookieListOptions, partition: Option<&PartitionKey>, request_id: u64) -> io::Result<Vec<u8>> {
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
        // Chromium chooses a per-process trace nonce and occasionally samples a creation timestamp.
        assert_eq!(actual[..20], reference[..20]);
        assert_eq!(actual[24..48], reference[24..48]);
        assert_eq!(actual[56..], reference[56..]);
    }

    #[test]
    fn pinned_request_layout_includes_explicit_options_and_partition() {
        let options = CookieListOptions { exclude_http_only: false, update_access_time: true, return_excluded: true,
            context: SameSiteContext::Lax, schemeful_context: SameSiteContext::CrossSite };
        let partition = PartitionKey { top_level_site: "https://example.test".into(), has_cross_site_ancestor: true };
        let bytes = request("https://example.test/path", &options, Some(&partition), 42).unwrap();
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
        let collection = pointed(&bytes, 80);
        let keys = pointed(&bytes, collection + 16);
        assert_eq!((word(&bytes, keys), word(&bytes, keys + 4)), (8, 0));
        let bad = PartitionKey { top_level_site: "https://sub.example.test/path".into(), has_cross_site_ancestor: false };
        assert!(request("https://example.test/", &options, Some(&bad), 1).is_err());
    }
}
