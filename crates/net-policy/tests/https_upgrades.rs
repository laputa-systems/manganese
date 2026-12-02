use std::time::{Duration, Instant};

use net_policy::https_upgrades::HttpsUpgrades;
use url_parser::Url;

#[test]
fn automatic_upgrade_exempts_local_reserved_and_special_port_destinations() {
    let now = Instant::now();
    let mut policy = HttpsUpgrades::default();
    for host in ["example.com", "custom.github.io", "192.31.196.44", "[2001:4860::1]", "[::ffff:192.31.196.44]"] {
        let url = Url::parse(&format!("http://{host}/address?q=1#hash")).unwrap();
        let upgraded = policy.destination(&url, now).unwrap();
        assert_eq!(upgraded.as_str(), format!("https://{}/address?q=1#hash", url.host_str().unwrap()));
    }
    for host in ["intranet", "com", "localhost", "child.localhost", "fixture.test", "80.example.com:8080",
                 "127.0.0.1", "198.51.100.44", "100.100.10.20", "[fd00::1]", "[::ffff:192.0.2.1]"] {
        let url = Url::parse(&format!("http://{host}/")).unwrap();
        assert!(policy.destination(&url, now).is_none(), "{host}");
    }
}

#[test]
fn subsequent_navigation_renews_the_exact_hosts_http_allowance() {
    let now = Instant::now();
    let day = Duration::from_secs(86400);
    let url = Url::parse("http://example.com/first").unwrap();
    let second = Url::parse("http://example.com/next").unwrap();
    let child = Url::parse("http://a.example.com/").unwrap();
    let mut policy = HttpsUpgrades::default();
    policy.allow_fallback(&url, now);
    assert!(policy.destination(&child, now).is_some());
    assert!(policy.destination(&second, now + day * 6).is_none());
    assert!(policy.destination(&second, now + day * 13).is_some());
}
