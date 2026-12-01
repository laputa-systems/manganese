//! Content settings patterns: Chromium's `ContentSettingsPattern` grammar,
//! canonicalization and precedence, for the scheme/host/port/path forms the
//! cookie policy reads. `file://` patterns and their path canonicalization are
//! out of domain and parse as invalid.

use url_parser::Url;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct PatternParts {
    scheme: String,
    is_scheme_wildcard: bool,
    host: String,
    has_domain_wildcard: bool,
    port: String,
    is_port_wildcard: bool,
    path: String,
    is_path_wildcard: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Relation {
    DisjointOrderPost = -2,
    Successor = -1,
    Identity = 0,
    Predecessor = 1,
    DisjointOrderPre = 2,
}

#[derive(Clone, Debug, Default)]
pub struct ContentSettingsPattern {
    parts: PatternParts,
    is_valid: bool,
}

impl PartialEq for ContentSettingsPattern {
    fn eq(&self, other: &Self) -> bool {
        self.compare(other) == Relation::Identity
    }
}

impl Eq for ContentSettingsPattern {}

const DOMAIN_WILDCARD: &str = "[*.]";

impl ContentSettingsPattern {
    #[must_use]
    pub fn wildcard() -> Self {
        ContentSettingsPattern {
            parts: PatternParts {
                is_scheme_wildcard: true,
                has_domain_wildcard: true,
                is_port_wildcard: true,
                is_path_wildcard: true,
                ..PatternParts::default()
            },
            is_valid: true,
        }
    }

    #[must_use]
    pub fn from_string(spec: &str) -> Self {
        let mut parts = PatternParts::default();
        if !parse(spec, &mut parts) {
            return ContentSettingsPattern::default();
        }
        if !canonicalize(&mut parts) || !validate(&parts) {
            return ContentSettingsPattern::default();
        }
        ContentSettingsPattern { parts, is_valid: true }
    }

    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.is_valid
    }

    #[must_use]
    pub fn matches_url(&self, url: &Url) -> bool {
        if !self.is_valid {
            return false;
        }
        if !self.parts.is_scheme_wildcard && self.parts.scheme != url.scheme() {
            return false;
        }
        let host = url.host_str().unwrap_or("");
        let port = match url.port() {
            Some(port) => port.to_string(),
            None => match url.scheme() {
                "http" | "ws" => "80".to_owned(),
                "https" | "wss" => "443".to_owned(),
                _ => String::new(),
            },
        };
        self.matches_parts(url.scheme(), host, &port)
    }

    #[must_use]
    pub fn matches_parts(&self, scheme: &str, host: &str, port: &str) -> bool {
        if !self.is_valid {
            return false;
        }
        if !self.parts.is_scheme_wildcard && self.parts.scheme != scheme {
            return false;
        }
        let mut host = host;
        while host.len() > 1 && host.ends_with('.') {
            host = &host[..host.len() - 1];
        }
        if self.parts.has_domain_wildcard {
            if !is_sub_domain_or_equal(host, &self.parts.host) {
                return false;
            }
        } else if self.parts.host != host {
            return false;
        }
        self.parts.is_port_wildcard || self.parts.port == port
    }

    #[must_use]
    pub fn matches_all_hosts(&self) -> bool {
        self.parts.has_domain_wildcard && self.parts.host.is_empty()
    }

    #[must_use]
    pub fn has_domain_wildcard(&self) -> bool {
        self.parts.has_domain_wildcard && !self.parts.host.is_empty()
    }

    #[must_use]
    pub fn host(&self) -> &str {
        &self.parts.host
    }

    #[must_use]
    pub fn scheme(&self) -> &str {
        &self.parts.scheme
    }

    #[must_use]
    pub fn to_spec(&self) -> String {
        if !self.is_valid {
            return String::new();
        }
        format_spec(&self.parts)
    }

    #[must_use]
    pub fn compare(&self, other: &Self) -> Relation {
        if (std::ptr::eq(self, other)) || (!self.is_valid && !other.is_valid) {
            return Relation::Identity;
        }
        if !self.is_valid && other.is_valid {
            return Relation::DisjointOrderPost;
        }
        if self.is_valid && !other.is_valid {
            return Relation::DisjointOrderPre;
        }
        let host = compare_host(&self.parts, &other.parts);
        if matches!(host, Relation::DisjointOrderPre | Relation::DisjointOrderPost) {
            return host;
        }
        let port = compare_port(&self.parts, &other.parts);
        if matches!(port, Relation::DisjointOrderPre | Relation::DisjointOrderPost) {
            return port;
        }
        let scheme = compare_scheme(&self.parts, &other.parts);
        if matches!(scheme, Relation::DisjointOrderPre | Relation::DisjointOrderPost) {
            return scheme;
        }
        let path = compare_path(&self.parts, &other.parts);
        if matches!(path, Relation::DisjointOrderPre | Relation::DisjointOrderPost) {
            return path;
        }
        if host != Relation::Identity {
            return host;
        }
        if port != Relation::Identity {
            return port;
        }
        if scheme != Relation::Identity {
            return scheme;
        }
        path
    }
}


