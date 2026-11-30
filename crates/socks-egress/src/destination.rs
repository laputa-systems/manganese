use std::fmt;

use http::Uri;

/// The host and port a CONNECT request names, as Chromium's `HostPortPair`
/// holds them: an IPv6 literal without brackets, and the scheme's default port
/// when the origin has none.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Destination {
    host: String,
    port: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InvalidDestination {
    MissingHost,
    BracketedHost,
    UnsupportedScheme(String),
}

impl fmt::Display for InvalidDestination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvalidDestination::MissingHost => f.write_str("the destination has no host"),
            InvalidDestination::BracketedHost => f.write_str("the destination host keeps its IPv6 brackets"),
            InvalidDestination::UnsupportedScheme(scheme) => write!(f, "no default port for scheme {scheme:?}"),
        }
    }
}

impl std::error::Error for InvalidDestination {}

impl Destination {
    pub fn new(host: &str, port: u16) -> Result<Self, InvalidDestination> {
        if host.is_empty() {
            return Err(InvalidDestination::MissingHost);
        }
        if host.starts_with('[') || host.ends_with(']') {
            return Err(InvalidDestination::BracketedHost);
        }
        Ok(Destination { host: host.to_owned(), port })
    }

    /// The destination of an absolute `http`, `https`, `ws` or `wss` origin.
    pub fn from_origin(origin: &Uri) -> Result<Self, InvalidDestination> {
        let host = origin.host().ok_or(InvalidDestination::MissingHost)?;
        let host = host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).unwrap_or(host);
        let port = match origin.port_u16() {
            Some(port) => port,
            None => match origin.scheme_str() {
                Some("http" | "ws") => 80,
                Some("https" | "wss") => 443,
                other => return Err(InvalidDestination::UnsupportedScheme(other.unwrap_or_default().to_owned())),
            },
        };
        Destination::new(host, port)
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl fmt::Display for Destination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') {
            write!(f, "[{}]:{}", self.host, self.port)
        } else {
            write!(f, "{}:{}", self.host, self.port)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(text: &str) -> Result<Destination, InvalidDestination> {
        Destination::from_origin(&text.parse::<Uri>().expect("a valid test origin"))
    }

    #[test]
    fn origins_name_their_host_and_effective_port() {
        assert_eq!(origin("http://example.test").expect("http origin"), Destination::new("example.test", 80).expect("host"));
        assert_eq!(origin("https://example.test").expect("https origin").port(), 443);
        assert_eq!(origin("wss://example.test:8443").expect("wss origin").port(), 8443);
        assert_eq!(origin("http://[::1]:8080").expect("IPv6 origin"), Destination::new("::1", 8080).expect("host"));
        assert_eq!(origin("http://127.0.0.1").expect("IPv4 origin").host(), "127.0.0.1");
        assert_eq!(origin("ftp://example.test"), Err(InvalidDestination::UnsupportedScheme("ftp".into())));
    }

    #[test]
    fn hosts_are_unbracketed_and_present() {
        assert_eq!(Destination::new("", 80), Err(InvalidDestination::MissingHost));
        assert_eq!(Destination::new("[::1]", 80), Err(InvalidDestination::BracketedHost));
        assert_eq!(Destination::new("::1", 443).expect("IPv6 host").to_string(), "[::1]:443");
    }
}
