use base64::{engine::general_purpose::STANDARD, Engine};
use graviola::hashing::{Hash, Sha256};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BasicChallenge {
    pub realm: String,
}

/// Finds a Basic server challenge in a 401 response, preserving its decoded realm.
/// Only the first challenge in each field is considered.
#[must_use]
pub fn basic_server_challenge(status: u16, headers: &[(&str, &str)]) -> Option<BasicChallenge> {
    if status != 401 { return None; }
    headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("www-authenticate"))
        .find_map(|(_, value)| parse_basic(first_challenge(value)))
}

fn token(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

fn first_challenge(value: &str) -> &str {
    let bytes = value.as_bytes();
    let mut quoted = false;
    let mut escaped = false;
    for (index, &byte) in bytes.iter().enumerate() {
        if escaped { escaped = false; continue; }
        if quoted && byte == b'\\' { escaped = true; continue; }
        if byte == b'"' { quoted = !quoted; continue; }
        if quoted || byte != b',' { continue; }
        let mut next = index + 1;
        while next < bytes.len() && matches!(bytes[next], b' ' | b'\t') { next += 1; }
        let start = next;
        while next < bytes.len() && token(bytes[next]) { next += 1; }
        if next == start { continue; }
        while next < bytes.len() && matches!(bytes[next], b' ' | b'\t') { next += 1; }
        if bytes.get(next) != Some(&b'=') { return &value[..index]; }
    }
    value
}

fn parse_basic(value: &str) -> Option<BasicChallenge> {
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b',') { i += 1; }
        let start = i;
        while i < bytes.len() && token(bytes[i]) { i += 1; }
        if start == i { return None; }
        let basic = bytes[start..i].eq_ignore_ascii_case(b"basic");
        if i == bytes.len() || !matches!(bytes[i], b' ' | b'\t') { return None; }
        let mut realm = None;
        loop {
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b',') { i += 1; }
            let name_start = i;
            while i < bytes.len() && token(bytes[i]) { i += 1; }
            if i == name_start { break; }
            let name_end = i;
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') { i += 1; }
            if i == bytes.len() || bytes[i] != b'=' {
                i = name_start;
                break;
            }
            i += 1;
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') { i += 1; }
            let mut parameter = Vec::new();
            if bytes.get(i) == Some(&b'"') {
                i += 1;
                loop {
                    let byte = *bytes.get(i)?;
                    i += 1;
                    if byte == b'"' { break; }
                    if byte == b'\\' {
                        let escaped = *bytes.get(i)?;
                        if escaped < 0x20 || escaped == 0x7f { return None; }
                        parameter.push(escaped);
                        i += 1;
                    } else if byte < 0x20 || byte == 0x7f {
                        return None;
                    } else { parameter.push(byte); }
                }
            } else {
                let start = i;
                while i < bytes.len() && token(bytes[i]) { i += 1; }
                if start == i { return None; }
                parameter.extend_from_slice(&bytes[start..i]);
            }
            if bytes[name_start..name_end].eq_ignore_ascii_case(b"realm") {
                if realm.is_some() { return None; }
                realm = Some(String::from_utf8(parameter).ok()?);
            }
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') { i += 1; }
            if i == bytes.len() { break; }
            if bytes[i] != b',' { return None; }
            i += 1;
        }
        if basic { return Some(BasicChallenge { realm: realm.unwrap_or_default() }); }
    }
    None
}

/// Credentials accepted for Basic authorization.
#[derive(Clone, PartialEq, Eq)]
pub struct BasicCredentials {
    username: String,
    password: String,
}

impl BasicCredentials {
    /// Rejects control characters and colons in the username.
    #[must_use]
    pub fn new(username: &str, password: &str) -> Option<Self> {
        if username.contains(':') || username.bytes().chain(password.bytes()).any(|b| b < 0x20 || b == 0x7f) {
            return None;
        }
        Some(Self { username: username.to_owned(), password: password.to_owned() })
    }