fn parse(spec: &str, parts: &mut PatternParts) -> bool {
    if spec == "*" {
        parts.is_scheme_wildcard = true;
        parts.has_domain_wildcard = true;
        parts.is_port_wildcard = true;
        return true;
    }
    if spec.is_empty() {
        return true;
    }
    let mut start = 0;
    let mut current;
    let mut scheme_piece = "";
    if let Some(index) = spec.find("://") {
        scheme_piece = &spec[..index];
        start = index + 3;
        current = start;
    } else {
        current = start;
    }
    if start >= spec.len() {
        return true;
    }
    let bytes = spec.as_bytes();
    if bytes[current] == b'[' {
        match spec[start..].find(']') {
            Some(index) => current = start + index,
            None => return true,
        }
    }
    let host_piece;
    let mut port_piece = "";
    let mut path_piece = "";
    match spec[current..].find([':', '/']) {
        None => {
            current = spec.len();
            host_piece = &spec[start..current];
            start = current;
        }
        Some(offset) => {
            let index = current + offset;
            if bytes[index] == b'/' {
                host_piece = &spec[start..index];
                start = index;
            } else {
                host_piece = &spec[start..index];
                start = index + 1;
                if start < spec.len() {
                    current = match spec[start..].find('/') {
                        Some(offset) => start + offset,
                        None => spec.len(),
                    };
                    port_piece = &spec[start..current];
                    start = current;
                } else {
                    port_piece = "";
                }
            }
        }
    }
    if start < spec.len() {
        path_piece = &spec[start..];
    }

    if !scheme_piece.is_empty() {
        if scheme_piece == "*" {
            parts.is_scheme_wildcard = true;
        } else {
            parts.scheme = scheme_piece.to_owned();
        }
    } else {
        parts.is_scheme_wildcard = true;
    }

    if !host_piece.is_empty() {
        if host_piece == "*" {
            parts.has_domain_wildcard = true;
        } else if let Some(rest) = host_piece.strip_prefix(DOMAIN_WILDCARD) {
            parts.has_domain_wildcard = true;
            parts.host = rest.to_owned();
        } else {
            if host_piece.contains('*') {
                return false;
            }
            parts.host = host_piece.to_owned();
        }
    }

    let port_allowed = !scheme_piece.eq_ignore_ascii_case("file");
    if !port_piece.is_empty() {
        if !port_allowed {
            return false;
        }
        if port_piece == "*" {
            parts.is_port_wildcard = true;
        } else {
            if !port_piece.bytes().all(|byte| byte.is_ascii_digit()) {
                return false;
            }
            parts.port = port_piece.to_owned();
        }
    } else if port_allowed {
        parts.is_port_wildcard = true;
    }

    if !path_piece.is_empty() {
        if &path_piece[1..] == "*" {
            parts.is_path_wildcard = true;
        } else {
            parts.path = path_piece.to_owned();
        }
    }
    true
}

