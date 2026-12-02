use net_policy::cors::{check_preflight, check_response, CorsError, CredentialsMode, InitiatorOrigin, NonWildcardHeaders, PreflightRequest};
use url_parser::Url;

fn origin() -> InitiatorOrigin {
    InitiatorOrigin::from_url(&Url::parse("https://Example.com:443/page").unwrap())
}

#[test]
fn response_origin_and_credentials_are_exact() {
    let origin = origin();
    assert_eq!(check_response(&origin, CredentialsMode::Omit, &[("Access-Control-Allow-Origin", "*")]), Ok(()));
    assert_eq!(check_response(&origin, CredentialsMode::SameOrigin, &[("access-control-allow-origin", "*")]), Ok(()));
    assert_eq!(check_response(&origin, CredentialsMode::Include, &[("access-control-allow-origin", "*"), ("access-control-allow-credentials", "true")]), Err(CorsError::WildcardOrigin));
    assert_eq!(check_response(&origin, CredentialsMode::Include, &[("access-control-allow-origin", "https://example.com"), ("access-control-allow-credentials", "true")]), Ok(()));
    assert_eq!(check_response(&origin, CredentialsMode::Include, &[("access-control-allow-origin", "https://example.com"), ("access-control-allow-credentials", "True")]), Err(CorsError::InvalidCredentials));
    assert_eq!(check_response(&origin, CredentialsMode::Omit, &[]), Err(CorsError::MissingOrigin));
    assert_eq!(check_response(&origin, CredentialsMode::Omit, &[("access-control-allow-origin", "https://example.com/" )]), Err(CorsError::OriginMismatch));
    assert_eq!(check_response(&origin, CredentialsMode::Omit, &[("access-control-allow-origin", "https://example.com"), ("Access-Control-Allow-Origin", "https://example.com")]), Err(CorsError::OriginMismatch));
    assert_eq!(check_response(&origin, CredentialsMode::Include, &[("access-control-allow-origin", "https://example.com"), ("access-control-allow-credentials", "true"), ("access-control-allow-credentials", "true")]), Err(CorsError::InvalidCredentials));
    let opaque = InitiatorOrigin::from_url(&Url::parse("data:text/plain,hello").unwrap());
    assert_eq!(check_response(&opaque, CredentialsMode::Omit, &[("access-control-allow-origin", "null")]), Ok(()));
    let file = InitiatorOrigin::from_url(&Url::parse("file:///example").unwrap());
    assert_eq!(check_response(&file, CredentialsMode::Omit, &[("access-control-allow-origin", "file://")]), Ok(()));
}

fn preflight(method: &str, names: &[&str], credentials: CredentialsMode, policy: NonWildcardHeaders, status: u16, headers: &[(&str, &str)]) -> Result<(), CorsError> {
    check_preflight(&origin(), credentials, PreflightRequest { method, unsafe_header_names: names, non_wildcard_headers: policy }, status, headers)
}

#[test]
fn preflight_checks_access_status_lists_and_case() {
    let policy = NonWildcardHeaders::ChromiumDefault;
    let headers = [("Access-Control-Allow-Origin", "https://example.com"), ("Access-Control-Allow-Methods", "PATCH, custom"), ("access-control-allow-headers", "X-Foo"), ("access-control-allow-headers", "x-bar")];
    assert_eq!(preflight("PATCH", &["x-foo", "X-BAR"], CredentialsMode::Omit, policy, 204, &headers), Ok(()));
    assert_eq!(preflight("patch", &[], CredentialsMode::Omit, policy, 200, &headers), Err(CorsError::MethodDisallowed));
    assert_eq!(preflight("custom", &[], CredentialsMode::Omit, policy, 200, &headers), Ok(()));
    assert_eq!(preflight("GET", &[], CredentialsMode::Omit, policy, 200, &headers), Ok(()));
    assert_eq!(preflight("PATCH", &["x-other"], CredentialsMode::Omit, policy, 200, &headers), Err(CorsError::HeaderDisallowed("x-other".into())));
    assert_eq!(preflight("PATCH", &[], CredentialsMode::Omit, policy, 403, &headers), Err(CorsError::InvalidStatus));
    assert_eq!(preflight("PATCH", &[], CredentialsMode::Omit, policy, 403, &[]), Err(CorsError::MissingOrigin));
    let bad_method = [("access-control-allow-origin", "*"), ("access-control-allow-methods", "PATCH, bad method")];
    assert_eq!(preflight("PATCH", &[], CredentialsMode::Omit, policy, 200, &bad_method), Err(CorsError::InvalidMethods));
    let bad_header = [("access-control-allow-origin", "*"), ("access-control-allow-headers", "x-a, \"x-b\"")];
    assert_eq!(preflight("GET", &[], CredentialsMode::Omit, policy, 200, &bad_header), Err(CorsError::InvalidHeaders));
    assert_eq!(preflight("DELETE", &[], CredentialsMode::Omit, policy, 200, &[("access-control-allow-origin", "*")]), Err(CorsError::MethodDisallowed));
}

#[test]
fn wildcard_depends_on_credentials_and_authorization_feature() {
    let open = [("access-control-allow-origin", "*"), ("access-control-allow-methods", "*"), ("access-control-allow-headers", "*")];
    assert_eq!(preflight("DELETE", &["Authorization"], CredentialsMode::Omit, NonWildcardHeaders::ChromiumDefault, 200, &open), Ok(()));
    assert_eq!(preflight("DELETE", &["Authorization"], CredentialsMode::Omit, NonWildcardHeaders::Enforced, 200, &open), Err(CorsError::HeaderDisallowed("authorization".into())));
    let explicit = [("access-control-allow-origin", "*"), ("access-control-allow-methods", "*"), ("access-control-allow-headers", "*, authorization")];
    assert_eq!(preflight("DELETE", &["Authorization"], CredentialsMode::Omit, NonWildcardHeaders::Enforced, 200, &explicit), Ok(()));
    let credentialed = [("access-control-allow-origin", "https://example.com"), ("access-control-allow-credentials", "true"), ("access-control-allow-methods", "*"), ("access-control-allow-headers", "*")];
    assert_eq!(preflight("DELETE", &[], CredentialsMode::Include, NonWildcardHeaders::Enforced, 200, &credentialed), Err(CorsError::MethodDisallowed));
    assert_eq!(preflight("GET", &["x-a"], CredentialsMode::Include, NonWildcardHeaders::Enforced, 200, &credentialed), Err(CorsError::HeaderDisallowed("x-a".into())));
}
