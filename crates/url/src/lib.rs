//! Chromium-compatible URL helpers and queries over the embedded public suffix list.
//!
//! ```
//! use manganese_url::{private_domain_and_registry, same_domain_or_host, RegistryPolicy};
//!
//! assert_eq!(private_domain_and_registry("www.example.com"), "example.com");
//! assert!(same_domain_or_host("a.example.co.uk", "b.example.co.uk", RegistryPolicy::IcannOnly));
//! ```

use publicsuffix::{IcannList, List, Psl};
use std::sync::OnceLock;
use url_parser::Host;

pub mod filesystem_url;

const SUFFIX_DATA: &[u8] = include_bytes!("effective_tld_names.dat");

/// Which registry sections of the public suffix list a query consults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryPolicy {
    /// Only the ICANN section, so a private suffix such as `blogspot.com` is registrable.
    IcannOnly,
    /// The ICANN and private sections, as Chromium's browser policies query them.
    IncludePrivate,
}

struct SuffixLists {
    all: List,
    icann: IcannList,
}

fn suffix_lists() -> &'static SuffixLists {
    static LISTS: OnceLock<SuffixLists> = OnceLock::new();
    LISTS.get_or_init(|| {
        let all = List::from_bytes(SUFFIX_DATA).expect("Chromium suffix list must parse");
        SuffixLists { icann: all.clone().into(), all }
    })
}

/// Whether a DNS hostname has a suffix known to the ICANN registry list.
///
/// # Panics
/// Panics if the embedded public suffix list does not parse.
pub fn has_icann_registry(host: &str) -> bool {
    suffix_lists().icann.suffix(host.as_bytes()).is_some_and(|suffix| suffix.is_known())
}

/// The registrable domain of `host` under `policy`, or `None` when `host` is an IP literal, empty, or a public suffix.
///
/// # Panics
///
/// Panics if the embedded public suffix list does not parse.
#[must_use]
pub fn registrable_domain(host: &str, policy: RegistryPolicy) -> Option<&str> {
    let ip = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    if host.is_empty() || ip.parse::<std::net::IpAddr>().is_ok() || matches!(Host::parse(host), Ok(Host::Ipv4(_) | Host::Ipv6(_))) {
        return None;
    }
    if host.ends_with("..") { return None; }
    let host = host.trim_start_matches('.');
    if host.is_empty() {
        return None;
    }
    let lists = suffix_lists();
    let domain = match policy {
        RegistryPolicy::IcannOnly => lists.icann.domain(host.as_bytes()),
        RegistryPolicy::IncludePrivate => lists.all.domain(host.as_bytes()),
    }?;
    std::str::from_utf8(domain.as_bytes()).ok()
}

/// The registrable domain of `host` under `policy`, or an empty string when it has none.
///
/// # Panics
///
/// Panics if the embedded public suffix list does not parse.
#[must_use]
pub fn domain_and_registry(host: &str, policy: RegistryPolicy) -> &str {
    registrable_domain(host, policy).unwrap_or("")
}

/// The registrable domain of `host` under [`RegistryPolicy::IncludePrivate`], or an empty string when it has none.
///
/// # Panics
///
/// Panics if the embedded public suffix list does not parse.
#[must_use]
pub fn private_domain_and_registry(host: &str) -> &str {
    domain_and_registry(host, RegistryPolicy::IncludePrivate)
}

/// Whether two hosts share a registrable domain under `policy`, falling back to the hosts themselves when one has none.
///
/// # Panics
///
/// Panics if the embedded public suffix list does not parse.
#[must_use]
pub fn same_domain_or_host(first: &str, second: &str, policy: RegistryPolicy) -> bool {
    let first = registrable_domain(first, policy).unwrap_or(first);
    let second = registrable_domain(second, policy).unwrap_or(second);
    first == second
}

#[cfg(test)]
mod tests {
    use super::{private_domain_and_registry, registrable_domain, same_domain_or_host, RegistryPolicy};

    #[test]
    fn registrable_domains_follow_chromium_suffix_data() {
        for (host, policy, expected) in [
            ("www.example.co.uk", RegistryPolicy::IcannOnly, Some("example.co.uk")),
            ("a.blogspot.com", RegistryPolicy::IncludePrivate, Some("a.blogspot.com")),
            ("a.blogspot.com", RegistryPolicy::IcannOnly, Some("blogspot.com")),
            ("a.b.ck", RegistryPolicy::IncludePrivate, Some("a.b.ck")),
            ("www.ck", RegistryPolicy::IncludePrivate, Some("www.ck")),
            ("127.0.0.1", RegistryPolicy::IncludePrivate, None),
            ("127.1", RegistryPolicy::IncludePrivate, None),
            ("[::1]", RegistryPolicy::IncludePrivate, None),
            ("..www.example.com.", RegistryPolicy::IncludePrivate, Some("example.com.")),
            ("...", RegistryPolicy::IncludePrivate, None),
        ] {
            assert_eq!(registrable_domain(host, policy), expected, "{host}");
        }
    }

    #[test]
    fn reserved_test_names_use_the_implicit_wildcard() {
        assert_eq!(private_domain_and_registry("profile.test"), "profile.test");
        assert_eq!(private_domain_and_registry("a.profile.test"), "profile.test");
        assert_eq!(private_domain_and_registry("127.0.0.1"), "");
        assert_eq!(private_domain_and_registry(""), "");
    }

    #[test]
    fn same_domain_or_host_falls_back_to_the_host() {
        assert!(same_domain_or_host("a.example.co.uk", "b.example.co.uk", RegistryPolicy::IcannOnly));
        assert!(same_domain_or_host("a.blogspot.com", "b.blogspot.com", RegistryPolicy::IcannOnly));
        assert!(!same_domain_or_host("a.blogspot.com", "b.blogspot.com", RegistryPolicy::IncludePrivate));
        assert!(same_domain_or_host("127.0.0.1", "127.0.0.1", RegistryPolicy::IncludePrivate));
        assert!(!same_domain_or_host("127.0.0.1", "127.0.0.2", RegistryPolicy::IncludePrivate));
    }
}
