use std::time::{Duration, SystemTime};

use net_policy::https_upgrades::{Decision, HttpsUpgrades};
use url_parser::Url;

#[test]
fn automatic_upgrade_exempts_local_reserved_and_special_port_destinations() {
    let now = SystemTime::now();
    let mut policy = HttpsUpgrades::default();
    for host in ["example.com", "custom.github.io", "192.31.196.44", "[2001:4860::1]", "[::ffff:192.31.196.44]"] {
        let url = Url::parse(&format!("http://{host}/address?q=1#hash")).unwrap();
        let Decision::Upgrade(upgraded) = policy.decide(&url, now) else { panic!("{host} should be upgraded") };
        assert_eq!(upgraded.as_str(), format!("https://{}/address?q=1#hash", url.host_str().unwrap()));
    }
    for host in ["intranet", "com", "localhost", "child.localhost", "fixture.test", "80.example.com:8080",
                 "127.0.0.1", "198.51.100.44", "100.100.10.20", "[fd00::1]", "[::ffff:192.0.2.1]"] {
        let url = Url::parse(&format!("http://{host}/")).unwrap();
        assert!(matches!(policy.decide(&url, now), Decision::Exempt), "{host}");
    }
}

#[test]
fn subsequent_navigation_renews_the_exact_hosts_http_allowance() {
    let now = SystemTime::now();
    let day = Duration::from_secs(86400);
    let url = Url::parse("http://example.com/first").unwrap();
    let second = Url::parse("http://example.com/next").unwrap();
    let child = Url::parse("http://a.example.com/").unwrap();
    let mut policy = HttpsUpgrades::default();
    assert_eq!(policy.allow_fallback(&url, now), Some(now + day * 15));
    assert!(matches!(policy.decide(&child, now), Decision::Upgrade(_)));
    assert!(matches!(policy.decide(&second, now + day * 14), Decision::AllowHttpUntil(expiry) if expiry == now + day * 29));
    assert!(matches!(policy.decide(&second, now + day * 29), Decision::Upgrade(_)));
}
