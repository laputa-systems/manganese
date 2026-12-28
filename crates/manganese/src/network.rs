mod agent;
mod cache;
mod connection;
mod h2;
mod navigation;
mod session;
mod transport;
mod wire;

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use devtools_endpoint::endpoint::CachePolicy;
use http1::request::CacheLoad;
use http1::request_url::RequestUrl;
use http1::response_headers::HttpResponseHeaders;
use url_parser::Url;
use web_protocol::{MAX_HTML, MAX_PATH, MAX_RESOURCE};

use crate::interrupt;

pub use agent::AgentHeaders;
pub use navigation::{Loading, Navigation};
pub use session::{Document, Session};
pub use transport::run;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind { Document, Script, Style, Xhr }

#[derive(Clone, Copy)]
struct Fetch<'a> {
    document: &'a Document,
    policy: CachePolicy,
}

impl Kind {
    fn limit(self) -> usize {
        match self {
            Self::Document => MAX_HTML,
            Self::Script | Self::Style | Self::Xhr => MAX_RESOURCE,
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

async fn endpoints(url: &RequestUrl) -> io::Result<Vec<SocketAddr>> {
    let destination = url.destination();
    let port = destination.port();
    if let Ok(ip) = destination.host().parse() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    if url.is_localhost() {
        return Ok(vec![(Ipv6Addr::LOCALHOST, port).into(), (Ipv4Addr::LOCALHOST, port).into()]);
    }
    smol::net::resolve((destination.host(), port)).await
        .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "net::ERR_NAME_NOT_RESOLVED"))
}

async fn connect(url: &RequestUrl, deadline: Instant, closed: &impl Fn() -> bool) -> io::Result<TcpStream> {
    let endpoints = endpoints(url).await?;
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

enum Source {
    Network(Option<cache::Write>, connection::Transfer),
    Memory,
    Interception,
}

impl Source {
    fn accept(
        self, session: &Session, url: &Url, response: &Response, navigation: &mut Navigation<'_>,
    ) -> io::Result<()> {
        let transfer = match self {
            Self::Network(write, transfer) => {
                let received = cache::now()?;
                session.receive(url, &response.head)?;
                if let Some(write) = write { session.cache.borrow_mut().finish(write, response, received); }
                Some(transfer)
            }
            Self::Interception => {
                session.receive(url, &response.head)?;
                None
            }
            Self::Memory => {
                navigation.served_from_cache();
                None
            }
        };
        navigation.received(url, response, transfer);
        Ok(())
    }
}

async fn attempt(
    url: &Url, fetch: Fetch<'_>, deadline: Instant, closed: &impl Fn() -> bool,
    navigation: &mut Navigation<'_>,
) -> io::Result<(Response, Source)> {
    let Fetch { document, policy: mode } = fetch;
    let kind = navigation.kind();
    let source = (kind != Kind::Document).then_some(&document.url);
    let session = &document.session;
    let connection = &document.connection;
    let cache_load = match mode {
        CachePolicy::Default => CacheLoad::Normal,
        CachePolicy::Validate => CacheLoad::ValidateCache,
        CachePolicy::Bypass => CacheLoad::BypassCache,
    };
    let parsed = policy(url, source)?;
    checkpoint(deadline, closed)?;
    if let Some(response) = navigation.intercept(url, &parsed, cache_load, document).await? {
        return Ok((response, Source::Interception));
    }
    checkpoint(deadline, closed)?;
    let cookie = session.header(url)?;
    let referer = source.map(|base| base[..url_parser::Position::AfterQuery].to_owned()).unwrap_or_default();
    let mut request = Request {
        kind, url: url.as_str().to_owned(), referer, cookie, cache_load, validators: cache::Validators::default(),
        agent: document.agent.clone(),
    };
    let write = match session.cache.borrow_mut().lookup(&mut request, &parsed, cache::now()?)? {
        cache::Lookup::Hit(response) => return Ok((response, Source::Memory)),
        cache::Lookup::Miss(write) => write,
    };
    let (mut response, transfer) = connection.exchange(&parsed, &request, deadline, closed).await?;
    if response.head.response_code() == 304 && request.validators.present() {
        check_policy(&response.head)?;
        let updated = session.cache.borrow().validated(&write, response);
        response = match updated {
            Some(merged) => merged,
            None => {
                request.validators = cache::Validators::default();
                checkpoint(deadline, closed)?;
                let cookies = session.header(url)?;
                let same_credentials = request.cookie == cookies;
                request.cookie = cookies;
                let (fresh, next) = connection.exchange(&parsed, &request, deadline, closed).await?;
                return Ok((fresh, Source::Network(same_credentials.then_some(write), next)));
            }
        };
    }
    Ok((response, Source::Network(Some(write), transfer)))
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

fn check_policy(head: &HttpResponseHeaders) -> io::Result<()> {
    let unsupported = [
        "Content-Security-Policy", "Cross-Origin-Embedder-Policy",
        "Cross-Origin-Opener-Policy", "Cross-Origin-Resource-Policy",
        "Referrer-Policy", "Content-Disposition", "Content-Range",
        "Origin-Agent-Cluster", "Permissions-Policy",
    ];
    if unsupported.iter().any(|k| head.has_header(k.as_bytes())) {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "Unsupported response policy"));
    }
    Ok(())
}

fn delivery(head: &HttpResponseHeaders, kind: Kind) -> io::Result<()> {
    check_policy(head)?;
    if http1::redirect::is_redirect_status(head.response_code()) { return Ok(()); }
    if kind == Kind::Xhr && matches!(head.response_code(), 204 | 205) { return Ok(()); }
    if matches!(head.response_code(), 204 | 205 | 206 | 300..=399)
        || (matches!(kind, Kind::Style | Kind::Script) && !(200..300).contains(&head.response_code())) {
        return Err(io::Error::other("net::ERR_INVALID_RESPONSE"));
    }
    let Some(content) = head.normalized_header(b"Content-Type") else {
        return if kind == Kind::Xhr { Ok(()) } else { Err(io::Error::other("Missing Content-Type")) };
    };
    let mut parts = content.split(|&c| c == b';').map(http1::http_util::trim_lws);
    let mime = parts.next().unwrap_or_default();
    let valid = match kind {
        Kind::Xhr => true,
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
    pub status: u16,
    pub body: Vec<u8>,
    pub chain: Option<Vec<Vec<u8>>>,
}

async fn load(
    url: Url, fetch: Fetch<'_>, deadline: Instant, closed: impl Fn() -> bool,
    navigation: &mut Navigation<'_>,
) -> io::Result<Load> {
    let canceled = async {
        loop {
            checkpoint(deadline, &closed)?;
            smol::Timer::after(Duration::from_millis(25)).await;
        }
    };
    smol::future::or(redirects(url, fetch, deadline, &closed, navigation), canceled).await
}

async fn redirects(
    mut url: Url, fetch: Fetch<'_>, deadline: Instant, closed: &impl Fn() -> bool,
    navigation: &mut Navigation<'_>,
) -> io::Result<Load> {
    for _ in 0..=16 {
        let (response, source) = attempt(&url, fetch, deadline, closed, navigation).await?;
        checkpoint(deadline, closed)?;
        delivery(&response.head, navigation.kind())?;
        if !http1::redirect::is_redirect_status(response.head.response_code()) {
            str::from_utf8(&response.body).map_err(|_| io::ErrorKind::InvalidData)?;
            source.accept(&fetch.document.session, &url, &response, navigation)?;
            return Ok(Load {
                url, status: u16::try_from(response.head.response_code()).map_err(|_| io::ErrorKind::InvalidData)?,
                body: response.body,
                chain: (!response.certificates.is_empty()).then_some(response.certificates),
            });
        }
        let mut locations = response.head.enumerate_header(b"Location");
        let location = locations.next().filter(|value| !value.is_empty()).ok_or(io::ErrorKind::InvalidData)?;
        if locations.next().is_some() { return Err(io::ErrorKind::InvalidData.into()); }
        let resolved = http1::redirect::resolve(url.as_str(), location).map_err(|_| io::ErrorKind::InvalidData)?;
        let next = Url::parse(&resolved).map_err(|_| io::ErrorKind::InvalidData)?;
        if url.scheme() == "https" && next.scheme() != "https" {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "net::ERR_UNSAFE_REDIRECT"));
        }
        source.accept(&fetch.document.session, &url, &response, navigation)?;
        if url.origin() != next.origin() { fetch.document.connection.close(); }
        url = next;
    }
    Err(io::Error::other("net::ERR_TOO_MANY_REDIRECTS"))
}

