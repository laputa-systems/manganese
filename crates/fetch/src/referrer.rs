//! `net::URLRequestJob::ComputeReferrerForPolicy` and
//! `net::ReferrerPolicyFromHeader`: the referrer and its policy across a
//! redirect.

use url_parser::Url;

pub const CLEAR_ON_SECURE_TO_INSECURE: u8 = 0;
pub const REDUCE_ON_CROSS_ORIGIN: u8 = 1;
pub const ORIGIN_ON_CROSS_ORIGIN: u8 = 2;
pub const NEVER_CLEAR: u8 = 3;
pub const ORIGIN: u8 = 4;
pub const CLEAR_ON_CROSS_ORIGIN: u8 = 5;
pub const ORIGIN_CLEAR_ON_SECURE_TO_INSECURE: u8 = 6;
pub const NO_REFERRER: u8 = 7;

/// The last recognized token of a `Referrer-Policy` header, lower-cased.
pub fn from_header(value: &[u8]) -> Option<u8> {
    let text = std::str::from_utf8(value).ok()?;
    for token in text.split(',').rev() {
        let token = token.trim().to_ascii_lowercase();
        let policy = match token.as_str() {
            "no-referrer" => NO_REFERRER,
            "no-referrer-when-downgrade" => CLEAR_ON_SECURE_TO_INSECURE,
            "origin" => ORIGIN,
            "origin-when-cross-origin" => ORIGIN_ON_CROSS_ORIGIN,
            "same-origin" => CLEAR_ON_CROSS_ORIGIN,
            "strict-origin" => ORIGIN_CLEAR_ON_SECURE_TO_INSECURE,
            "strict-origin-when-cross-origin" => REDUCE_ON_CROSS_ORIGIN,
            "unsafe-url" => NEVER_CLEAR,
            _ => continue,
        };
        return Some(policy);
    }
    None
}

fn is_cryptographic(url: &Url) -> bool {
    matches!(url.scheme(), "https" | "wss")
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn strip_for_referrer(url: &Url) -> String {
    let mut url = url.clone();
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_fragment(None);
    url.to_string()
}

fn origin_as_url(url: &Url) -> String {
    let host = url.host_str().unwrap_or("");
    match url.port() {
        Some(port) => format!("{}://{}:{port}/", url.scheme(), host),
        None => format!("{}://{}/", url.scheme(), host),
    }
}

/// `net::URLRequestJob::ComputeReferrerForPolicy` for the destination URL.
pub fn compute(policy: u8, original_referrer: &str, destination: &str) -> String {
    let Ok(referrer) = Url::parse(original_referrer) else { return String::new() };
    let Ok(destination) = Url::parse(destination) else { return String::new() };
    let stripped = strip_for_referrer(&referrer);
    let mut origin_only = stripped.len() > 4096;
    let same = same_origin(&referrer, &destination);
    let downgrade = is_cryptographic(&referrer) && !is_cryptographic(&destination);
    match policy {
        CLEAR_ON_SECURE_TO_INSECURE => {
            if downgrade {
                return String::new();
            }
        }
        REDUCE_ON_CROSS_ORIGIN => {
            if downgrade {
                return String::new();
            }
            if !same {
                origin_only = true;
            }
        }
        ORIGIN_ON_CROSS_ORIGIN => {
            if !same {
                origin_only = true;
            }
        }
        NEVER_CLEAR => {}
        ORIGIN => origin_only = true,
        CLEAR_ON_CROSS_ORIGIN => {
            if !same {
                return String::new();
            }
        }
        ORIGIN_CLEAR_ON_SECURE_TO_INSECURE => {
            if downgrade {
                return String::new();
            }
            origin_only = true;
        }
        NO_REFERRER => return String::new(),
        _ => origin_only = false,
    }
    if origin_only { origin_as_url(&referrer) } else { stripped }
}

/// The referrer a caller's `SetReferrer` stores: the URL stripped for use as a
/// referrer, or the raw string when it is not a valid URL.
pub fn set_referrer(value: &str) -> String {
    match Url::parse(value) {
        Ok(url) => strip_for_referrer(&url),
        Err(_) => value.to_string(),
    }
}