    /// Encodes the UTF-8 credentials as an HTTP Authorization field value.
    #[must_use]
    pub fn authorization(&self) -> String {
        let pair = format!("{}:{}", self.username, self.password);
        format!("Basic {}", STANDARD.encode(pair))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DigestAlgorithm {
    Unspecified,
    Md5,
    Md5Sess,
    Sha256,
    Sha256Sess,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DigestChallenge {
    realm: String,
    nonce: String,
    opaque: Option<String>,
    algorithm: DigestAlgorithm,
    qop_auth: bool,
    userhash: bool,
    stale: bool,
}

/// Finds a Digest server challenge in a 401 response.
/// Only the first challenge in each field is considered.
#[must_use]
pub fn digest_server_challenge(status: u16, headers: &[(&str, &str)]) -> Option<DigestChallenge> {
    if status != 401 { return None; }
    headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("www-authenticate"))
        .find_map(|(_, value)| parse_digest(first_challenge(value)))
}

fn parse_digest(value: &str) -> Option<DigestChallenge> {
    let (scheme, rest) = value.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("digest") { return None; }
    let bytes = rest.as_bytes();
    let mut i = 0;
    let mut params = Vec::new();
    while i < bytes.len() {
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b',') { i += 1; }
        if i == bytes.len() { break; }
        let start = i;
        while i < bytes.len() && token(bytes[i]) { i += 1; }
        if i == start { return None; }
        let name = &rest[start..i];
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') { i += 1; }
        if bytes.get(i) != Some(&b'=') { return None; }
        i += 1;
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') { i += 1; }
        let mut parameter = Vec::new();
        if bytes.get(i) == Some(&b'"') {
            i += 1;
            loop {
                let mut byte = *bytes.get(i)?;
                i += 1;
                if byte == b'"' { break; }
                if byte == b'\\' { byte = *bytes.get(i)?; i += 1; }
                if byte < 0x20 || byte == 0x7f { return None; }
                parameter.push(byte);
            }
        } else {
            let start = i;
            while i < bytes.len() && token(bytes[i]) { i += 1; }
            if i == start { return None; }
            parameter.extend_from_slice(&bytes[start..i]);
        }
        let parameter = String::from_utf8(parameter).ok()?;
        if params.iter().any(|(key, _): &(&str, String)| key.eq_ignore_ascii_case(name)) { return None; }
        params.push((name, parameter));
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') { i += 1; }
        if i < bytes.len() && bytes[i] != b',' { return None; }
    }
    let get = |name: &str| params.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str());
    let algorithm = match get("algorithm") {
        None => DigestAlgorithm::Unspecified,
        Some(value) if value.eq_ignore_ascii_case("md5") => DigestAlgorithm::Md5,
        Some(value) if value.eq_ignore_ascii_case("md5-sess") => DigestAlgorithm::Md5Sess,
        Some(value) if value.eq_ignore_ascii_case("sha-256") => DigestAlgorithm::Sha256,
        Some(value) if value.eq_ignore_ascii_case("sha-256-sess") => DigestAlgorithm::Sha256Sess,
        _ => return None,
    };
    Some(DigestChallenge {
        realm: get("realm").unwrap_or_default().to_owned(),
        nonce: get("nonce").filter(|value| !value.is_empty())?.to_owned(),
        opaque: get("opaque").filter(|value| !value.is_empty()).map(str::to_owned),
        algorithm,
        qop_auth: get("qop").is_some_and(|value| value.split(',').any(|q| q.trim().eq_ignore_ascii_case("auth"))),
        userhash: get("userhash").is_some_and(|value| value.eq_ignore_ascii_case("true")),
        stale: get("stale").is_some_and(|value| value.eq_ignore_ascii_case("true")),
    })
}

impl DigestChallenge {
    /// Returns the realm presented by the server.
    #[must_use]
    pub fn realm(&self) -> &str { &self.realm }

    /// Recognizes a replacement nonce for the same server authentication scheme and realm.
    #[must_use]
    pub fn refreshes(&self, previous: &Self) -> bool {
        self.stale && self.realm == previous.realm && self.algorithm == previous.algorithm && self.nonce != previous.nonce
    }

    /// Computes an authorization with a nonzero nonce count and a fresh random client nonce.
    /// Returns None for zero counts or control characters in the request inputs.
    #[must_use]
    pub fn authorization(&self, credentials: &BasicCredentials, method: &str, uri: &str, nonce_count: u32, cnonce: &str) -> Option<String> {
        if nonce_count == 0 || cnonce.is_empty() || [method, uri, cnonce].iter().any(|s| s.bytes().any(|b| b < 0x20 || b == 0x7f)) { return None; }
        let hash = |input: &str| match self.algorithm {
            DigestAlgorithm::Unspecified | DigestAlgorithm::Md5 | DigestAlgorithm::Md5Sess => {
                crate::session::hex(&<md5::Md5 as md5::Digest>::digest(input.as_bytes()))
            }
            DigestAlgorithm::Sha256 | DigestAlgorithm::Sha256Sess => crate::session::hex(Sha256::hash(input.as_bytes()).as_ref()),
        };
        let mut ha1 = hash(&format!("{}:{}:{}", credentials.username, self.realm, credentials.password));
        if matches!(self.algorithm, DigestAlgorithm::Md5Sess | DigestAlgorithm::Sha256Sess) {
            ha1 = hash(&format!("{ha1}:{}:{cnonce}", self.nonce));
        }
        let ha2 = hash(&format!("{method}:{uri}"));
        let nc = format!("{nonce_count:08x}");
        let response = if self.qop_auth {
            hash(&format!("{ha1}:{}:{nc}:{cnonce}:auth:{ha2}", self.nonce))
        } else { hash(&format!("{ha1}:{}:{ha2}", self.nonce)) };
        let quote = |value: &str| value.replace('\\', "\\\\").replace('"', "\\\"");
        let algorithm = match self.algorithm {
            DigestAlgorithm::Unspecified => None,
            DigestAlgorithm::Md5 => Some("MD5"),
            DigestAlgorithm::Md5Sess => Some("MD5-sess"),
            DigestAlgorithm::Sha256 => Some("SHA-256"),
            DigestAlgorithm::Sha256Sess => Some("SHA-256-sess"),
        };
        let username = if self.userhash { hash(&format!("{}:{}", credentials.username, self.realm)) } else { quote(&credentials.username) };
        let mut result = format!("Digest username=\"{username}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\"", quote(&self.realm), quote(&self.nonce), quote(uri));
        if let Some(algorithm) = algorithm { result.push_str(&format!(", algorithm={algorithm}")); }
        result.push_str(&format!(", response=\"{response}\""));
        if let Some(opaque) = &self.opaque { result.push_str(&format!(", opaque=\"{}\"", quote(opaque))); }
        if self.qop_auth { result.push_str(&format!(", qop=auth, nc={nc}, cnonce=\"{}\"", quote(cnonce))); }
        if self.userhash { result.push_str(", userhash=true"); }
        Some(result)
    }
}
