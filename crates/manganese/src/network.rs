mod navigation;
mod transport;
mod wire;

use std::io;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use http1::request_url::RequestUrl;
use http1::response_headers::HttpResponseHeaders;
use rustix::event::PollFlags;
use url_parser::Url;
use web_protocol::{MAX_HTML, MAX_PATH, MAX_RESOURCE};

use crate::child::{Role, Worker};
use crate::interrupt;

pub use navigation::Navigation;
pub use transport::run;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind { Document, Script, Style }

impl Kind {
    fn limit(self) -> usize {
        match self {
            Self::Document => MAX_HTML,
            Self::Script | Self::Style => MAX_RESOURCE,
        }
    }
}

// https://fetch.spec.whatwg.org/#port-blocking
fn blocked(port: u16) -> bool {
    matches!(port, 0 | 1 | 7 | 9 | 11 | 13 | 15 | 17 | 19..=23 | 25 | 37 | 42 | 43 |
        53 | 69 | 77 | 79 | 87 | 95 | 101..=104 | 109..=111 | 113 | 115 | 117 | 119 |
        123 | 135 | 137 | 139 | 143 | 161 | 179 | 389 | 427 | 465 | 512..=515 |
        526 | 530..=532 | 540 | 548 | 554 | 556 | 563 | 587 | 601 | 636 | 989 | 990 |
        993 | 995 | 1719 | 1720 | 1723 | 2049 | 3659 | 4045 | 4190 | 5060 | 5061 |
        6000 | 6566 | 6665..=6669 | 6679 | 6697 | 10080)
}

fn policy(url: &Url, source: Option<&Url>) -> io::Result<RequestUrl> {
    if url.as_str().len() > MAX_PATH || !url.username().is_empty() || url.password().is_some()
        || !matches!(url.scheme(), "http" | "https") || url.path().contains("//") {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "net::ERR_INVALID_URL"));
    }
    if source.is_some_and(|base| url.origin() != base.origin()) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "net::ERR_BLOCKED_BY_CLIENT"));
    }
    let parsed = RequestUrl::parse(url.as_str()).map_err(|_| io::ErrorKind::InvalidInput)?;
    if blocked(parsed.destination().port()) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "net::ERR_UNSAFE_PORT"));
    }
    Ok(parsed)
}

fn checkpoint(deadline: Instant, closed: &impl Fn() -> bool) -> io::Result<()> {
    interrupt::checkpoint()?;
    if closed() { return Err(io::ErrorKind::ConnectionAborted.into()); }
    if Instant::now() >= deadline { return Err(io::ErrorKind::TimedOut.into()); }
    Ok(())
}

async fn connect(url: &RequestUrl, deadline: Instant, closed: &impl Fn() -> bool) -> io::Result<TcpStream> {
    let destination = url.destination();
    let endpoints = smol::net::resolve((destination.host(), destination.port())).await
        .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "net::ERR_NAME_NOT_RESOLVED"))?;
    let mut failure = io::ErrorKind::NotFound;
    for address in endpoints.into_iter().take(16) {
        checkpoint(deadline, closed)?;
        match smol::Async::<TcpStream>::connect(address).await {
            Ok(stream) => return stream.into_inner(),
            Err(error) => failure = error.kind(),
        }
    }
    let reason = match failure {
        io::ErrorKind::ConnectionRefused => "net::ERR_CONNECTION_REFUSED",
        io::ErrorKind::NotFound => "net::ERR_NAME_NOT_RESOLVED",
        _ => "net::ERR_CONNECTION_FAILED",
    };
    Err(io::Error::new(failure, reason))
}

fn attempt(
    url: &Url, kind: Kind, source: Option<&Url>, deadline: Instant, closed: &impl Fn() -> bool,
    navigation: Option<&mut Navigation<'_>>,
) -> io::Result<Response> {
    let parsed = policy(url, source)?;
    checkpoint(deadline, closed)?;
    if let Some(nav) = navigation && let Some(response) = nav.intercept(url, &parsed, deadline, closed)? {
        return Ok(response);
    }
    checkpoint(deadline, closed)?;
    let stream = smol::block_on(smol::future::or(connect(&parsed, deadline, closed), async {
        loop {
            smol::Timer::after(Duration::from_millis(25)).await;
            checkpoint(deadline, closed)?;
        }
    }))?;
    checkpoint(deadline, closed)?;
    let worker = Worker::spawn(Role::Network(stream))?;
    let referer = source.map(|base| base[..url_parser::Position::AfterQuery].to_owned()).unwrap_or_default();
    let request = Request { kind, url: url.as_str().to_owned(), referer };
    interrupt::wait(&worker.socket, PollFlags::OUT, Some(deadline), closed)?;
    wire::start(&worker.socket, &request)?;
    interrupt::wait(&worker.socket, PollFlags::IN, Some(deadline), closed)?;
    let response = wire::response(&worker.socket, kind, parsed.is_cryptographic());
    worker.finish(deadline)?;
    response
}

fn decode_error(error: http_content_decoding::DecodeError) -> io::Error {
    use http_content_decoding::DecodeError;
    let kind = match error {
        DecodeError::Limit | DecodeError::Allocation(_) => io::ErrorKind::FileTooLarge,
        _ => io::ErrorKind::InvalidData,
    };
    io::Error::new(kind, error)
}

fn codings(head: &HttpResponseHeaders) -> io::Result<Vec<http_content_decoding::Coding>> {
    http_content_decoding::codings(&head.header_lines(), 4).map_err(decode_error)
}

