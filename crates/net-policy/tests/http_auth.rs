use net_policy::http_auth::{basic_server_challenge, valid_basic_token, BasicCredentials, BasicChallenge};

#[test]
fn recognizes_server_challenge_and_quoted_realm() {
    let headers = [("wWw-AuThEnTiCaTe", "Digest realm=other, bAsIc realm=\"witness, \\\"realm\\\"\"")];
    assert_eq!(basic_server_challenge(401, &headers), Some(BasicChallenge { realm: "witness, \"realm\"".into() }));
    assert_eq!(basic_server_challenge(401, &[("WWW-Authenticate", "Basic realm=\"bad\\\rvalue\"")]), None);
    assert_eq!(basic_server_challenge(407, &headers), None);
    assert_eq!(basic_server_challenge(401, &[("Proxy-Authenticate", "Basic realm=x")]), None);
    assert_eq!(basic_server_challenge(401, &[("WWW-Authenticate", "Basic realm=\"unterminated")]), None);
}

#[test]
fn formats_and_validates_basic_credentials() {
    let credentials = BasicCredentials::new("user", "pass").unwrap();
    assert_eq!(credentials.authorization(), "Basic dXNlcjpwYXNz");
    assert!(valid_basic_token("dXNlcjpwYXNz"));
    assert!(!valid_basic_token("dXNlcjpwYXN6!"));
    assert!(!valid_basic_token("dXNlcg=="));
    assert!(BasicCredentials::new("user:name", "pass").is_none());
    assert!(BasicCredentials::new("user", "pass\r\nInjected: yes").is_none());
}
