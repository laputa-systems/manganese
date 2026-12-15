use std::time::{Duration, Instant, UNIX_EPOCH};
use net_policy::hsts::{HstsPreloads, HstsState, PreloadError};
use url_parser::Url;

fn url(value: &str) -> Url { Url::parse(value).unwrap() }

#[test]
fn admission_upgrades_and_expires_with_subdomains() {
    let now = Instant::now();
    let mut state = HstsState::default();
    assert!(state.observe_authenticated_https(&url("https://Example.com./"), "max-age=10; includeSubDomains", now));
    assert_eq!(state.upgrade(&url("http://a.example.com:80/path?q=1#f"), now).unwrap().as_str(), "https://a.example.com/path?q=1#f");
    assert_eq!(state.upgrade(&url("http://example.com:8080/"), now).unwrap().as_str(), "https://example.com:8080/");
    assert_eq!(state.upgrade(&url("http://example.com:443/"), now).unwrap().as_str(), "https://example.com/");
    assert!(state.upgrade(&url("http://notexample.com/"), now).is_none());
    assert!(state.upgrade(&url("http://example.com/"), now + Duration::from_secs(10)).is_some());
    assert!(state.upgrade(&url("http://example.com/"), now + Duration::from_secs(11)).is_none());
}

#[test]
fn removal_and_nearest_matching_ancestor() {
    let now = Instant::now();
    let mut state = HstsState::default();
    let parent = url("https://example.com/");
    let child = url("https://a.example.com/");
    assert!(state.observe_authenticated_https(&parent, "max-age=100; includeSubDomains", now));
    assert!(state.observe_authenticated_https(&child, "max-age=100", now));
    assert!(state.upgrade(&url("http://x.a.example.com/"), now).is_some());
    assert!(state.observe_authenticated_https(&child, "max-age=0", now));
    assert!(state.upgrade(&url("http://a.example.com/"), now).is_some());
    assert!(state.observe_authenticated_https(&parent, "max-age=0", now));
    assert!(state.upgrade(&url("http://a.example.com/"), now).is_none());
}

#[test]
fn parses_chromium_directives_and_preserves_state_on_invalid_header() {
    let now = Instant::now();
    let mut state = HstsState::default();
    let host = url("https://example.com/");
    for value in ["max-age=1", ";; MaX-aGe = \"123\"; includeSubDomains; x=\"a;b\"; x=token;", "max-age=999999999999999999999999999999"] {
        assert!(state.observe_authenticated_https(&host, value, now), "{value}");
    }
    for value in ["", "max-age=", "max-age=-1", "max-age=+1", "max-age=1x", "max-age=1; MAX-AGE=2", "max-age=1; includeSubDomains=\"\"", "max-age=1; includeSubDomains; includesubdomains", "max-age=1; x=", "max-age=1; x=bad@value", "max-age=1; x=\"unterminated"] {
        assert!(!state.observe_authenticated_https(&host, value, now), "{value}");
    }
    assert!(state.upgrade(&url("http://example.com/"), now + Duration::from_secs(365 * 86400)).is_some());
    assert!(state.upgrade(&url("http://example.com/"), now + Duration::from_secs(365 * 86400 + 1)).is_none());
}

#[test]
fn rejects_ineligible_hosts_and_non_https_observations() {
    let now = Instant::now();
    let mut state = HstsState::default();
    for host in ["http://example.com/", "https://127.0.0.1/", "https://[::1]/", "https://localhost/", "https://a.localhost./", "https://bad..example/", "https://example.-bad/"] {
        assert!(!state.observe_authenticated_https(&url(host), "max-age=100; includeSubDomains", now), "{host}");
    }
    assert!(state.upgrade(&url("https://example.com/"), now).is_none());
}

#[test]
fn chromium_profile_roundtrip_and_hashed_ancestor_lookup() {
    let now = Instant::now();
    let input = r#"{"version":2,"sts":[{"host":"kC6cRk+kP8qxCdGmuV3fgzOKjLw6UrT7/hqdhfIkbQ8=","sts_include_subdomains":true,"sts_observed":999.5,"expiry":1010.0,"mode":"force-https"}]}"#;
    let mut state = HstsState::from_transport_security(input.as_bytes(), now, 1000.0).unwrap();
    assert!(state.upgrade(&url("http://a.example.com/"), now).is_some());
    let encoded = state.to_transport_security(now, 1001.0).unwrap();
    let mut reopened = HstsState::from_transport_security(&encoded, now, 1001.0).unwrap();
    assert!(reopened.upgrade(&url("http://example.com/"), now + Duration::from_secs(10)).is_some());
    assert!(reopened.upgrade(&url("http://example.com/"), now + Duration::from_secs(11)).is_none());
}

