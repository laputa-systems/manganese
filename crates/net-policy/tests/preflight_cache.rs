use std::time::Duration;
use net_policy::cors::{CredentialsMode, InitiatorOrigin, NonWildcardHeaders, PreflightCache, PreflightRequest};
use url_parser::Url;

fn origin() -> InitiatorOrigin { InitiatorOrigin::from_url(&Url::parse("https://example.com/").unwrap()) }
fn request<'a>(method: &'a str, headers: &'a [&'a str], policy: NonWildcardHeaders) -> PreflightRequest<'a> {
    PreflightRequest { method, unsafe_header_names: headers, non_wildcard_headers: policy }
}
fn seconds(n: u64) -> Duration { Duration::from_secs(n) }

#[test]
fn expiration_and_invalid_responses() {
    let mut cache = PreflightCache::new();
    let headers = [("access-control-allow-origin", "*"), ("access-control-allow-methods", "DELETE")];
    let req = || request("DELETE", &[], NonWildcardHeaders::ChromiumDefault);
    assert!(cache.insert(&origin(), "https://target/", 1, CredentialsMode::Omit, req(), 403, &headers, seconds(0)).is_err());
    assert!(!cache.allows(&origin(), "https://target/", &1, CredentialsMode::Omit, req(), seconds(0)));
    cache.insert(&origin(), "https://target/", 1, CredentialsMode::Omit, req(), 204, &headers, seconds(0)).unwrap();
    assert!(cache.allows(&origin(), "https://target/", &1, CredentialsMode::Omit, req(), seconds(4)));
    assert!(!cache.allows(&origin(), "https://target/", &1, CredentialsMode::Omit, req(), seconds(5)));
    for (age, expires) in [("-1", 0), ("bogus", 5), ("7201", 7200), ("3", 3)] {
        let headers = [("access-control-allow-origin", "*"), ("access-control-allow-methods", "DELETE"), ("access-control-max-age", age)];
        cache.insert(&origin(), "https://target/", 1, CredentialsMode::Omit, req(), 204, &headers, seconds(0)).unwrap();
        if expires > 0 { assert!(cache.allows(&origin(), "https://target/", &1, CredentialsMode::Omit, req(), seconds(expires - 1))); }
        assert!(!cache.allows(&origin(), "https://target/", &1, CredentialsMode::Omit, req(), seconds(expires)));
    }
}

#[test]
fn reuse_credentials_wildcards_and_partitions() {
    let mut cache = PreflightCache::new();
    let headers = [("access-control-allow-origin", "*"), ("access-control-allow-methods", "PATCH, DELETE, *"), ("access-control-allow-headers", "x-a, x-b, *")];
    cache.insert(&origin(), "https://target/", "one", CredentialsMode::Omit, request("PATCH", &["x-a", "x-b"], NonWildcardHeaders::ChromiumDefault), 200, &headers, seconds(0)).unwrap();
    assert!(!cache.allows(&origin(), "https://target/", &"two", CredentialsMode::Omit, request("DELETE", &["x-a"], NonWildcardHeaders::ChromiumDefault), seconds(1)));
    assert!(cache.allows(&origin(), "https://target/", &"one", CredentialsMode::Omit, request("DELETE", &["x-a"], NonWildcardHeaders::ChromiumDefault), seconds(1)));
    assert!(!cache.allows(&origin(), "https://target/", &"one", CredentialsMode::Omit, request("DELETE", &["authorization"], NonWildcardHeaders::ChromiumDefault), seconds(1)));
    cache.insert(&origin(), "https://target/", "one", CredentialsMode::Omit, request("PATCH", &[], NonWildcardHeaders::ChromiumDefault), 200, &headers, seconds(0)).unwrap();
    assert!(!cache.allows(&origin(), "https://target/", &"one", CredentialsMode::Include, request("PATCH", &[], NonWildcardHeaders::Enforced), seconds(1)));
    let credentialed = [("access-control-allow-origin", "https://example.com"), ("access-control-allow-credentials", "true"), ("access-control-allow-methods", "PATCH, *"), ("access-control-allow-headers", "x-a, *")];
    cache.insert(&origin(), "https://target/", "one", CredentialsMode::Include, request("PATCH", &["x-a"], NonWildcardHeaders::Enforced), 200, &credentialed, seconds(0)).unwrap();
    assert!(cache.allows(&origin(), "https://target/", &"one", CredentialsMode::Omit, request("PATCH", &["x-a"], NonWildcardHeaders::Enforced), seconds(1)));
    assert!(!cache.allows(&origin(), "https://target/", &"one", CredentialsMode::Omit, request("DELETE", &[], NonWildcardHeaders::Enforced), seconds(1)));
}

#[test]
fn bounded_entries_and_url_length() {
    let mut cache = PreflightCache::new();
    let headers = [("access-control-allow-origin", "*"), ("access-control-allow-methods", "DELETE")];
    let req = || request("DELETE", &[], NonWildcardHeaders::Enforced);
    cache.insert(&origin(), &"a".repeat(1024), 0, CredentialsMode::Omit, req(), 200, &headers, seconds(0)).unwrap();
    assert!(!cache.allows(&origin(), &"a".repeat(1024), &0, CredentialsMode::Omit, req(), seconds(0)));
    for i in 0..1025 { cache.insert(&origin(), &format!("https://target/{i}"), 0, CredentialsMode::Omit, req(), 200, &headers, seconds(0)).unwrap(); }
    assert!(!cache.allows(&origin(), "https://target/0", &0, CredentialsMode::Omit, req(), seconds(0)));
    assert!(cache.allows(&origin(), "https://target/1024", &0, CredentialsMode::Omit, req(), seconds(0)));
}
