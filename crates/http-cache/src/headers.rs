//! The freshness, age and validation rules `net::HttpResponseHeaders` applies
//! to cached responses, plus the header edits the HTTP cache performs.

use http1::response_headers::HttpResponseHeaders;

pub const CACHE_CONTROL: &[u8] = b"cache-control";
pub const NO_STORE: &[u8] = b"no-store";
pub const NO_CACHE: &[u8] = b"no-cache";
pub const MUST_REVALIDATE: &[u8] = b"must-revalidate";
pub const MAX_AGE: &[u8] = b"max-age=";
pub const STALE_WHILE_REVALIDATE: &[u8] = b"stale-while-revalidate=";

/// Non-updated response headers from a 304 or 206, per Mozilla's
/// `nsHttpResponseHead.cpp`, plus the `x-content-` and `x-webkit-` prefixes.
const NON_UPDATED: [&[u8]; 19] = [
    b"connection",
    b"proxy-connection",
    b"keep-alive",
    b"www-authenticate",
    b"proxy-authenticate",
    b"proxy-authorization",
    b"te",
    b"trailer",
    b"transfer-encoding",
    b"upgrade",
    b"content-location",
    b"content-md5",
    b"etag",
    b"content-encoding",
    b"content-range",
    b"content-type",
    b"content-length",
    b"x-frame-options",
    b"x-xss-protection",
];

