use base64::{engine::general_purpose::STANDARD, Engine};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BasicChallenge {
    pub realm: String,
}

/// Finds a Basic server challenge in a 401 response, preserving its decoded realm.
#[must_use]
pub fn basic_server_challenge(status: u16, headers: &[(&str, &str)]) -> Option<BasicChallenge> {
    if status != 401 { return None; }
    headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("www-authenticate"))
        .find_map(|(_, value)| parse_basic(value))
}

fn token(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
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

/// Checks canonical Base64 and the credential constraints for a Basic token.
#[must_use]
pub fn valid_basic_token(token: &str) -> bool {
    let Ok(decoded) = STANDARD.decode(token) else { return false; };
    let Ok(pair) = std::str::from_utf8(&decoded) else { return false; };
    let Some((username, password)) = pair.split_once(':') else { return false; };
    BasicCredentials::new(username, password).is_some() && STANDARD.encode(&decoded) == token
}
