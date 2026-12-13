use profile_cookies::{CanonicalCookie, ChromeTime, PartitionKey, Priority as DbPriority, SameSite as DbSameSite, SourceScheme, SourceType};
use url_parser::{Host, Url};

use crate::parsed::{ParsedCookie, Priority, SameSite, is_valid_cookie_name_str, is_valid_cookie_value_str};
use crate::status::{InclusionStatus, exclusion, warning};

pub const PORT_UNSPECIFIED: i32 = -1;

pub const DEFAULT_COOKIEABLE_SCHEMES: [&str; 4] = ["http", "https", "ws", "wss"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessSemantics {
    Unknown,
    NonLegacy,
    Legacy,
}

impl AccessSemantics {
    pub const fn numeric(self) -> i32 {
        match self {
            Self::Unknown => -1,
            Self::NonLegacy => 0,
            Self::Legacy => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectiveSameSite {
    NoRestriction,
    LaxMode,
    StrictMode,
    LaxModeAllowUnsafe,
    Undefined,
}

impl EffectiveSameSite {
    pub const fn numeric(self) -> i32 {
        match self {
            Self::NoRestriction => 0,
            Self::LaxMode => 1,
            Self::StrictMode => 2,
            Self::LaxModeAllowUnsafe => 3,
            Self::Undefined => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextType {
    CrossSite,
    SameSiteLaxMethodUnsafe,
    SameSiteLax,
    SameSiteStrict,
}

impl ContextType {
    pub const fn from_numeric(value: u8) -> Self {
        match value {
            1 => Self::SameSiteLaxMethodUnsafe,
            2 => Self::SameSiteLax,
            3 => Self::SameSiteStrict,
            _ => Self::CrossSite,
        }
    }

    pub const fn numeric(self) -> i32 {
        match self {
            Self::CrossSite => 0,
            Self::SameSiteLaxMethodUnsafe => 1,
            Self::SameSiteLax => 2,
            Self::SameSiteStrict => 3,
        }
    }
}

impl PartialOrd for ContextType {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.numeric().cmp(&other.numeric()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CookieOptions {
    pub exclude_httponly: bool,
    pub return_excluded_cookies: bool,
    pub update_access_time: bool,
    pub context: ContextType,
}

impl CookieOptions {
    pub fn from_bits(flags: u8, context: u8) -> Self {
        Self {
            exclude_httponly: flags & 1 != 0,
            return_excluded_cookies: flags & 2 != 0,
            update_access_time: flags & 4 != 0,
            context: ContextType::from_numeric(context),
        }
    }
}

#[derive(Clone, Debug)]
pub struct AccessResult {
    pub effective_same_site: EffectiveSameSite,
    pub status: InclusionStatus,
    pub access_semantics: AccessSemantics,
    pub allowed_to_access_secure_cookies: bool,
}

impl AccessResult {
    pub fn include(&self) -> bool {
        self.status.is_include()
    }
}

pub struct CreateResult {
    pub cookie: Option<CanonicalCookie>,
    pub status: InclusionStatus,
}

pub fn describe(cookie: &CanonicalCookie) -> String {
    let mut out = String::new();
    out.push_str(&format!("name={}", hex(cookie.name.as_bytes())));
    out.push_str(&format!(" value={}", hex(cookie.value.as_bytes())));
    out.push_str(&format!(" domain={}", hex(cookie.domain.as_bytes())));
    out.push_str(&format!(" path={}", hex(cookie.path.as_bytes())));
    out.push_str(&format!(" creation={}", cookie.creation.windows_epoch_micros()));
    out.push_str(&format!(" expiry={}", cookie.expiry.windows_epoch_micros()));
    out.push_str(&format!(" last_access={}", cookie.last_access.windows_epoch_micros()));
    out.push_str(&format!(" last_update={}", cookie.last_update.windows_epoch_micros()));
    out.push_str(&format!(" secure={}", u8::from(cookie.secure)));
    out.push_str(&format!(" httponly={}", u8::from(cookie.http_only)));
    out.push_str(&format!(" samesite={}", db_same_site_numeric(cookie.same_site)));
    out.push_str(&format!(" priority={}", cookie.priority.to_db()));
    out.push_str(&format!(" scheme={}", cookie.source_scheme.to_db()));
    out.push_str(&format!(" port={}", cookie.source_port));
    out.push_str(&format!(" source={}", cookie.source_type.to_db()));
    match &cookie.partition_key {
        Some(key) => out.push_str(&format!(
            " partition={}:{}",
            hex(key.top_level_site.as_bytes()),
            u8::from(key.has_cross_site_ancestor)
        )),
        None => out.push_str(" partition=-"),
    }
    out
}

fn db_same_site_numeric(same_site: DbSameSite) -> i32 {
    match same_site {
        DbSameSite::Unspecified => -1,
        DbSameSite::NoRestriction => 0,
        DbSameSite::Lax => 1,
        DbSameSite::Strict => 2,
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn db_same_site(same_site: SameSite) -> DbSameSite {
    match same_site {
        SameSite::Unspecified => DbSameSite::Unspecified,
        SameSite::None => DbSameSite::NoRestriction,
        SameSite::Lax => DbSameSite::Lax,
        SameSite::Strict => DbSameSite::Strict,
    }
}

fn db_priority(priority: Priority) -> DbPriority {
    match priority {
        Priority::Low => DbPriority::Low,
        Priority::Medium => DbPriority::Medium,
        Priority::High => DbPriority::High,
    }
}

pub fn source_type(value: u8) -> SourceType {
    match value {
        1 => SourceType::Http,
        2 => SourceType::Script,
        _ => SourceType::Other,
    }
}

pub fn scheme_is_cryptographic(scheme: &str) -> bool {
    matches!(scheme, "https" | "wss")
}

pub fn is_localhost(url: &Url) -> bool {
    let Some(host) = url.host() else { return false };
    match host {
        Host::Domain(domain) => {
            let domain = domain.to_ascii_lowercase();
            domain == "localhost" || domain.ends_with(".localhost")
        }
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
    }
}

pub fn effective_int_port(url: &Url) -> i32 {
    url.port_or_known_default().map_or(PORT_UNSPECIFIED, i32::from)
}

pub fn schemeful_site(site: &str) -> String {
    let Ok(url) = Url::parse(site) else { return site.to_string() };
    let Some(host) = url.host_str() else { return site.to_string() };
    let scheme = url.scheme();
    if matches!(scheme, "http" | "https" | "ws" | "wss") {
        let registrable = manganese_url::private_domain_and_registry(host);
        let host = if registrable.is_empty() { host } else { registrable };
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}")
    }
}

pub fn provisional_access_scheme(url: &Url) -> u8 {
    if scheme_is_cryptographic(url.scheme()) {
        2
    } else if is_localhost(url) {
        1
    } else {
        0
    }
}

fn cookie_domain_as_host(domain: &str) -> String {
    domain.strip_prefix('.').unwrap_or(domain).to_string()
}

fn get_effective_domain(scheme: &str, host: &str) -> String {
    if matches!(scheme, "http" | "https" | "ws" | "wss") {
        manganese_url::private_domain_and_registry(host).to_string()
    } else {
        cookie_domain_as_host(host)
    }
}

fn canonicalize_host(host: &str) -> String {
    host.to_ascii_lowercase()
}

pub fn get_cookie_domain_with_string(url: &Url, domain: &str, status: &mut InclusionStatus) -> Option<String> {
    if !domain.is_ascii() {
        status.add_warning(warning::DOMAIN_NON_ASCII);
    }
    let url_host = url.host_str()?;
    if url_host.ends_with("..") {
        return None;
    }
    let is_host_ip = matches!(url.host(), Some(Host::Ipv4(_) | Host::Ipv6(_)));
    let domain_matches_host = url_host.eq_ignore_ascii_case(domain)
        || domain.strip_prefix('.').is_some_and(|domain| url_host.eq_ignore_ascii_case(domain));
    if domain.is_empty() || (is_host_ip && domain_matches_host) {
        return Some(url_host.to_string());
    } else if is_host_ip {
        return None;
    }
    if domain.contains('%') {
        return None;
    }
    let mut cookie_domain = canonicalize_host(domain);
    if cookie_domain.is_empty() {
        return None;
    }
    if !cookie_domain.starts_with('.') {
        cookie_domain.insert(0, '.');
    }
    let url_domain_and_registry = get_effective_domain(url.scheme(), url_host);
    if url_domain_and_registry.is_empty() {
        let normalized = domain.strip_prefix('.').unwrap_or(domain).to_ascii_lowercase();
        return if url_host == normalized { Some(normalized) } else { None };
    }
    let cookie_domain_and_registry = get_effective_domain(url.scheme(), &cookie_domain);
    if url_domain_and_registry != cookie_domain_and_registry {
        status.add_exclusion(exclusion::DOMAIN_MISMATCH);
        return None;
    }
    let is_suffix = if url_host.len() < cookie_domain.len() {
        !cookie_domain.starts_with('.') || cookie_domain[1..] != *url_host
    } else {
        !url_host.ends_with(&cookie_domain)
    };
    if is_suffix { None } else { Some(cookie_domain) }
}

pub fn canon_path_with_string(url: &Url, path: &str) -> String {
    if let Some(stripped) = path.strip_prefix('/') {
        return format!("/{stripped}");
    }
    let url_path = url.path();
    match url_path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(index) => url_path[..index].to_string(),
    }
}

pub fn is_domain_match(domain: &str, host: &str) -> bool {
    if host == domain {
        return true;
    }
    if !domain.starts_with('.') {
        return false;
    }
    if domain[1..] == *host {
        return true;
    }
    host.len() > domain.len() && host.ends_with(domain)
}

pub fn is_on_path(cookie_path: &str, url_path: &str) -> bool {
    if cookie_path.is_empty() {
        return false;
    }
    if !url_path.starts_with(cookie_path) {
        return false;
    }
    if cookie_path.len() != url_path.len() && !cookie_path.ends_with('/') && url_path.as_bytes()[cookie_path.len()] != b'/' {
        return false;
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prefix {
    None,
    Secure,
    Host,
    Http,
    HostHttp,
}

fn starts_with_ignore_ascii_case(value: &str, prefix: &str) -> bool {
    value.len() >= prefix.len() && value.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

fn get_cookie_prefix(name: &str) -> Prefix {
    for (prefix, kind) in [
        ("__Secure-", Prefix::Secure),
        ("__Host-Http-", Prefix::HostHttp),
        ("__Http-", Prefix::Http),
        ("__Host-", Prefix::Host),
    ] {
        if starts_with_ignore_ascii_case(name, prefix) {
            return kind;
        }
    }
    Prefix::None
}

fn has_hidden_prefix_name(value: &str) -> bool {
    let trimmed = value.trim_start_matches([' ', '\t']);
    ["__Secure-", "__Host-Http-", "__Http-", "__Host-"]
        .iter()
        .any(|prefix| starts_with_ignore_ascii_case(trimmed, prefix))
}

fn has_valid_secure_prefix_attributes(url: Option<&Url>, secure: bool) -> bool {
    if !secure {
        return false;
    }
    match url {
        Some(url) => provisional_access_scheme(url) != 0,
        None => true,
    }
}

fn has_valid_host_prefix_attributes(url: Option<&Url>, secure: bool, domain: &str, path: &str) -> bool {
    if !has_valid_secure_prefix_attributes(url, secure) || path != "/" {
        return false;
    }
    match url {
        Some(url) => has_host_prefix_domain(url, domain),
        None => !domain.is_empty() && !domain.starts_with('.'),
    }
}

fn has_host_prefix_domain(url: &Url, domain: &str) -> bool {
    domain.is_empty()
        || (matches!(url.host(), Some(Host::Ipv4(_) | Host::Ipv6(_))) && url.host_str() == Some(domain))
}

fn has_valid_http_prefix_attributes(url: Option<&Url>, secure: bool, http_only: bool) -> bool {
    has_valid_secure_prefix_attributes(url, secure) && http_only
}

fn is_cookie_prefix_valid(prefix: Prefix, url: Option<&Url>, secure: bool, http_only: bool, domain: &str, path: &str) -> bool {
    match prefix {
        Prefix::None => true,
        Prefix::Secure => has_valid_secure_prefix_attributes(url, secure),
        Prefix::Host => has_valid_host_prefix_attributes(url, secure, domain, path),
        Prefix::Http => has_valid_http_prefix_attributes(url, secure, http_only),
        Prefix::HostHttp => {
            has_valid_http_prefix_attributes(url, secure, http_only) && has_valid_host_prefix_attributes(url, secure, domain, path)
        }
    }
}

fn is_cookie_partitioned_valid(url: Option<&Url>, secure: bool, has_partition: bool) -> bool {
    if !has_partition {
        return true;
    }
    let trustworthy = url.is_none_or(|url| provisional_access_scheme(url) != 0);
    trustworthy && secure
}

pub fn get_and_adjust_port_for_trustworthy_urls(url: &Url, url_is_trustworthy: bool) -> i32 {
    let port = effective_int_port(url);
    if !url_is_trustworthy || scheme_is_cryptographic(url.scheme()) {
        return port;
    }
    if matches!(url.scheme(), "http" | "ws") && port == 80 { 443 } else { port }
}

pub const WINDOWS_TO_UNIX_EPOCH_MICROS: i64 = 11_644_473_600_000_000;
const MAX_AGE_400_DAYS_MICROS: i64 = 400 * 24 * 60 * 60 * 1_000_000;

pub fn now_windows(now_unix_micros: i64) -> i64 {
    now_unix_micros.saturating_add(WINDOWS_TO_UNIX_EPOCH_MICROS)
}

fn parse_i64_exact(text: &str) -> Result<i64, bool> {
    let bytes = text.as_bytes();
    let mut index = 0;
    let negative = match bytes.first() {
        Some(b'-') => {
            index = 1;
            true
        }
        Some(b'+') => {
            index = 1;
            false
        }
        _ => false,
    };
    if index >= bytes.len() {
        return Err(false);
    }
    let mut value: i128 = 0;
    let mut overflow = false;
    for &byte in &bytes[index..] {
        if !byte.is_ascii_digit() {
            return Err(false);
        }
        value = value.saturating_mul(10).saturating_add(i128::from(byte - b'0'));
        if value > i128::from(i64::MAX) + 1 {
            overflow = true;
        }
    }
    if negative {
        value = -value;
    }
    if overflow || value < i128::from(i64::MIN) || value > i128::from(i64::MAX) {
        return Err(true);
    }
    Ok(value as i64)
}

fn parse_expiration(parsed: &ParsedCookie, current: i64, server_time: i64) -> i64 {
    if let Some(max_age) = parsed.max_age() {
        match parse_i64_exact(max_age) {
            Ok(value) if value <= 0 => return i64::MIN,
            Ok(value) => return current.saturating_add(value.saturating_mul(1_000_000)),
            Err(true) => {
                return if max_age.trim_start().starts_with('-') { i64::MIN } else { i64::MAX };
            }
            Err(false) => {}
        }
    }
    let Some(expires) = parsed.expires() else { return 0 };
    if expires.is_empty() {
        return 0;
    }
    let parsed_expiry = parse_cookie_expiration_time(expires);
    if parsed_expiry == 0 {
        return 0;
    }
    parsed_expiry.saturating_add(current.saturating_sub(server_time))
}

fn validate_and_adjust_expiry_date(expiry: i64, creation: i64) -> i64 {
    if expiry == 0 {
        return 0;
    }
    let maximum = creation.saturating_add(MAX_AGE_400_DAYS_MICROS);
    if expiry > maximum { maximum } else { expiry }
}

fn parse_cookie_expiration_time(text: &str) -> i64 {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let mut exploded = Exploded::default();
    let mut found_day = false;
    let mut found_month = false;
    let mut found_time = false;
    let mut found_year = false;
    for token in text.split(|c: char| "\t !\"#$%&'()*+,-./;<=>?@[\\]^_`{|}~".contains(c)) {
        if token.is_empty() {
            continue;
        }
        let bytes = token.as_bytes();
        if !bytes[0].is_ascii_digit() {
            if !found_month {
                for (index, month) in MONTHS.iter().enumerate() {
                    if starts_with_ignore_ascii_case(token, month) {
                        exploded.month = index as i32 + 1;
                        found_month = true;
                        break;
                    }
                }
            }
        } else if token.contains(':') {
            let parts: Vec<&str> = token.split(':').collect();
            if !found_time {
                if parts.len() == 3 {
                    if let (Ok(hour), Ok(minute), Ok(second)) =
                        (parts[0].parse::<u32>(), parts[1].parse::<u32>(), parts[2].parse::<u32>())
                    {
                        exploded.hour = hour as i32;
                        exploded.minute = minute as i32;
                        exploded.second = second as i32;
                        found_time = true;
                    }
                }
            }
        } else if !found_day && token.len() <= 2 {
            if let Ok(day) = token.parse::<i32>() {
                exploded.day = day;
                found_day = true;
            }
        } else if !found_year && token.len() <= 5 {
            if let Ok(year) = token.parse::<i32>() {
                exploded.year = year;
                found_year = true;
            }
        }
    }
    if !(found_day && found_month && found_time && found_year) {
        return 0;
    }
    if (70..=99).contains(&exploded.year) {
        exploded.year += 1900;
    } else if (0..=69).contains(&exploded.year) {
        exploded.year += 2000;
    }
    saturated_time_from_utc_exploded(exploded)
}

#[derive(Clone, Copy, Default)]
struct Exploded {
    year: i32,
    month: i32,
    day: i32,
    hour: i32,
    minute: i32,
    second: i32,
}

fn saturated_time_from_utc_exploded(exploded: Exploded) -> i64 {
    if !(1..=12).contains(&exploded.month) || exploded.day < 1 || exploded.day > 31 || exploded.hour < 0 || exploded.hour > 23
        || exploded.minute < 0 || exploded.minute > 59 || exploded.second < 0 || exploded.second > 59
    {
        return 0;
    }
    if exploded.year > 9999 {
        return i64::MAX;
    }
    if exploded.year < 1 {
        return 1;
    }
    if exploded.day > days_in_month(exploded.year, exploded.month) {
        return 0;
    }
    let unix_micros = unix_micros_from_civil(exploded.year, exploded.month, exploded.day, exploded.hour, exploded.minute, exploded.second);
    let windows = unix_micros.saturating_add(WINDOWS_TO_UNIX_EPOCH_MICROS);
    if windows == 0 { 1 } else { windows }
}

fn days_in_month(year: i32, month: i32) -> i32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 { 29 } else { 28 },
        _ => 0,
    }
}

fn unix_micros_from_civil(year: i32, month: i32, day: i32, hour: i32, minute: i32, second: i32) -> i64 {
    let mut year = i64::from(year);
    let month = i64::from(month);
    let day = i64::from(day);
    year -= i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = days * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second);
    seconds * 1_000_000
}

fn parse_token_string(token: &str) -> String {
    crate::parsed::parse_token_string(token.as_bytes())
}

fn value_matches_parsed_value(value: &str) -> bool {
    crate::parsed::valid_string_piece_for_value(value.as_bytes()).len() == value.len()
}

pub fn create(url: &Url, line: &str, creation: i64, partition_key: Option<PartitionKey>, source_type: SourceType) -> CreateResult {
    let mut status = InclusionStatus::default();
    if url.cannot_be_a_base() {
        status.add_exclusion(exclusion::FAILURE_TO_STORE);
        return CreateResult { cookie: None, status };
    }
    let parsed = ParsedCookie::parse(line.as_bytes(), &mut status);
    if !parsed.is_valid() {
        return CreateResult { cookie: None, status };
    }
    if parsed.name().is_empty() && parsed.value().contains('=') {
        status.add_exclusion(exclusion::AMBIGUOUS_SERIALIZATION);
    }
    let domain = get_cookie_domain_with_string(url, parsed.domain().unwrap_or(""), &mut status);
    if domain.is_none() {
        status.add_exclusion(exclusion::INVALID_DOMAIN);
    }
    let path = canon_path_with_string(url, parsed.path().unwrap_or(""));
    let prefix = get_cookie_prefix(&parsed.name());
    let mut prefix_valid = is_cookie_prefix_valid(
        prefix,
        Some(url),
        parsed.is_secure(),
        parsed.is_http_only(),
        parsed.domain().unwrap_or(""),
        parsed.path().unwrap_or(""),
    );
    if parsed.name().is_empty() {
        prefix_valid = !has_hidden_prefix_name(&parsed.value());
    }
    if !prefix_valid {
        status.add_exclusion(exclusion::INVALID_PREFIX);
    }
    let partitioned = parsed.is_partitioned();
    if !is_cookie_partitioned_valid(Some(url), parsed.is_secure(), partitioned && partition_key.is_some()) {
        status.add_exclusion(exclusion::INVALID_PARTITIONED);
    }
    let partition_key = if partitioned { partition_key } else { None };
    if !status.is_include() {
        return CreateResult { cookie: None, status };
    }
    let source_scheme = if parsed.is_secure() || scheme_is_cryptographic(url.scheme()) {
        if !scheme_is_cryptographic(url.scheme()) {
            status.add_warning(warning::TENTATIVELY_ALLOWING_SECURE_SOURCE_SCHEME);
        }
        SourceScheme::Secure
    } else {
        SourceScheme::NonSecure
    };
    let source_port = get_and_adjust_port_for_trustworthy_urls(url, parsed.is_secure());
    let expiry = validate_and_adjust_expiry_date(parse_expiration(&parsed, creation, creation), creation);
    let cookie = CanonicalCookie {
        name: parsed.name(),
        value: parsed.value(),
        domain: domain.unwrap_or_default(),
        path,
        creation: ChromeTime::from_windows_epoch_micros(creation),
        expiry: ChromeTime::from_windows_epoch_micros(expiry),
        last_access: ChromeTime::from_windows_epoch_micros(creation),
        last_update: ChromeTime::from_windows_epoch_micros(creation),
        secure: parsed.is_secure(),
        http_only: parsed.is_http_only(),
        same_site: db_same_site(parsed.same_site()),
        priority: db_priority(parsed.priority()),
        partition_key,
        source_scheme,
        source_port,
        source_type,
    };
    if !is_canonical(&cookie) {
        status.add_exclusion(exclusion::FAILURE_TO_STORE);
        return CreateResult { cookie: None, status };
    }
    CreateResult { cookie: Some(cookie), status }
}

#[cfg(test)]
pub(crate) fn is_canonical_public(cookie: &CanonicalCookie) -> bool {
    is_canonical(cookie)
}

fn is_canonical(cookie: &CanonicalCookie) -> bool {
    if validate_and_adjust_expiry_date(cookie.expiry.windows_epoch_micros(), cookie.creation.windows_epoch_micros()) != cookie.expiry.windows_epoch_micros() {
        return false;
    }
    is_canonical_for_from_storage(cookie)
}

/// Validates debugger cookie attributes against the synthesized origin.
/// The origin uses the path and host from the debugger's domain string. Its
/// port defaults to the standard port for the cookie's secure attribute.
pub fn sanitize_debugger_cookie(url: &Url, mut cookie: CanonicalCookie, now: ChromeTime) -> Option<CanonicalCookie> {
    let mut status = InclusionStatus::default();
    let prefix = get_cookie_prefix(&cookie.name);
    if cookie.name.len().saturating_add(cookie.value.len()) > 4096 || cookie.domain.len() > 1024
        || cookie.name.is_empty() && cookie.value.is_empty()
        || !value_matches_parsed_value(&cookie.domain) || !value_matches_parsed_value(&cookie.path)
        || matches!(prefix, Prefix::Host | Prefix::HostHttp)
            && (cookie.path != "/" || !has_host_prefix_domain(url, &cookie.domain)) {
        return None;
    }
    cookie.domain = get_cookie_domain_with_string(url, &cookie.domain, &mut status)?;
    let path = canon_path_with_string(url, &cookie.path).replace('\t', "%09");
    let mut path_url = Url::parse("https://localhost/").expect("a valid base for debugger cookie paths");
    path_url.set_path(&path);
    cookie.path = path_url.path().to_owned();
    if cookie.path.len() > 1024 { return None; }
    cookie.creation = now;
    cookie.expiry = ChromeTime::from_windows_epoch_micros(validate_and_adjust_expiry_date(
        cookie.expiry.windows_epoch_micros(), now.windows_epoch_micros()));
    cookie.source_scheme = if cookie.secure { SourceScheme::Secure } else { SourceScheme::NonSecure };
    cookie.source_port = url.port().map_or(if cookie.secure { 443 } else { 80 }, i32::from);
    (status.is_include() && is_canonical(&cookie)).then_some(cookie)
}

fn is_canonical_for_from_storage(cookie: &CanonicalCookie) -> bool {
    if parse_token_string(&cookie.name) != cookie.name {
        return false;
    }
    if !value_matches_parsed_value(&cookie.value) {
        return false;
    }
    if !is_valid_cookie_name_str(&cookie.name) || !is_valid_cookie_value_str(&cookie.value) {
        return false;
    }
    if !cookie.last_access.is_null() && cookie.creation.is_null() {
        return false;
    }
    if canonicalize_host(&cookie.domain) != cookie.domain {
        return false;
    }
    if cookie.path.is_empty() || !cookie.path.starts_with('/') {
        return false;
    }
    let prefix = get_cookie_prefix(&cookie.name);
    if !is_cookie_prefix_valid(prefix, None, cookie.secure, cookie.http_only, &cookie.domain, &cookie.path) {
        return false;
    }
    if cookie.name.is_empty() && has_hidden_prefix_name(&cookie.value) {
        return false;
    }
    if cookie.name.is_empty() && cookie.value.contains('=') {
        return false;
    }
    if cookie.partition_key.is_some() && !cookie.secure {
        return false;
    }
    true
}

pub fn is_persistent(cookie: &CanonicalCookie) -> bool {
    !cookie.expiry.is_null()
}

pub fn is_expired(cookie: &CanonicalCookie, current: i64) -> bool {
    !cookie.expiry.is_null() && current >= cookie.expiry.windows_epoch_micros()
}

fn effective_same_site(cookie: &CanonicalCookie, now: i64) -> EffectiveSameSite {
    match cookie.same_site {
        DbSameSite::Unspecified => {
            let age = now.saturating_sub(cookie.creation.windows_epoch_micros());
            if age <= 120_000_000 { EffectiveSameSite::LaxModeAllowUnsafe } else { EffectiveSameSite::LaxMode }
        }
        DbSameSite::NoRestriction => EffectiveSameSite::NoRestriction,
        DbSameSite::Lax => EffectiveSameSite::LaxMode,
        DbSameSite::Strict => EffectiveSameSite::StrictMode,
    }
}

fn apply_same_site_warning(status: &mut InclusionStatus, cookie: &CanonicalCookie, effective: EffectiveSameSite, context: ContextType, is_set: bool) {
    let declared = cookie.same_site;
    if declared == DbSameSite::Unspecified && context.numeric() < ContextType::SameSiteLax.numeric() {
        status.add_warning(warning::SAMESITE_UNSPECIFIED_CROSS_SITE_CONTEXT);
    }
    if effective == EffectiveSameSite::LaxModeAllowUnsafe && context == ContextType::SameSiteLaxMethodUnsafe {
        status.remove_warning(warning::SAMESITE_UNSPECIFIED_CROSS_SITE_CONTEXT);
        status.add_warning(warning::SAMESITE_UNSPECIFIED_LAX_ALLOW_UNSAFE);
    }
    if declared == DbSameSite::NoRestriction && !cookie.secure {
        status.add_warning(warning::SAMESITE_NONE_INSECURE);
    }
    let _ = is_set;
    status.maybe_clear_same_site_warning();
}

pub fn include_for_request_url(cookie: &CanonicalCookie, url: &Url, options: &CookieOptions, now: i64) -> AccessResult {
    let mut status = InclusionStatus::default();
    if options.exclude_httponly && cookie.http_only {
        status.add_exclusion(exclusion::HTTP_ONLY);
    }
    let access_scheme = provisional_access_scheme(url);
    let mut allowed_secure = false;
    match access_scheme {
        0 => {
            if cookie.secure {
                status.add_exclusion(exclusion::SECURE_ONLY);
            }
        }
        1 => {
            allowed_secure = true;
            if cookie.secure {
                status.add_warning(warning::SECURE_ACCESS_GRANTED_NON_CRYPTOGRAPHIC);
            }
        }
        _ => allowed_secure = true,
    }
    if cookie.source_scheme == SourceScheme::Secure && access_scheme == 0 && !status.has_exclusion(exclusion::SECURE_ONLY) {
        status.add_warning(warning::SCHEME_MISMATCH);
    } else if cookie.source_scheme == SourceScheme::NonSecure && access_scheme == 2 {
        status.add_warning(warning::SCHEME_MISMATCH);
    }
    let url_port = effective_int_port(url);
    let port_matches = url_port == cookie.source_port || cookie.source_port == PORT_UNSPECIFIED || cookie.domain.starts_with('.');
    let trustworthy_and_443 = access_scheme == 1 && cookie.source_port == 443;
    if !port_matches && !trustworthy_and_443 {
        status.add_warning(warning::PORT_MISMATCH);
    }
    let Some(host) = url.host_str() else {
        status.add_exclusion(exclusion::DOMAIN_MISMATCH);
        return AccessResult { effective_same_site: EffectiveSameSite::Undefined, status, access_semantics: AccessSemantics::Unknown, allowed_to_access_secure_cookies: allowed_secure };
    };
    if !is_domain_match(&cookie.domain, host) {
        status.add_exclusion(exclusion::DOMAIN_MISMATCH);
    }
    if !is_on_path(&cookie.path, url.path()) {
        status.add_exclusion(exclusion::NOT_ON_PATH);
    }
    let effective = effective_same_site(cookie, now);
    match effective {
        EffectiveSameSite::StrictMode => {
            if options.context.numeric() < ContextType::SameSiteStrict.numeric() {
                status.add_exclusion(exclusion::SAMESITE_STRICT);
            }
        }
        EffectiveSameSite::LaxMode => {
            if options.context.numeric() < ContextType::SameSiteLax.numeric() {
                status.add_exclusion(if cookie.same_site == DbSameSite::Unspecified {
                    exclusion::SAMESITE_UNSPECIFIED_TREATED_AS_LAX
                } else {
                    exclusion::SAMESITE_LAX
                });
            }
        }
        EffectiveSameSite::LaxModeAllowUnsafe => {
            if options.context.numeric() < ContextType::SameSiteLaxMethodUnsafe.numeric() {
                status.add_exclusion(exclusion::SAMESITE_UNSPECIFIED_TREATED_AS_LAX);
            }
        }
        _ => {}
    }
    if cookie.same_site == DbSameSite::NoRestriction && !cookie.secure {
        status.add_exclusion(exclusion::SAMESITE_NONE_INSECURE);
    }
    apply_same_site_warning(&mut status, cookie, effective, options.context, false);
    AccessResult {
        effective_same_site: effective,
        status,
        access_semantics: AccessSemantics::Unknown,
        allowed_to_access_secure_cookies: allowed_secure,
    }
}

pub fn is_set_permitted_in_context(cookie: &CanonicalCookie, source_url: &Url, options: &CookieOptions, now: i64) -> AccessResult {
    let mut status = InclusionStatus::default();
    if !DEFAULT_COOKIEABLE_SCHEMES.contains(&source_url.scheme()) {
        status.add_exclusion(exclusion::NONCOOKIEABLE_SCHEME);
    }
    let Some(host) = source_url.host_str() else {
        status.add_exclusion(exclusion::DOMAIN_MISMATCH);
        return AccessResult { effective_same_site: EffectiveSameSite::Undefined, status, access_semantics: AccessSemantics::Unknown, allowed_to_access_secure_cookies: false };
    };
    if !is_domain_match(&cookie.domain, host) {
        status.add_exclusion(exclusion::DOMAIN_MISMATCH);
    }
    set_access(cookie, options, now, status, provisional_access_scheme(source_url))
}

pub(crate) fn debugger_set_access(cookie: &CanonicalCookie, options: &CookieOptions, now: i64) -> AccessResult {
    set_access(cookie, options, now, InclusionStatus::default(), 2)
}

fn set_access(cookie: &CanonicalCookie, options: &CookieOptions, now: i64, mut status: InclusionStatus, access_scheme: u8) -> AccessResult {
    let mut allowed_secure = false;
    match access_scheme {
        0 => {
            if cookie.secure {
                status.add_exclusion(exclusion::SECURE_ONLY);
            }
        }
        2 => allowed_secure = true,
        _ => {
            allowed_secure = true;
            if cookie.secure {
                status.add_warning(warning::SECURE_ACCESS_GRANTED_NON_CRYPTOGRAPHIC);
            }
        }
    }
    if options.exclude_httponly && cookie.http_only {
        status.add_exclusion(exclusion::HTTP_ONLY);
    }
    if cookie.same_site == DbSameSite::NoRestriction && !cookie.secure {
        status.add_exclusion(exclusion::SAMESITE_NONE_INSECURE);
    }
    let effective = effective_same_site(cookie, now);
    match effective {
        EffectiveSameSite::StrictMode => {
            if options.context.numeric() < ContextType::SameSiteLax.numeric() {
                status.add_exclusion(exclusion::SAMESITE_STRICT);
            }
        }
        EffectiveSameSite::LaxMode | EffectiveSameSite::LaxModeAllowUnsafe => {
            if options.context.numeric() < ContextType::SameSiteLax.numeric() {
                status.add_exclusion(if cookie.same_site == DbSameSite::Unspecified {
                    exclusion::SAMESITE_UNSPECIFIED_TREATED_AS_LAX
                } else {
                    exclusion::SAMESITE_LAX
                });
            }
        }
        _ => {}
    }
    apply_same_site_warning(&mut status, cookie, effective, options.context, true);
    AccessResult {
        effective_same_site: effective,
        status,
        access_semantics: AccessSemantics::Unknown,
        allowed_to_access_secure_cookies: allowed_secure,
    }
}

pub fn get_key(domain: &str) -> String {
    let effective = get_effective_domain("http", domain);
    if effective.is_empty() { cookie_domain_as_host(domain) } else { cookie_domain_as_host(&effective) }
}

pub fn ref_unique_key(cookie: &CanonicalCookie) -> (Option<PartitionKey>, String, String, String) {
    (cookie.partition_key.clone(), cookie.name.clone(), cookie.domain.clone(), cookie.path.clone())
}

pub fn is_equivalent(a: &CanonicalCookie, b: &CanonicalCookie) -> bool {
    ref_unique_key(a) == ref_unique_key(b)
}

pub fn is_equivalent_for_secure_cookie_matching(new_cookie: &CanonicalCookie, secure_cookie: &CanonicalCookie) -> bool {
    if new_cookie.partition_key != secure_cookie.partition_key {
        return false;
    }
    if new_cookie.name != secure_cookie.name {
        return false;
    }
    let domain_a = cookie_domain_as_host(&new_cookie.domain);
    let domain_b = cookie_domain_as_host(&secure_cookie.domain);
    let domain_match = is_subdomain_of(&domain_a, &domain_b) || is_subdomain_of(&domain_b, &domain_a);
    let path_match = is_on_path(&secure_cookie.path, &new_cookie.path);
    domain_match && path_match
}

fn is_subdomain_of(host: &str, domain: &str) -> bool {
    host == domain || (host.len() > domain.len() && host.ends_with(domain) && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
}

pub fn build_cookie_line(cookies: &[&CanonicalCookie]) -> String {
    let mut line = String::new();
    for cookie in cookies {
        if !line.is_empty() {
            line.push_str("; ");
        }
        if !cookie.name.is_empty() {
            line.push_str(&cookie.name);
            line.push('=');
        }
        line.push_str(&cookie.value);
    }
    line
}
