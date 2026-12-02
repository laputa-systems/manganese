use net_policy::http_auth::{basic_server_challenge, BasicCredentials, BasicChallenge};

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
    assert!(BasicCredentials::new("user:name", "pass").is_none());
    assert!(BasicCredentials::new("user", "pass\r\nInjected: yes").is_none());
}

#[test]
fn digest_known_answers_and_unsupported_qop() {
    use net_policy::http_auth::digest_server_challenge;
    let creds = BasicCredentials::new("user", "pass").unwrap();
    let parse = |value| digest_server_challenge(401, &[("WWW-Authenticate", value)]).unwrap();
    let md5 = parse("Digest realm=\"witness\", nonce=\"testnonce\", qop=\"auth\", algorithm=MD5");
    let value = md5.authorization(&creds, "GET", "/protected?x=1", 1, "455ff2a58fe9f4fd").unwrap();
    assert!(value.contains("response=\"ca6cd8f59d64d4b8ba968362493a7bf1\""), "{value}");
    let sha = parse("Digest realm=\"witness\", nonce=\"testnonce\", qop=\"auth\", algorithm=SHA-256");
    let value = sha.authorization(&creds, "GET", "/protected?x=1", 1, "18c9192bf40eef0a").unwrap();
    assert!(value.contains("response=\"5946e87e9bf0f479e0b42d58a00fecfa96a428712969423ee33863e3b0a0e803\""), "{value}");
    let old = parse("Digest realm=\"witness\", nonce=\"testnonce\", qop=\"auth-int\"");
    let value = old.authorization(&creds, "GET", "/protected?x=1", 1, "abc").unwrap();
    assert!(value.contains("response=\"cf8675473aede639121f53b171fc8e7c\""), "{value}");
    assert!(!value.contains("qop="));
    assert!(!value.contains("algorithm="));
    assert!(digest_server_challenge(401, &[("www-authenticate", "Digest realm=x, nonce=\"unterminated")]).is_none());
    assert!(digest_server_challenge(401, &[("www-authenticate", "Digest realm=x, nonce=\"\"")]).is_none());
}

#[test]
fn digest_renews_only_a_replacement_nonce_for_the_same_realm_and_algorithm() {
    use net_policy::http_auth::digest_server_challenge;
    let parse = |value| digest_server_challenge(401, &[("WWW-Authenticate", value)]).unwrap();
    let used = parse("Digest realm=account, nonce=original, algorithm=SHA-256");
    assert!(parse("Digest realm=account, nonce=renewed, algorithm=SHA-256, stale=true").refreshes(&used));
    assert!(!parse("Digest realm=account, nonce=renewed, algorithm=SHA-256").refreshes(&used));
    assert!(!parse("Digest realm=account, nonce=original, algorithm=SHA-256, stale=true").refreshes(&used));
    assert!(!parse("Digest realm=other, nonce=renewed, algorithm=SHA-256, stale=true").refreshes(&used));
    assert!(!parse("Digest realm=account, nonce=renewed, algorithm=MD5, stale=true").refreshes(&used));
}