pub async fn document(
    session: &Session, url: &str, policy: CachePolicy, agent: AgentHeaders,
    navigation: &mut Navigation<'_>, closed: impl Fn() -> bool,
) -> io::Result<(Load, Document)> {
    let parsed = Url::parse(url).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "net::ERR_INVALID_URL"))?;
    let mut document = session.bind(parsed.clone(), policy);
    document.agent = agent;
    let fetch = Fetch { document: &document, policy };
    let loaded = load(parsed, fetch, Instant::now() + Duration::from_secs(15), closed, navigation).await
        .inspect_err(|error| navigation.failed(error))?;
    document.url = loaded.url.clone();
    Ok((loaded, document))
}

pub async fn xhr(
    events: devtools_endpoint::endpoint::EventPublisher, frame: String, loader: String, base: Option<Document>, reference: String,
) -> io::Result<Load> {
    let document = base.ok_or(io::ErrorKind::PermissionDenied)?;
    let url = document.url.join(&reference).map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut observation = Navigation::new(&events, &frame, &loader, Kind::Xhr);
    let deadline = Instant::now() + Duration::from_secs(15);
    let fetch = Fetch { document: &document, policy: events.resource_cache_policy(&frame) };
    load(url, fetch, deadline, || false, &mut observation).await
        .inspect_err(|error| observation.failed(error))
}

