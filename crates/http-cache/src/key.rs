//! Cache keys for `net::HttpCache`.
//!
//! Chromium's key is `credential/upload/[isolation]url`, where the URL is
//! `HttpUtil::SpecForRequest`, so the reference, username and password are
//! dropped. The box uses an empty isolation prefix. The browser assembly
//! supplies its top-level navigation partition when it opens persisted entries.
//! Upload identifiers are nonzero only for caller-supplied upload streams.

use http1::request_url::RequestUrl;

/// The URL form a cache key uses: scheme, authority without userinfo, and the
/// request path without its reference.
pub fn spec_for_request(spec: &str) -> Option<String> {
    let url = RequestUrl::parse(spec).ok()?;
    let scheme = match url.scheme() {
        http1::request_url::Scheme::Http => "http",
        http1::request_url::Scheme::Https => "https",
    };
    let path = url.path_for_request();
    Some(format!("{scheme}://{}{path}", url.host_and_optional_port()))
}

/// `HttpCache::GenerateCacheKey` with split caching disabled.
pub fn cache_key(spec: &str, load_flags: i32) -> Option<String> {
    let url = spec_for_request(spec)?;
    let credential = if load_flags & crate::cache::load_flags::DO_NOT_SAVE_COOKIES != 0 { "0/" } else { "1/" };
    Some(format!("{credential}0/{url}"))
}

/// `HttpCache::GetResourceURLFromHttpCacheKey`.
pub fn resource_url(key: &str) -> Option<&str> {
    let mut rest = key;
    rest = rest.get(rest.find('/')? + 1..)?;
    rest = rest.get(rest.find('/')? + 1..)?;
    Some(rest)
}
