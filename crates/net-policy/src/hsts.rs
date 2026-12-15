use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url_parser::{Host, Url};
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};
use serde::Deserialize;
use serde_json_lenient::json;

const MAX_AGE: u64 = 365 * 24 * 60 * 60;
const PRELOAD_LIFETIME: Duration = Duration::from_secs(70 * 24 * 60 * 60);
const HYDROGEN_BUILD_TIME: Duration = Duration::from_secs(1793218802);
const RELEASE_INPUTS: &str = include_str!("../../../oracle/release-inputs.lock");

/// Dynamic HSTS rules observed during this process.
#[derive(Debug, Default)]
pub struct HstsState {
    hosts: HashMap<[u8; 32], Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    version: i64,
    sts: Vec<ProfileEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileEntry {
    host: String,
    sts_include_subdomains: bool,
    sts_observed: f64,
    expiry: f64,
    mode: ProfileMode,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum ProfileMode {
    ForceHttps,
    Default,
}

#[derive(Debug)]
struct Entry {
    expiry: Instant,
    include_subdomains: bool,
    observed: Observed,
}

#[derive(Debug)]
enum Observed {
    Monotonic(Instant),
    UnixSeconds(f64),
}

/// A profile is unsupported or cannot be decoded without losing data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileError {
    /// The profile version is not supported.
    UnsupportedVersion,
    /// The input cannot be read without discarding unknown or malformed data.
    Malformed,
    /// The supplied clock readings cannot represent a stored time.
    InvalidTime,
}

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnsupportedVersion => "unsupported TransportSecurity version",
            Self::Malformed => "malformed or unpreservable TransportSecurity data",
            Self::InvalidTime => "invalid TransportSecurity clock conversion",
        })
    }
}

impl std::error::Error for ProfileError {}

impl HstsState {
    /// Decodes Chromium version 2 profile data at corresponding clock readings.
    ///
    /// # Errors
    /// Returns an error if the profile is unsupported or cannot be safely rewritten,
    /// or if the clock conversion is not representable.
    pub fn from_transport_security(data: &[u8], now: Instant, unix_seconds: f64) -> Result<Self, ProfileError> {
        if !unix_seconds.is_finite() { return Err(ProfileError::InvalidTime); }
        let profile: Profile = serde_json_lenient::from_slice(data).map_err(|_| ProfileError::Malformed)?;
        if profile.version != 2 { return Err(ProfileError::UnsupportedVersion); }
        let mut hosts = HashMap::new();
        for entry in profile.sts {
            let decoded = STANDARD.decode(entry.host).map_err(|_| ProfileError::Malformed)?;
            let key: [u8; 32] = decoded.try_into().map_err(|_| ProfileError::Malformed)?;
            if !entry.sts_observed.is_finite() || !entry.expiry.is_finite() { return Err(ProfileError::Malformed); }
            if entry.expiry < unix_seconds || entry.mode == ProfileMode::Default { continue; }
            let duration = Duration::try_from_secs_f64(entry.expiry - unix_seconds).map_err(|_| ProfileError::InvalidTime)?;
            let expiry = now.checked_add(duration).ok_or(ProfileError::InvalidTime)?;
            let state = Entry { expiry, include_subdomains: entry.sts_include_subdomains, observed: Observed::UnixSeconds(entry.sts_observed) };
            if hosts.insert(key, state).is_some() {
                return Err(ProfileError::Malformed);
            }
        }
        Ok(Self { hosts })
    }

