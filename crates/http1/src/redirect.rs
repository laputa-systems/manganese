use url_parser::Url;

/// Whether a response status may redirect a request.
pub fn is_redirect_status(status: i32) -> bool { matches!(status, 301 | 302 | 303 | 307 | 308) }

/// The method Chromium sends after an HTTP redirect.
pub fn redirected_method(status: i32, method: &str) -> &str {
    match status {
        303 if method != "HEAD" => "GET",
        301 | 302 if method == "POST" => "GET",
        _ => method,
    }
}

/// A redirect URL could not be resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectError {
    /// The original URL was invalid.
    InvalidUrl,
    /// The Location could not be resolved.
    InvalidRedirect,
}

impl std::fmt::Display for RedirectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidUrl => f.write_str("invalid original URL"),
            Self::InvalidRedirect => f.write_str("invalid redirect location"),
        }
    }
}
impl std::error::Error for RedirectError {}

/// Resolves a Location against its request URL and preserves inherited fragments.
///
/// # Errors
/// Returns an error when the base URL or Location is invalid.
pub fn resolve(url: &str, location: &[u8]) -> Result<String, RedirectError> {
    let base = Url::parse(url).map_err(|_| RedirectError::InvalidUrl)?;
    let mut new_url = base.join(&String::from_utf8_lossy(location)).map_err(|_| RedirectError::InvalidRedirect)?;
    if base.fragment().is_some() && new_url.fragment().is_none() { new_url.set_fragment(base.fragment()); }
    Ok(new_url.to_string())
}

#[cfg(test)]
mod tests {
    use super::{RedirectError, is_redirect_status, resolve};

    #[test]
    fn resolves_relative_location_and_inherits_fragment() {
        assert_eq!(resolve("https://example.test/a/start#part", b"../next").unwrap(), "https://example.test/next#part");
        assert_eq!(resolve("https://example.test/a", b"http://["), Err(RedirectError::InvalidRedirect));
        for status in [301, 302, 303, 307, 308] { assert!(is_redirect_status(status)); }
        for status in [200, 300, 304, 305, 306, 309] { assert!(!is_redirect_status(status)); }
    }
}