pub fn resource(
    loading: &Loading, base: &Document, reference: &str, destination: web_protocol::Destination,
    deadline: Instant, closed: impl Fn() -> bool,
) -> io::Result<(String, Vec<u8>)> {
    let kind = match destination {
        web_protocol::Destination::ClassicScript => Kind::Script,
        web_protocol::Destination::Style => Kind::Style,
    };
    let url = base.url.join(reference).map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut observation = Navigation::new(&loading.events, &loading.frame, &loading.loader, kind);
    let fetch = Fetch { document: base, policy: base.policy };
    let resource = smol::block_on(load(url, fetch, deadline, closed, &mut observation))
        .inspect_err(|error| observation.failed(error))?;
    Ok((resource.url.path().into(), resource.body))
}

#[derive(Clone)]
struct Request {
    kind: Kind,
    agent: AgentHeaders,
    cache_load: CacheLoad,
    validators: cache::Validators,
    url: String,
    referer: String,
    cookie: String,
}

struct Response {
    head: HttpResponseHeaders,
    encoded_len: usize,
    body: Vec<u8>,
    certificates: Vec<Vec<u8>>,
}

#[test]
fn localhost_names_use_both_loopbacks_and_literals_keep_their_address() {
    fn addresses(spec: &str) -> Vec<SocketAddr> {
        let url = policy(&Url::parse(spec).unwrap(), None).unwrap();
        smol::block_on(endpoints(&url)).unwrap()
    }
    let local = [SocketAddr::from((Ipv6Addr::LOCALHOST, 8080)), SocketAddr::from((Ipv4Addr::LOCALHOST, 8080))];
    for host in ["localhost", "LocalHost.", "app.localhost", "a.b.localhost."] {
        assert_eq!(addresses(&format!("http://{host}:8080/")), local, "{host}");
    }
    assert_eq!(addresses("http://[::1]:8080/"), [local[0]]);
    assert_eq!(addresses("http://127.0.0.2/"), [SocketAddr::from(([127, 0, 0, 2], 80))]);
    assert_eq!(addresses("https://[2001:db8::1]/"), ["[2001:db8::1]:443".parse::<SocketAddr>().unwrap()]);
    for host in ["notlocalhost", "localhost.example"] {
        assert!(!RequestUrl::parse(&format!("https://{host}/")).unwrap().is_localhost());
    }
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