fn canonicalize(parts: &mut PatternParts) -> bool {
    parts.scheme.make_ascii_lowercase();
    if parts.scheme == "file" {
        return false;
    }
    while parts.host.len() > 1 && parts.host.ends_with('.') {
        parts.host.pop();
    }
    let canonical = canonical_host(&parts.host);
    let Some(canonical) = canonical else { return false };
    if parts.has_domain_wildcard && is_ip_literal(&canonical) {
        return false;
    }
    if parts.has_domain_wildcard && canonical.starts_with('.') {
        return false;
    }
    let mut canonical = canonical;
    while canonical.len() > 1 && canonical.ends_with('.') {
        canonical.pop();
    }
    if parts.host.contains('*') || canonical.is_empty() {
        parts.host.clear();
    } else {
        parts.host = canonical;
    }
    true
}

fn canonical_host(host: &str) -> Option<String> {
    if host.is_empty() {
        return Some(String::new());
    }
    let host = host.to_ascii_lowercase();
    if host.contains(|character: char| !(character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_' | '[' | ']' | ':'))) {
        return None;
    }
    if host.starts_with('[') != host.ends_with(']') {
        return None;
    }
    Some(host)
}

fn is_ip_literal(host: &str) -> bool {
    let bare = host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).unwrap_or(host);
    if bare.parse::<std::net::Ipv4Addr>().is_ok() || bare.parse::<std::net::Ipv6Addr>().is_ok() {
        return true;
    }
    matches!(url_parser::Host::parse(bare), Ok(url_parser::Host::Ipv4(_) | url_parser::Host::Ipv6(_)))
}

fn validate(parts: &PatternParts) -> bool {
    if parts.scheme == "file" {
        return false;
    }
    if (parts.scheme.is_empty() && !parts.is_scheme_wildcard)
        || (parts.host.is_empty() && !parts.has_domain_wildcard)
        || (parts.port.is_empty() && !parts.is_port_wildcard)
    {
        return false;
    }
    if parts.host.contains('*') {
        return false;
    }
    parts.is_scheme_wildcard || parts.scheme == "http" || parts.scheme == "https"
}

fn format_spec(parts: &PatternParts) -> String {
    if parts.is_scheme_wildcard && parts.has_domain_wildcard && parts.host.is_empty() && parts.is_port_wildcard {
        return "*".to_owned();
    }
    let mut out = String::new();
    if !parts.is_scheme_wildcard {
        out.push_str(&parts.scheme);
        out.push_str("://");
    }
    if parts.has_domain_wildcard {
        if parts.host.is_empty() {
            out.push('*');
        } else {
            out.push_str(DOMAIN_WILDCARD);
        }
    }
    out.push_str(&parts.host);
    if !parts.is_port_wildcard {
        out.push(':');
        out.push_str(&parts.port);
    }
    out
}

fn is_sub_domain_or_equal(sub_domain: &str, domain: &str) -> bool {
    if domain.is_empty() || domain == sub_domain {
        return true;
    }
    sub_domain.len() > domain.len()
        && sub_domain.as_bytes()[sub_domain.len() - domain.len() - 1] == b'.'
        && sub_domain.ends_with(domain)
}

fn split_domain_on_last_dot(domain: &str) -> (Option<&str>, &str) {
    match domain.rfind('.') {
        Some(index) => (Some(&domain[..index]), &domain[index + 1..]),
        None => (None, domain),
    }
}

fn compare_domain_names(a: &str, b: &str) -> std::cmp::Ordering {
    let mut rest_a = Some(a);
    let mut rest_b = Some(b);
    while let (Some(left), Some(right)) = (rest_a, rest_b) {
        let (next_a, label_a) = split_domain_on_last_dot(left);
        let (next_b, label_b) = split_domain_on_last_dot(right);
        rest_a = next_a;
        rest_b = next_b;
        match label_a.cmp(label_b) {
            std::cmp::Ordering::Equal => {}
            order => return order,
        }
    }
    match (rest_a, rest_b) {
        (Some(_), None) => std::cmp::Ordering::Greater,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (None, None) => std::cmp::Ordering::Equal,
        (Some(_), Some(_)) => unreachable!(),
    }
}