const NON_UPDATED_PREFIXES: [&[u8]; 2] = [b"x-content-", b"x-webkit-"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Validation {
    None,
    Asynchronous,
    Synchronous,
}

pub fn lines(headers: &HttpResponseHeaders) -> Vec<(Vec<u8>, Vec<u8>)> {
    headers.header_lines().into_iter().map(|(name, value)| (name.to_vec(), value.to_vec())).collect()
}

pub fn build(status_line: &[u8], lines: &[(Vec<u8>, Vec<u8>)]) -> HttpResponseHeaders {
    let mut raw = Vec::new();
    raw.extend_from_slice(status_line);
    for (name, value) in lines {
        raw.extend_from_slice(b"\r\n");
        raw.extend_from_slice(name);
        raw.extend_from_slice(b": ");
        raw.extend_from_slice(value);
    }
    raw.extend_from_slice(b"\r\n\r\n");
    HttpResponseHeaders::try_to_create(&raw).expect("a status line and header names form a response")
}

pub fn has_header_value(headers: &HttpResponseHeaders, name: &[u8], value: &[u8]) -> bool {
    headers.has_header_value(name, value)
}

pub fn first_value(headers: &HttpResponseHeaders, name: &[u8]) -> Option<Vec<u8>> {
    headers.enumerate_header(name).next().map(<[u8]>::to_vec)
}

fn eq_ignore_ascii_case(left: &[u8], right: &[u8]) -> bool {
    left.eq_ignore_ascii_case(right)
}

fn starts_with_ignore_ascii_case(value: &[u8], prefix: &[u8]) -> bool {
    value.len() >= prefix.len() && value[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// `base::Time::FromString` for the three RFC 7231 HTTP-date forms, all with a
/// `GMT` zone. Microseconds since the Unix epoch.
pub fn parse_http_date(value: &[u8]) -> Option<i64> {
    let text = std::str::from_utf8(value).ok()?.trim();
    let (date, rest) = match text.split_once(", ") {
        Some((weekday, rest)) => {
            if weekday.is_empty() || !weekday.bytes().all(|byte| byte.is_ascii_alphabetic()) {
                return None;
            }
            (Rest::Imf, rest)
        }
        None => (Rest::Asctime, text),
    };
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let (day, month, year, time) = match date {
        Rest::Imf => {
            if fields.len() == 3 && fields[0].contains('-') && fields[2] == "GMT" {
                // RFC 850: Wednesday, 06-Nov-94 08:49:37 GMT
                let parts: Vec<&str> = fields[0].split('-').collect();
                if parts.len() != 3 {
                    return None;
                }
                let day: u32 = parts[0].parse().ok()?;
                let year = short_year(parts[2])?;
                (day, month_number(parts[1])?, year, fields[1])
            } else if fields.len() == 5 && fields[4] == "GMT" {
                let day: u32 = fields[0].parse().ok()?;
                let year: i64 = fields[2].parse().ok()?;
                (day, month_number(fields[1])?, year, fields[3])
            } else {
                return None;
            }
        }
        Rest::Asctime => {
            // Sun Nov  6 08:49:37 1994
            if fields.len() != 5 {
                return None;
            }
            let day: u32 = fields[2].parse().ok()?;
            let year: i64 = fields[4].parse().ok()?;
            (day, month_number(fields[1])?, year, fields[3])
        }
    };
    if day == 0 || day > 31 || year < 1601 {
        return None;
    }
    let clock: Vec<&str> = time.split(':').collect();
    if clock.len() != 3 {
        return None;
    }
    let hours: i64 = clock[0].parse().ok()?;
    let minutes: i64 = clock[1].parse().ok()?;
    let seconds: i64 = clock[2].parse().ok()?;
    if hours > 23 || minutes > 59 || seconds > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day as i64);
    Some(((days * 86_400 + hours * 3_600 + minutes * 60 + seconds) * 1_000_000) as i64)
}

enum Rest {
    Imf,
    Asctime,
}

fn short_year(text: &str) -> Option<i64> {
    let year: i64 = text.parse().ok()?;
    if text.len() != 2 {
        return None;
    }
    Some(if year < 70 { 2000 + year } else { 1900 + year })
}

fn month_number(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    MONTHS.iter().position(|month| month.eq_ignore_ascii_case(text)).map(|index| index as i64 + 1)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn date_value(headers: &HttpResponseHeaders, name: &[u8]) -> Option<i64> {
    first_value(headers, name).and_then(|value| parse_http_date(&value))
}

pub fn age_value(headers: &HttpResponseHeaders) -> i64 {
    let Some(value) = first_value(headers, b"Age") else { return 0 };
    let digits = value.iter().all(u8::is_ascii_digit) && !value.is_empty();
    if !digits {
        return 0;
    }
    let seconds: u64 = std::str::from_utf8(&value).ok().and_then(|text| text.parse().ok()).unwrap_or(u64::from(u32::MAX));
    (seconds.min(u64::from(u32::MAX)) as i64) * 1_000_000
}

fn parse_seconds(value: &[u8]) -> Option<i64> {
    let trimmed = value.trim_ascii();
    if trimmed.is_empty() || !trimmed.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let seconds: i64 = std::str::from_utf8(trimmed).ok()?.parse().ok()?;
    Some(seconds.min(i64::MAX / 1_000_000) * 1_000_000)
}

fn directive_value(headers: &HttpResponseHeaders, prefix: &[u8]) -> Option<i64> {
    for value in headers.enumerate_header(CACHE_CONTROL) {
        if !starts_with_ignore_ascii_case(value, prefix) {
            continue;
        }
        if let Some(seconds) = parse_seconds(&value[prefix.len()..]) {
            return Some(seconds);
        }
    }
    None
}

/// `HttpResponseHeaders::HasCacheRestriction`: any cache-control element that is
/// exactly `no-cache` or `no-store`.
pub fn has_cache_restriction(headers: &HttpResponseHeaders) -> bool {
    headers.enumerate_header(CACHE_CONTROL).any(|value| {
        eq_ignore_ascii_case(value, NO_CACHE) || eq_ignore_ascii_case(value, NO_STORE)
    })
}

/// `HttpResponseHeaders::GetFreshnessLifetimes`, microseconds.
pub fn freshness_lifetimes(headers: &HttpResponseHeaders, response_time: i64) -> (i64, i64) {
    if has_cache_restriction(headers) {
        return (0, 0);
    }
    let mut must_revalidate = false;
    for value in headers.enumerate_header(CACHE_CONTROL) {
        if eq_ignore_ascii_case(value, MUST_REVALIDATE) {
            must_revalidate = true;
        }
    }
    // `Cache-Control: immutable` only softens `Pragma: no-cache` when the
    // disabled feature is on, so in this build pragma always forces staleness.
    if headers.has_header_value(b"pragma", b"no-cache") {
        return (0, 0);
    }
    let staleness = if must_revalidate { 0 } else { directive_value(headers, STALE_WHILE_REVALIDATE).unwrap_or(0) };
    if let Some(max_age) = directive_value(headers, MAX_AGE) {
        return (max_age, staleness);
    }
    let date = date_value(headers, b"Date").unwrap_or(response_time);
    if let Some(expires) = date_value(headers, b"Expires") {
        return (if expires > date { expires - date } else { 0 }, staleness);
    }
    let code = headers.response_code();
    if matches!(code, 200 | 203 | 206) && !must_revalidate {
        if let Some(last_modified) = date_value(headers, b"Last-Modified") {
            if last_modified <= date {
                return ((date - last_modified) / 10, staleness);
            }
        }
    }
    if matches!(code, 300 | 301 | 308 | 410) {
        return (i64::MAX, 0);
    }
    (0, staleness)
}

/// `HttpResponseHeaders::GetCurrentAge`, microseconds.
pub fn current_age(headers: &HttpResponseHeaders, request_time: i64, response_time: i64, now: i64) -> i64 {
    let date = date_value(headers, b"Date").unwrap_or(response_time);
    let age = age_value(headers);
    let apparent_age = (response_time - date).max(0);
    let response_delay = response_time - request_time;
    let corrected_age_value = age.saturating_add(response_delay);
    let corrected_initial_age = apparent_age.max(corrected_age_value);
    let resident_time = now - response_time;
    corrected_initial_age.saturating_add(resident_time)
}

pub fn requires_validation(headers: &HttpResponseHeaders, request_time: i64, response_time: i64, now: i64) -> Validation {
    let (freshness, staleness) = freshness_lifetimes(headers, response_time);
    if freshness == 0 && staleness == 0 {
        return Validation::Synchronous;
    }
    let age = current_age(headers, request_time, response_time, now);
    if freshness > age {
        return Validation::None;
    }
    if freshness.saturating_add(staleness) > age {
        return Validation::Asynchronous;
    }
    Validation::Synchronous
}

fn should_update(name: &[u8]) -> bool {
    if NON_UPDATED.iter().any(|non_updated| eq_ignore_ascii_case(name, non_updated)) {
        return false;
    }
    !NON_UPDATED_PREFIXES.iter().any(|prefix| starts_with_ignore_ascii_case(name, prefix))
}

/// `HttpResponseHeaders::Update`: the cached status line, the new response's
/// updateable header lines in their order, then the cached lines whose names
/// were not updated.
pub fn update(cached: &HttpResponseHeaders, new: &HttpResponseHeaders) -> HttpResponseHeaders {
    let new_lines = lines(new);
    let mut merged: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    let mut updated: Vec<Vec<u8>> = Vec::new();
    for (name, value) in &new_lines {
        if should_update(name) {
            let lower = name.to_ascii_lowercase();
            updated.push(lower);
            merged.push((name.clone(), value.clone()));
        }
    }
    for (name, value) in lines(cached) {
        let lower = name.to_ascii_lowercase();
        if !updated.iter().any(|candidate| *candidate == lower) {
            merged.push((name, value));
        }
    }
    build(cached.status_line(), &merged)
}

pub fn remove_header(lines: &mut Vec<(Vec<u8>, Vec<u8>)>, name: &[u8]) {
    lines.retain(|(existing, _)| !eq_ignore_ascii_case(existing, name));
}

pub fn set_header(lines: &mut Vec<(Vec<u8>, Vec<u8>)>, name: &[u8], value: &[u8]) {
    remove_header(lines, name);
    lines.push((name.to_vec(), value.to_vec()));
}

/// `HttpResponseHeaders::UpdateWithNewRange` for a non-sparse entry.
pub fn update_with_new_range(headers: &HttpResponseHeaders, start: i64, end: i64, resource_size: i64) -> HttpResponseHeaders {
    let mut edited = lines(headers);
    remove_header(&mut edited, b"Content-Length");
    remove_header(&mut edited, b"Content-Range");
    set_header(&mut edited, b"Content-Range", format!("bytes {start}-{end}/{resource_size}").as_bytes());
    set_header(&mut edited, b"Content-Length", (end - start + 1).to_string().as_bytes());
    build(b"HTTP/1.1 206 Partial Content", &edited)
}

/// The first available ETag (HTTP/1.1 and later) and Last-Modified value, which
/// a conditional request may carry.
pub fn validators(headers: &HttpResponseHeaders) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let etag = if headers.version() >= http1::response_headers::HttpVersion::new(1, 1) {
        first_value(headers, b"etag")
    } else {
        None
    };
    (etag, first_value(headers, b"Last-Modified"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(status: &str, lines_in: &[(&str, &str)]) -> HttpResponseHeaders {
        let lines = lines_in.iter().map(|(name, value)| (name.as_bytes().to_vec(), value.as_bytes().to_vec())).collect::<Vec<_>>();
        build(status.as_bytes(), &lines)
    }

    #[test]
    fn a_max_age_overrides_expires_and_the_last_modified_heuristic() {
        let response = headers(
            "HTTP/1.1 200 OK",
            &[
                ("Date", "Wed, 26 Nov 2026 00:10:00 GMT"),
                ("Expires", "Wed, 26 Nov 2026 00:30:00 GMT"),
                ("Last-Modified", "Wed, 26 Nov 2026 00:00:00 GMT"),
                ("Cache-Control", "max-age=30"),
            ],
        );
        let response_time = date_value(&response, b"Date").unwrap();
        assert_eq!(freshness_lifetimes(&response, response_time), (30_000_000, 0));
    }

    #[test]
    fn a_bare_no_cache_directive_forces_validation_but_a_parameterized_one_does_not() {
        let bare = headers("HTTP/1.1 200 OK", &[("Cache-Control", "no-cache")]);
        assert!(has_cache_restriction(&bare));
        let parameterized = headers("HTTP/1.1 200 OK", &[("Cache-Control", "no-cache=\"set-cookie\"")]);
        assert!(!has_cache_restriction(&parameterized));
    }

    #[test]
    fn must_revalidate_removes_stale_while_revalidate() {
        let response = headers(
            "HTTP/1.1 200 OK",
            &[("Cache-Control", "max-age=10, stale-while-revalidate=30, must-revalidate")],
        );
        assert_eq!(freshness_lifetimes(&response, 0), (10_000_000, 0));
    }

    #[test]
    fn the_last_modified_heuristic_is_a_tenth_of_the_resource_age() {
        let response = headers(
            "HTTP/1.1 200 OK",
            &[("Date", "Wed, 26 Nov 2026 00:10:00 GMT"), ("Last-Modified", "Wed, 26 Nov 2026 00:00:00 GMT")],
        );
        assert_eq!(freshness_lifetimes(&response, 0), (60_000_000, 0));
    }

    #[test]
    fn a_304_replaces_updateable_headers_and_keeps_the_cached_status_line() {
        let cached = headers(
            "HTTP/1.1 200 OK",
            &[("Cache-Control", "max-age=10"), ("ETag", "\"a\""), ("X-Kept", "old"), ("X-Replaced", "old")],
        );
        let new = headers("HTTP/1.1 304 Not Modified", &[("X-Replaced", "new"), ("ETag", "\"b\""), ("X-Added", "new")]);
        let merged = update(&cached, &new);
        assert_eq!(merged.response_code(), 200);
        let merged_lines: Vec<(String, String)> = lines(&merged)
            .into_iter()
            .map(|(name, value)| (String::from_utf8(name).unwrap(), String::from_utf8(value).unwrap()))
            .collect();
        assert_eq!(
            merged_lines,
            vec![
                ("X-Replaced".to_owned(), "new".to_owned()),
                ("X-Added".to_owned(), "new".to_owned()),
                ("Cache-Control".to_owned(), "max-age=10".to_owned()),
                ("ETag".to_owned(), "\"a\"".to_owned()),
                ("X-Kept".to_owned(), "old".to_owned()),
            ]
        );
    }

    #[test]
    fn dates_round_trip_through_the_three_http_formats() {
        let expected = 1_795_651_200_000_000;
        assert_eq!(parse_http_date(b"Wed, 26 Nov 2026 00:00:00 GMT"), Some(expected));
        assert_eq!(parse_http_date(b"Wednesday, 26-Nov-26 00:00:00 GMT"), Some(expected));
        assert_eq!(parse_http_date(b"Wed Nov 26 00:00:00 2026"), Some(expected));
        for invalid in [&b"not a date"[..], b"", b"Wed, 26 Nov 2026 00:00:00 PST", b"Wed, 32 Nov 2026 00:00:00 GMT"] {
            assert_eq!(parse_http_date(invalid), None, "{:?}", String::from_utf8_lossy(invalid));
        }
    }
}
