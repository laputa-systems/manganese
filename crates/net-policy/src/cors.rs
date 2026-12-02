//! Cross-origin response and preflight decisions for HTTP network requests.

use url_parser::{Origin, Url};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InitiatorOrigin {
    Url(Origin),
    File,
}

impl InitiatorOrigin {
    #[must_use]
    pub fn from_url(url: &Url) -> Self {
        if url.scheme() == "file" {
            Self::File
        } else {
            Self::Url(url.origin())
        }
    }

    fn serialize(&self) -> String {
        match self {
            Self::Url(origin) => origin.ascii_serialization(),
            Self::File => "file://".to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialsMode {
    Omit,
    SameOrigin,
    Include,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponseTainting {
    Basic,
    Cors(CredentialsMode),
}

/// Filters ordered HTTP header lines without combining or altering their bytes.
///
/// Names must be valid HTTP field names. Opaque responses are handled by the
/// caller. A malformed exposure list grants no additional CORS headers.
#[must_use]
pub fn filter_response_headers<'a>(tainting: ResponseTainting, headers: &[(&'a [u8], &'a [u8])]) -> Vec<(&'a [u8], &'a [u8])> {
    let exposed = match tainting {
        ResponseTainting::Basic => Vec::new(),
        ResponseTainting::Cors(_) => exposed_response_names(headers).unwrap_or_default(),
    };
    let wildcard = matches!(tainting, ResponseTainting::Cors(mode) if mode != CredentialsMode::Include)
        && exposed.contains(&b"*".as_slice());
    headers.iter().copied().filter(|(name, _)| {
        if name.eq_ignore_ascii_case(b"set-cookie") || name.eq_ignore_ascii_case(b"set-cookie2") {
            return false;
        }
        match tainting {
            ResponseTainting::Basic => true,
            ResponseTainting::Cors(_) => wildcard
                || [b"cache-control".as_slice(), b"content-language", b"content-length", b"content-type", b"expires", b"last-modified", b"pragma"].iter().any(|safe| name.eq_ignore_ascii_case(safe))
                || exposed.iter().any(|allowed| name.eq_ignore_ascii_case(allowed)),
        }
    }).collect()
}

fn exposed_response_names<'a>(headers: &[(&'a [u8], &'a [u8])]) -> Option<Vec<&'a [u8]>> {
    let mut names = Vec::new();
    for (_, value) in headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"access-control-expose-headers")) {
        for item in value.split(|byte| *byte == b',') {
            let start = item.iter().position(|byte| *byte != b' ' && *byte != b'\t').unwrap_or(item.len());
            let end = item.iter().rposition(|byte| *byte != b' ' && *byte != b'\t').map_or(start, |index| index + 1);
            let item = &item[start..end];
            if item.is_empty() {
                continue;
            }
            if !item.iter().copied().all(is_token_byte) {
                return None;
            }
            names.push(item);
        }
    }
    Some(names)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NonWildcardHeaders {
    ChromiumDefault,
    Enforced,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CorsError {
    MissingOrigin,
    WildcardOrigin,
    OriginMismatch,
    InvalidCredentials,
    InvalidStatus,
    InvalidMethods,
    InvalidHeaders,
    MethodDisallowed,
    HeaderDisallowed(String),
}

impl std::fmt::Display for CorsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingOrigin => f.write_str("missing access-control-allow-origin"),
            Self::WildcardOrigin => f.write_str("wildcard origin with credentials"),
            Self::OriginMismatch => f.write_str("origin does not match"),
            Self::InvalidCredentials => f.write_str("invalid access-control-allow-credentials"),
            Self::InvalidStatus => f.write_str("unsuccessful preflight status"),
            Self::InvalidMethods => f.write_str("invalid access-control-allow-methods"),
            Self::InvalidHeaders => f.write_str("invalid access-control-allow-headers"),
            Self::MethodDisallowed => f.write_str("method disallowed by preflight"),
            Self::HeaderDisallowed(name) => write!(f, "header disallowed by preflight: {name}"),
        }
    }
}

impl std::error::Error for CorsError {}

/// The names must be the unsafe, non-forbidden request header names selected by the caller.
#[derive(Debug)]
pub struct PreflightRequest<'a> {
    pub method: &'a str,
    pub unsafe_header_names: &'a [&'a str],
    pub non_wildcard_headers: NonWildcardHeaders,
}

/// Checks an HTTP cross-origin response. Header lines are supplied separately, before combining duplicates.
///
/// # Errors
/// Returns the failed origin or credentials check.
pub fn check_response(origin: &InitiatorOrigin, credentials: CredentialsMode, headers: &[(&str, &str)]) -> Result<(), CorsError> {
    let allowed_origin = normalized_header(headers, "access-control-allow-origin");
    match allowed_origin.as_deref() {
        None => return Err(CorsError::MissingOrigin),
        Some("*") if credentials != CredentialsMode::Include => return Ok(()),
        Some("*") => return Err(CorsError::WildcardOrigin),
        Some(value) if value != origin.serialize() => return Err(CorsError::OriginMismatch),
        Some(_) => {}
    }
    if credentials == CredentialsMode::Include && normalized_header(headers, "access-control-allow-credentials").as_deref() != Some("true") {
        return Err(CorsError::InvalidCredentials);
    }
    Ok(())
}

/// Checks the preflight response using the actual request's credentials mode.
///
/// # Errors
/// Returns the first failed access, status, list parsing, method or header check.
pub fn check_preflight(origin: &InitiatorOrigin, credentials: CredentialsMode, request: PreflightRequest<'_>, status: u16, headers: &[(&str, &str)]) -> Result<(), CorsError> {
    check_response(origin, credentials, headers)?;
    if !(200..300).contains(&status) {
        return Err(CorsError::InvalidStatus);
    }
    let methods = parse_list(normalized_header(headers, "access-control-allow-methods")).ok_or(CorsError::InvalidMethods)?;
    let allowed_headers = parse_list(normalized_header(headers, "access-control-allow-headers")).ok_or(CorsError::InvalidHeaders)?;
    let safelisted = ["GET", "HEAD", "POST"].iter().any(|safe| request.method.eq_ignore_ascii_case(safe));
    let wildcard = credentials != CredentialsMode::Include;
    if !safelisted && !methods.iter().any(|method| method == request.method || (wildcard && method == "*")) {
        return Err(CorsError::MethodDisallowed);
    }
    let header_wildcard = wildcard && allowed_headers.iter().any(|name| name == "*");
    for name in request.unsafe_header_names {
        let lower = name.to_ascii_lowercase();
        if header_wildcard && (request.non_wildcard_headers == NonWildcardHeaders::ChromiumDefault || lower != "authorization") {
            continue;
        }
        if !allowed_headers.iter().any(|allowed| allowed.eq_ignore_ascii_case(&lower)) {
            return Err(CorsError::HeaderDisallowed(lower));
        }
    }
    Ok(())
}

fn normalized_header(headers: &[(&str, &str)], name: &str) -> Option<String> {
    let values: Vec<&str> = headers.iter().filter(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.trim_matches([' ', '\t'])).collect();
    if values.is_empty() { None } else { Some(values.join(", ")) }
}

fn parse_list(value: Option<String>) -> Option<Vec<String>> {
    let Some(value) = value else { return Some(Vec::new()); };
    let mut result = Vec::new();
    for item in value.split(',').map(|item| item.trim_matches([' ', '\t'])).filter(|item| !item.is_empty()) {
        if !item.bytes().all(is_token_byte) {
            return None;
        }
        result.push(item.to_owned());
    }
    Some(result)
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}