fn compare_scheme(parts: &PatternParts, other: &PatternParts) -> Relation {
    if parts.is_scheme_wildcard && !other.is_scheme_wildcard {
        return Relation::Successor;
    }
    if !parts.is_scheme_wildcard && other.is_scheme_wildcard {
        return Relation::Predecessor;
    }
    match parts.scheme.cmp(&other.scheme) {
        std::cmp::Ordering::Equal => Relation::Identity,
        std::cmp::Ordering::Greater => Relation::DisjointOrderPre,
        std::cmp::Ordering::Less => Relation::DisjointOrderPost,
    }
}

fn compare_host(parts: &PatternParts, other: &PatternParts) -> Relation {
    match (parts.has_domain_wildcard, other.has_domain_wildcard) {
        (false, false) => match compare_domain_names(&parts.host, &other.host) {
            std::cmp::Ordering::Equal => Relation::Identity,
            std::cmp::Ordering::Less => Relation::DisjointOrderPre,
            std::cmp::Ordering::Greater => Relation::DisjointOrderPost,
        },
        (true, false) => {
            if is_sub_domain_or_equal(&other.host, &parts.host) {
                return Relation::Successor;
            }
            if compare_domain_names(&parts.host, &other.host) == std::cmp::Ordering::Less {
                return Relation::DisjointOrderPre;
            }
            Relation::DisjointOrderPost
        }
        (false, true) => {
            if is_sub_domain_or_equal(&parts.host, &other.host) {
                return Relation::Predecessor;
            }
            if compare_domain_names(&parts.host, &other.host) == std::cmp::Ordering::Less {
                return Relation::DisjointOrderPre;
            }
            Relation::DisjointOrderPost
        }
        (true, true) => {
            if parts.host == other.host {
                return Relation::Identity;
            }
            if is_sub_domain_or_equal(&other.host, &parts.host) {
                return Relation::Successor;
            }
            if is_sub_domain_or_equal(&parts.host, &other.host) {
                return Relation::Predecessor;
            }
            if compare_domain_names(&parts.host, &other.host) == std::cmp::Ordering::Less {
                return Relation::DisjointOrderPre;
            }
            Relation::DisjointOrderPost
        }
    }
}

fn compare_port(parts: &PatternParts, other: &PatternParts) -> Relation {
    if parts.is_port_wildcard && !other.is_port_wildcard {
        return Relation::Successor;
    }
    if !parts.is_port_wildcard && other.is_port_wildcard {
        return Relation::Predecessor;
    }
    match parts.port.cmp(&other.port) {
        std::cmp::Ordering::Equal => Relation::Identity,
        std::cmp::Ordering::Greater => Relation::DisjointOrderPre,
        std::cmp::Ordering::Less => Relation::DisjointOrderPost,
    }
}

fn compare_path(parts: &PatternParts, other: &PatternParts) -> Relation {
    if parts.scheme != "file" || other.scheme != "file" {
        return Relation::Identity;
    }
    if parts.is_path_wildcard && !other.is_path_wildcard {
        return Relation::Successor;
    }
    if !parts.is_path_wildcard && other.is_path_wildcard {
        return Relation::Predecessor;
    }
    match parts.path.cmp(&other.path) {
        std::cmp::Ordering::Equal => Relation::Identity,
        std::cmp::Ordering::Greater => Relation::DisjointOrderPre,
        std::cmp::Ordering::Less => Relation::DisjointOrderPost,
    }
}

/// Orders hosts by precedence, highest first, then by the right-to-left label
/// order Chromium's `CompareDomains` uses for the host-indexed rule buckets.
#[must_use]
pub fn compare_domains(a: &str, b: &str) -> std::cmp::Ordering {
    if a == b {
        return std::cmp::Ordering::Equal;
    }
    if a.len() != b.len() {
        if a.len() > b.len() {
            if is_sub_domain_or_equal(a, b) {
                return std::cmp::Ordering::Less;
            }
        } else if is_sub_domain_or_equal(b, a) {
            return std::cmp::Ordering::Greater;
        }
    }
    compare_domain_names(a, b)
}
