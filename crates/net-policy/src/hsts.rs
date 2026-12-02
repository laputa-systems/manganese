use std::collections::HashMap;
use std::time::{Duration, Instant};
use url_parser::{Host, Url};

const MAX_AGE: u64 = 365 * 24 * 60 * 60;

/// Dynamic HSTS rules observed during this process.
#[derive(Debug, Default)]
pub struct HstsState {
    hosts: HashMap<String, Entry>,
}

#[derive(Debug)]
struct Entry {
    expiry: Instant,
    include_subdomains: bool,
}

impl HstsState {
    /// The caller must authenticate the HTTPS response and supply only its first STS header.
    /// Returns false for an ineligible URL or malformed header, leaving state unchanged.
    pub fn observe_authenticated_https(&mut self, url: &Url, header: &str, now: Instant) -> bool {
        if url.scheme() != "https" {
            return false;
        }
        let Some(host) = eligible_host(url) else { return false };
        let Some((age, include_subdomains)) = parse_header(header) else { return false };
        if age == 0 {
            self.hosts.remove(host);
        } else {
            self.hosts.insert(host.to_owned(), Entry { expiry: now + Duration::from_secs(age), include_subdomains });
        }
        true
    }

    /// Returns the HTTPS destination when dynamic HSTS applies to an HTTP URL.
    pub fn upgrade(&mut self, url: &Url, now: Instant) -> Option<Url> {
        if url.scheme() != "http" { return None; }
        let host = eligible_host(url)?;
        let mut suffix = host;
        loop {
            if let Some(entry) = self.hosts.get(suffix) {
                if now > entry.expiry {
                    self.hosts.remove(suffix);
                } else if suffix == host || entry.include_subdomains {
                    let mut upgraded = url.clone();
                    upgraded.set_scheme("https").ok()?;
                    return Some(upgraded);
                }
            }
            suffix = match suffix.split_once('.') {
                Some((_, rest)) => rest,
                None => return None,
            };
        }
    }
}

fn eligible_host(url: &Url) -> Option<&str> {
    let Host::Domain(host) = url.host()? else { return None };
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty() || host.len() > 253 || host == "localhost" || host.ends_with(".localhost") {
        return None;
    }
    let mut last_starts_alphanumeric = false;
    for label in host.split('.') {
        if label.is_empty() || label.len() > 63 || !label.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_') {
            return None;
        }
        last_starts_alphanumeric = label.as_bytes()[0].is_ascii_alphanumeric();
    }
    last_starts_alphanumeric.then_some(host)
}

fn token(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c))
}

fn unquote(value: &str) -> Option<String> {
    let inner = value.strip_prefix('"')?.strip_suffix('"')?;
    let mut result = String::new();
    let mut escaped = false;
    for c in inner.chars() {
        if escaped { result.push(c); escaped = false; }
        else if c == '\\' { escaped = true; }
        else if c == '"' { return None; }
        else { result.push(c); }
    }
    (!escaped).then_some(result)
}

fn parse_header(header: &str) -> Option<(u64, bool)> {
    let mut age = None;
    let mut include = false;
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    let mut directives = Vec::new();
    for (i, c) in header.char_indices() {
        if escaped { escaped = false; continue; }
        if quoted && c == '\\' { escaped = true; continue; }
        if c == '"' { quoted = !quoted; }
        if c == ';' && !quoted { directives.push(&header[start..i]); start = i + 1; }
    }
    directives.push(&header[start..]);
    for directive in directives {
        let directive = directive.trim_matches([' ', '\t']);
        if directive.is_empty() { continue; }
        let (name, value) = match directive.split_once('=') {
            Some((name, value)) => {
                let value = value.trim_matches([' ', '\t']);
                if value.is_empty() { return None; }
                (name.trim_matches([' ', '\t']), Some(value))
            }
            None => (directive, None),
        };
        if !token(name) { return None; }
        let is_quoted = value.is_some_and(|v| v.starts_with('"'));
        let unquoted = if is_quoted { Some(unquote(value?)?) } else { None };
        let value = unquoted.as_deref().or(value).unwrap_or("");
        if name.eq_ignore_ascii_case("max-age") {
            if age.is_some() || value.is_empty() || !value.bytes().all(|c| c.is_ascii_digit()) { return None; }
            let mut number = 0u64;
            for digit in value.bytes() { number = number.saturating_mul(10).saturating_add(u64::from(digit - b'0')).min(MAX_AGE); }
            age = Some(number);
        } else if name.eq_ignore_ascii_case("includesubdomains") {
            if include || !value.is_empty() || is_quoted { return None; }
            include = true;
        } else if !value.is_empty() && !is_quoted && !token(value) {
            return None;
        }
    }
    Some((age?, include))
}