fn delivery(head: &HttpResponseHeaders, kind: Kind) -> io::Result<()> {
    let unsupported = [
        "Content-Security-Policy", "Cross-Origin-Embedder-Policy",
        "Cross-Origin-Opener-Policy", "Cross-Origin-Resource-Policy",
        "Referrer-Policy", "Content-Disposition", "Content-Range",
        "Origin-Agent-Cluster", "Permissions-Policy",
    ];
    if unsupported.iter().any(|k| head.has_header(k.as_bytes())) {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "Unsupported response policy"));
    }
    if http1::redirect::is_redirect_status(head.response_code()) { return Ok(()); }
    if matches!(head.response_code(), 204 | 205 | 206 | 300..=399)
        || (kind != Kind::Document && !(200..300).contains(&head.response_code())) {
        return Err(io::Error::other("net::ERR_INVALID_RESPONSE"));
    }
    let content = head.normalized_header(b"Content-Type").ok_or_else(|| io::Error::other("Missing Content-Type"))?;
    let mut parts = content.split(|&c| c == b';').map(http1::http_util::trim_lws);
    let mime = parts.next().unwrap_or_default();
    let valid = match kind {
        Kind::Document => mime.eq_ignore_ascii_case(b"text/html"),
        Kind::Style => mime.eq_ignore_ascii_case(b"text/css"),
        Kind::Script => mime.eq_ignore_ascii_case(b"text/javascript") || mime.eq_ignore_ascii_case(b"application/javascript"),
    };
    if !valid || parts.any(|param| !param.is_empty() && !param.eq_ignore_ascii_case(b"charset=utf-8")
        && !param.eq_ignore_ascii_case(b"charset=\"utf-8\"")) {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "Unsupported response type"));
    }
    Ok(())
}

pub struct Load {
    pub url: Url,
    pub body: Vec<u8>,
    pub chain: Option<Vec<Vec<u8>>>,
}

fn load(
    mut url: Url, kind: Kind, source: Option<&Url>, deadline: Instant, closed: impl Fn() -> bool,
    mut navigation: Option<&mut Navigation<'_>>,
) -> io::Result<Load> {
    for _ in 0..=16 {
        let response = attempt(&url, kind, source, deadline, &closed, navigation.as_deref_mut())?;
        delivery(&response.head, kind)?;
        if !http1::redirect::is_redirect_status(response.head.response_code()) {
            str::from_utf8(&response.body).map_err(|_| io::ErrorKind::InvalidData)?;
            if let Some(nav) = navigation { nav.received(&url, &response); }
            return Ok(Load {
                url, body: response.body,
                chain: (!response.certificates.is_empty()).then_some(response.certificates),
            });
        }
        if let Some(nav) = navigation.as_deref_mut() { nav.received(&url, &response); }
        let mut locations = response.head.enumerate_header(b"Location");
        let location = locations.next().filter(|value| !value.is_empty()).ok_or(io::ErrorKind::InvalidData)?;
        if locations.next().is_some() { return Err(io::ErrorKind::InvalidData.into()); }
        let resolved = http1::redirect::resolve(url.as_str(), location).map_err(|_| io::ErrorKind::InvalidData)?;
        let next = Url::parse(&resolved).map_err(|_| io::ErrorKind::InvalidData)?;
        if url.scheme() == "https" && next.scheme() != "https" {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "net::ERR_UNSAFE_REDIRECT"));
        }
        url = next;
    }
    Err(io::Error::other("net::ERR_TOO_MANY_REDIRECTS"))
}

pub fn document(url: &str, navigation: &mut Navigation<'_>, closed: impl Fn() -> bool) -> io::Result<Load> {
    let parsed = Url::parse(url).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "net::ERR_INVALID_URL"))?;
    load(parsed, Kind::Document, None, Instant::now() + Duration::from_secs(15), closed, Some(navigation))
        .inspect_err(|error| navigation.failed(error))
}

pub fn resource(
    base: &Url, reference: &str, destination: web_protocol::Destination, deadline: Instant, closed: impl Fn() -> bool,
) -> Result<(String, Vec<u8>), web_protocol::FetchFailure> {
    use web_protocol::{Destination, FetchFailure};
    let kind = match destination {
        Destination::ClassicScript => Kind::Script,
        Destination::Style => Kind::Style,
    };
    let url = base.join(reference).map_err(|_| FetchFailure::Resource)?;
    let resource = load(url, kind, Some(base), deadline, closed, None).map_err(|error| match error.kind() {
        io::ErrorKind::FileTooLarge => FetchFailure::Limit,
        io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported => FetchFailure::Unsupported,
        io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted => FetchFailure::Internal,
        _ => FetchFailure::Resource,
    })?;
    Ok((resource.url.path().into(), resource.body))
}

struct Request {
    kind: Kind,
    url: String,
    referer: String,
}

struct Response {
    head: HttpResponseHeaders,
    encoded_len: usize,
    body: Vec<u8>,
    certificates: Vec<Vec<u8>>,
}

#[test]
fn destinations_are_checked_before_resolution() {
    let base = Url::parse("https://example.invalid/a").unwrap();
    assert!(policy(&Url::parse("https://example.invalid:443/b").unwrap(), Some(&base)).is_ok());
    for value in ["file:///etc/passwd", "http://example.invalid", "https://name:secret@example.invalid/",
        "https://example.invalid:444/", "https://other.invalid", "data:text/html,", "blob:https://example.invalid/a"] {
        assert!(policy(&Url::parse(value).unwrap(), Some(&base)).is_err(), "{value}");
    }
    for port in [0, 25, 389, 6000, 6667, 10080] {
        let url = Url::parse(&format!("http://example.invalid:{port}/")).unwrap();
        assert_eq!(policy(&url, None).unwrap_err().to_string(), "net::ERR_UNSAFE_PORT");
    }
}