    /// Encodes live rules as Chromium version 2 profile data at corresponding clock readings.
    ///
    /// # Errors
    /// Returns an error if the clock conversion or serialization fails.
    pub fn to_transport_security(&self, now: Instant, unix_seconds: f64) -> Result<Vec<u8>, ProfileError> {
        if !unix_seconds.is_finite() { return Err(ProfileError::InvalidTime); }
        let mut entries = Vec::new();
        for (host, entry) in &self.hosts {
            if entry.expiry < now { continue; }
            let expiry = unix_seconds + entry.expiry.duration_since(now).as_secs_f64();
            let observed = match entry.observed {
                Observed::UnixSeconds(value) => value,
                Observed::Monotonic(value) if value <= now => unix_seconds - now.duration_since(value).as_secs_f64(),
                Observed::Monotonic(value) => unix_seconds + value.duration_since(now).as_secs_f64(),
            };
            if !expiry.is_finite() || !observed.is_finite() { return Err(ProfileError::InvalidTime); }
            entries.push(json!({"host": STANDARD.encode(host), "sts_include_subdomains": entry.include_subdomains,
                "sts_observed": observed, "expiry": expiry, "mode": "force-https"}));
        }
        entries.sort_by(|a, b| a["host"].as_str().cmp(&b["host"].as_str()));
        serde_json_lenient::to_vec(&json!({"version": 2, "sts": entries})).map_err(|_| ProfileError::Malformed)
    }

    /// The caller must authenticate the HTTPS response and supply only its first STS header.
    /// Returns false for an ineligible URL or malformed header, leaving state unchanged.
    pub fn observe_authenticated_https(&mut self, url: &Url, header: &str, now: Instant) -> bool {
        if url.scheme() != "https" {
            return false;
        }
        let Some(host) = eligible_host(url) else { return false };
        let Some((age, include_subdomains)) = parse_header(header) else { return false };
        let key = host_hash(host);
        if age == 0 {
            self.hosts.remove(&key);
        } else {
            self.hosts.insert(key, Entry { expiry: now + Duration::from_secs(age), include_subdomains, observed: Observed::Monotonic(now) });
        }
        true
    }

    /// Returns the HTTPS destination when dynamic HSTS applies to an HTTP URL.
    pub fn upgrade(&mut self, url: &Url, now: Instant) -> Option<Url> {
        if url.scheme() != "http" { return None; }
        let host = eligible_host(url)?;
        let mut suffix = host;
        loop {
            let key = host_hash(suffix);
            if let Some(entry) = self.hosts.get(&key) {
                if now > entry.expiry {
                    self.hosts.remove(&key);
                } else if suffix == host || entry.include_subdomains {
                    return https_url(url);
                }
            }
            suffix = match suffix.split_once('.') {
                Some((_, rest)) => rest,
                None => return None,
            };
        }
    }
}

/// Immutable Chromium HSTS entries associated with the source browser's build time.
#[derive(Debug)]
pub struct HstsPreloads {
    entries: HashMap<String, PreloadEntry>,
    built_at: SystemTime,
    pinned_time: Option<SystemTime>,
}

/// Failure to load an immutable HSTS preload table.
#[derive(Debug)]
pub enum PreloadError {
    /// The pinned Hydrogen data is missing or has a different digest.
    SnapshotDigest,
    /// A preload entry has an invalid or noncanonical hostname.
    Hostname(String),
    /// A hostname has more than one declaration.
    Duplicate(String),
    /// The JSON shape cannot be decoded.
    Json(serde_json_lenient::Error),
}

impl std::fmt::Display for PreloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SnapshotDigest => f.write_str("wrong SHA-256 for the Hydrogen HSTS preload snapshot"),
            Self::Hostname(host) => write!(f, "invalid HSTS preload hostname {host:?}"),
            Self::Duplicate(host) => write!(f, "duplicate HSTS preload hostname {host:?}"),
            Self::Json(error) => write!(f, "invalid HSTS preload JSON: {error}"),
        }
    }
}

impl std::error::Error for PreloadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self { Self::Json(source) => Some(source), _ => None }
    }
}

#[derive(Debug, Deserialize)]
struct PreloadTable {
    entries: Vec<PreloadRecord>,
}

#[derive(Debug, Deserialize)]
struct PreloadRecord {
    name: String,
    mode: ProfileMode,
    #[serde(default)]
    include_subdomains: bool,
}

#[derive(Debug)]
struct PreloadEntry {
    mode: ProfileMode,
    include_subdomains: bool,
}

