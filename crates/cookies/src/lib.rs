//! Chromium canonical cookie and CookieMonster semantics: the MGB1 peer protocol and an HTTP client jar.

mod client;
mod cookie;
mod jar;
mod parsed;
mod session;
mod status;
mod store;

#[doc(inline)]
pub use client::CookieJar;
#[doc(inline)]
pub use session::Session;

#[cfg(test)]
mod tests {
    use profile_cookies::{SourceScheme, SourceType};
    use url_parser::Url;

    use crate::cookie::{create, is_canonical_public, WINDOWS_TO_UNIX_EPOCH_MICROS};

    fn epoch() -> i64 {
        WINDOWS_TO_UNIX_EPOCH_MICROS
    }

    #[test]
    fn a_plain_cookie_is_host_only_with_the_request_path() {
        let url = Url::parse("https://a.example.com/dir/page").unwrap();
        let result = create(&url, "a=1", epoch(), None, SourceType::Http);
        let cookie = result.cookie.expect("the cookie is canonical");
        assert_eq!(cookie.name, "a");
        assert_eq!(cookie.value, "1");
        assert_eq!(cookie.domain, "a.example.com");
        assert_eq!(cookie.path, "/dir");
        assert_eq!(cookie.source_scheme, SourceScheme::Secure);
        assert!(is_canonical_public(&cookie));
    }

    #[test]
    fn a_domain_attribute_makes_a_domain_cookie() {
        let url = Url::parse("https://a.example.com/").unwrap();
        let cookie = create(&url, "a=1; Domain=example.com", epoch(), None, SourceType::Http).cookie.unwrap();
        assert_eq!(cookie.domain, ".example.com");
        assert_eq!(cookie.path, "/");
    }

    #[test]
    fn max_age_sets_expiry_from_the_creation_time() {
        let url = Url::parse("https://a.example.com/").unwrap();
        let cookie = create(&url, "a=1; Max-Age=1", epoch(), None, SourceType::Http).cookie.unwrap();
        assert_eq!(cookie.expiry.windows_epoch_micros(), epoch() + 1_000_000);
    }

    #[test]
    fn a_host_prefix_requires_a_secure_root_path() {
        let url = Url::parse("https://a.example.com/x").unwrap();
        let rejected = create(&url, "__Host-a=1; Secure", epoch(), None, SourceType::Http);
        assert!(rejected.cookie.is_none());
        let accepted = create(&url, "__Host-a=1; Secure; Path=/", epoch(), None, SourceType::Http);
        assert!(accepted.cookie.is_some());
    }
}