#[test]
fn profile_rejects_data_that_cannot_be_preserved() {
    let now = Instant::now();
    for source in ["{}", r#"{"version":3,"sts":[]}"#, r#"{"version":2,"sts":[{}]}"#,
        r#"{"version":2,"sts":[],"extra":true}"#, r#"{"version":2,"sts":[{}],"sts":[]}"#,
        r#"{"version":2,"sts":[{"host":"kC6cRk+kP8qxCdGmuV3fgzOKjLw6UrT7/hqdhfIkbQ8=","sts_include_subdomains":true,"sts_observed":999.5,"expiry":1010.0,"mode":"default","mode":"force-https"}]}"#,
    ] {
        assert!(HstsState::from_transport_security(source.as_bytes(), now, 1000.0).is_err(), "{source}");
    }
}

#[test]
fn profile_writes_observed_rules_and_elides_expired() {
    let now = Instant::now();
    let mut state = HstsState::default();
    assert!(state.observe_authenticated_https(&url("https://example.com/"), "max-age=10", now));
    let encoded = state.to_transport_security(now + Duration::from_secs(1), 1001.0).unwrap();
    let mut reopened = HstsState::from_transport_security(&encoded, now, 1001.0).unwrap();
    assert!(reopened.upgrade(&url("http://example.com/"), now).is_some());
    let expired = state.to_transport_security(now + Duration::from_secs(11), 1011.0).unwrap();
    assert!(HstsState::from_transport_security(&expired, now, 1011.0).unwrap().upgrade(&url("http://example.com/"), now).is_none());
}

#[test]
fn static_preloads_use_the_most_specific_dns_suffix_and_expire_with_the_build() {
    let build = UNIX_EPOCH + Duration::from_secs(1793218802);
    let input = br#"{
        // The pinned source has line comments and may have a trailing comma.
        "entries": [
            {"name":"test","policy":"test","mode":"force-https","include_subdomains":true},
            {"name":"exact.test","policy":"test","mode":"force-https","include_subdomains":false},
            {"name":"excluded.test","policy":"test","mode":"default"},
            {"name":"again.excluded.test","policy":"test","mode":"force-https","include_subdomains":true},
        ],
    }"#;
    let preloads = HstsPreloads::from_chromium_json(input, build).unwrap();
    for name in ["service.test", "exact.test.", "child.again.excluded.test"] {
        let upgraded = preloads.upgrade(&url(&format!("http://{name}:8080/path?q=1")), build).unwrap();
        assert_eq!(upgraded.as_str(), format!("https://{name}:8080/path?q=1"));
    }
    for name in ["child.exact.test", "excluded.test", "child.excluded.test", "not-a-test"] {
        assert!(preloads.upgrade(&url(&format!("http://{name}/")), build).is_none(), "{name}");
    }
    let site = url("http://test/");
    let expiration = build + Duration::from_secs(70 * 86400);
    assert!(preloads.upgrade(&site, expiration - Duration::from_secs(1)).is_some());
    assert!(preloads.upgrade(&site, expiration).is_none());
}

#[test]
fn the_hydrogen_loader_rejects_unpinned_preloads() {
    let data = br#"{"entries":[{"name":"example.com","mode":"force-https"}]}"#;
    assert!(matches!(HstsPreloads::from_hydrogen_snapshot(data), Err(PreloadError::SnapshotDigest)));
}

#[test]
fn pinned_time_flips_preload_timeliness_at_the_70_day_boundary() {
    let build = UNIX_EPOCH + Duration::from_secs(1_793_218_802);
    let expiration = build + Duration::from_secs(70 * 86_400);
    let input = br#"{"entries":[{"name":"github.com","mode":"force-https","include_subdomains":true}]}"#;
    let site = url("http://github.com/hsts-probe");
    let timely = HstsPreloads::from_chromium_json(input, build).unwrap()
        .with_pinned_time(expiration - Duration::from_secs(1));
    let untimely = HstsPreloads::from_chromium_json(input, build).unwrap()
        .with_pinned_time(expiration);
    assert_eq!(timely.upgrade(&site, expiration + Duration::from_secs(86_400)).unwrap().as_str(), "https://github.com/hsts-probe");
    assert!(untimely.upgrade(&site, build).is_none());
}