impl HstsPreloads {
    /// Verifies and loads the Chromium 156.0.8078.79 preload snapshot for frozen Hydrogen r2.
    ///
    /// # Errors
    /// Returns an error if the input has a different digest or cannot be decoded.
    pub fn from_hydrogen_snapshot(data: &[u8]) -> Result<Self, PreloadError> {
        let digest = RELEASE_INPUTS.lines().filter(|line| !line.starts_with('#')).find_map(|line| {
            let mut fields = line.split_whitespace();
            let digest = fields.next()?;
            (fields.nth(1)? == "transport_security_state_static.json").then_some(digest)
        }).ok_or(PreloadError::SnapshotDigest)?;
        if format!("{:x}", Sha256::digest(data)) != digest { return Err(PreloadError::SnapshotDigest); }
        Self::from_chromium_json(data, UNIX_EPOCH + HYDROGEN_BUILD_TIME)
    }

    /// Reads the Chromium preload source table, including its JSON comments and exact-host entries.
    ///
    /// # Errors
    /// Returns an error for malformed data, invalid hostnames, or repeated entries.
    pub fn from_chromium_json(data: &[u8], built_at: SystemTime) -> Result<Self, PreloadError> {
        let table: PreloadTable = serde_json_lenient::from_slice(data).map_err(PreloadError::Json)?;
        let mut entries = HashMap::with_capacity(table.entries.len());
        for PreloadRecord { name, mode, include_subdomains } in table.entries {
            if !valid_hostname(&name) || name.bytes().any(|byte| byte.is_ascii_uppercase()) {
                return Err(PreloadError::Hostname(name));
            }
            match entries.entry(name) {
                std::collections::hash_map::Entry::Vacant(entry) => { entry.insert(PreloadEntry { mode, include_subdomains }); }
                std::collections::hash_map::Entry::Occupied(entry) => return Err(PreloadError::Duplicate(entry.key().clone())),
            }
        }
        Ok(Self { entries, built_at, pinned_time: None })
    }

    /// Pin the wall-clock time used for preload timeliness checks.
    ///
    /// Test and fixture hook only; production callers must not set this and should
    /// rely on the wall clock passed to [`HstsPreloads::upgrade`].
    pub fn with_pinned_time(mut self, now: SystemTime) -> Self {
        self.pinned_time = Some(now);
        self
    }

    /// Returns the HTTPS destination while the pinned preload snapshot remains timely.
    pub fn upgrade(&self, url: &Url, now: SystemTime) -> Option<Url> {
        let now = self.pinned_time.unwrap_or(now);
        if url.scheme() != "http" || now.duration_since(self.built_at).is_ok_and(|age| age >= PRELOAD_LIFETIME) { return None; }
        let host = eligible_host(url)?;
        let mut suffix = host;
        loop {
            if let Some(entry) = self.entries.get(suffix) {
                if entry.mode == ProfileMode::ForceHttps && (suffix == host || entry.include_subdomains) {
                    return https_url(url);
                }
                return None;
            }
            suffix = suffix.split_once('.')?.1;
        }
    }
}

fn https_url(url: &Url) -> Option<Url> {
    let mut upgraded = url.clone();
    upgraded.set_scheme("https").ok()?;
    Some(upgraded)
}

fn host_hash(host: &str) -> [u8; 32] {
    let mut wire = Vec::with_capacity(host.len() + 2);
    for label in host.split('.') {
        wire.push(label.len() as u8);
        wire.extend(label.bytes().map(|byte| byte.to_ascii_lowercase()));
    }
    wire.push(0);
    Sha256::digest(&wire).into()
}

fn eligible_host(url: &Url) -> Option<&str> {
    let Host::Domain(host) = url.host()? else { return None };
    let host = host.strip_suffix('.').unwrap_or(host);
    (host != "localhost" && !host.ends_with(".localhost") && valid_hostname(host)).then_some(host)
}

fn valid_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 { return false; }
    let mut last_starts_alphanumeric = false;
    for label in host.split('.') {
        if label.is_empty() || label.len() > 63 || !label.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_') {
            return false;
        }
        last_starts_alphanumeric = label.as_bytes()[0].is_ascii_alphanumeric();
    }
    last_starts_alphanumeric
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
