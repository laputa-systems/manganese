use std::io;
use std::net::TcpStream;
use std::sync::Arc;

use devtools_endpoint::launch::HEADLESS_USER_AGENT;
use http1::client::{Attempt, Connected, PreparedRequest, send_attempt};
use http1::redirect::is_redirect_status;
use http1::request::{CacheLoad, RequestInfo, UploadBody};
use http1::request_url::RequestUrl;
use http1::response_reader::{ConnectionVerdict, Misdirection};
use http1::stream_parser::SocketLiveness;
use smol::{Async, LocalExecutor};
use tls_client::{BrowserTls, CertificatePolicy, NextProto};

use super::{Kind, Request, Response, wire};
use crate::child;

struct Probe(TcpStream);

impl SocketLiveness for Probe {
    fn has_undelivered_data(&self) -> bool {
        matches!(self.0.peek(&mut [0]), Ok(1))
    }

    fn is_peer_open(&self) -> bool {
        match self.0.peek(&mut [0]) {
            Ok(n) => n > 0,
            Err(error) => error.kind() == io::ErrorKind::WouldBlock,
        }
    }
}

pub(super) fn headers(kind: Kind, url: &RequestUrl) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut headers = Vec::new();
    let mut add = |name: &str, value: &str| {
        headers.push((name.as_bytes().to_vec(), value.as_bytes().to_vec()));
    };
    let trustworthy = url.is_cryptographic() || url.is_localhost();
    if trustworthy {
        add("sec-ch-ua", r#""Not:A-Brand";v="8", "Chromium";v="156""#);
        add("sec-ch-ua-mobile", "?0");
        add("sec-ch-ua-platform", r#""Linux""#);
    }
    if kind == Kind::Document { add("Upgrade-Insecure-Requests", "1"); }
    add("User-Agent", HEADLESS_USER_AGENT);
    add("Accept", match kind {
        Kind::Document => "text/html,application/xhtml+xml,application/xml;q=0.9,image/jxl,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7",
        Kind::Script | Kind::Xhr => "*/*",
        Kind::Style => "text/css,*/*;q=0.1",
    });
    if trustworthy {
        let (site, mode, destination) = match kind {
            Kind::Document => ("none", "navigate", "document"),
            Kind::Xhr => ("same-origin", "cors", "empty"),
            Kind::Style => ("same-origin", "no-cors", "style"),
            Kind::Script => ("same-origin", "no-cors", "script"),
        };
        add("Sec-Fetch-Site", site);
        add("Sec-Fetch-Mode", mode);
        if kind == Kind::Document { add("Sec-Fetch-User", "?1"); }
        add("Sec-Fetch-Dest", destination);
    }
    add("Accept-Encoding", http1::request::accept_encoding(url));
    headers
}

fn prepare(request: Request, url: RequestUrl) -> io::Result<PreparedRequest> {
    let headers = headers(request.kind, &url);
    let info = RequestInfo {
        url,
        method: b"GET".to_vec(),
        cache_load: CacheLoad::Normal,
        upload: UploadBody::None,
        caller_headers: headers,
        referrer: (!request.referer.is_empty()).then_some(request.referer),
        user_agent: HEADLESS_USER_AGENT.as_bytes().to_vec(),
        accept_language: b"en-US,en;q=0.9".to_vec(),
        cookie_line: Vec::new(),
    };
    PreparedRequest::new(&info).map_err(|_| io::ErrorKind::InvalidInput.into())
}

async fn read<S>(
    executor: &LocalExecutor<'_>, stream: S, probe: Probe, request: PreparedRequest, limit: usize,
    certificates: Vec<Vec<u8>>,
) -> io::Result<Response>
where S: smol::io::AsyncRead + smol::io::AsyncWrite + Unpin + 'static {
    let connected = Connected {
        stream, liveness: Arc::new(probe), verdict: Arc::new(ConnectionVerdict::default()),
    };
    let tasks = std::cell::RefCell::new(Vec::new());
    let result = async {
        let attempt = send_attempt(&request, connected, Misdirection::Accept, &|task| {
            tasks.borrow_mut().push(executor.spawn(task));
        }).await.map_err(|_| io::ErrorKind::InvalidData)?;
        let Attempt::Response(mut response) = attempt else { return Err(io::ErrorKind::InvalidData.into()); };
        let mut body = Vec::new();
        if !is_redirect_status(response.headers.response_code()) {
            while let Some(chunk) = response.next_chunk().await {
                let bytes = chunk.map_err(|_| io::ErrorKind::InvalidData)?;
                if bytes.len() > limit - body.len() { return Err(io::ErrorKind::FileTooLarge.into()); }
                body.extend_from_slice(&bytes);
            }
        }
        io::Result::Ok((response.headers, body))
    }.await;
    for task in tasks.into_inner() { task.cancel().await; }
    let (head, mut body) = result?;
    let encoded_len = body.len();
    if !is_redirect_status(head.response_code()) {
        let layers = super::codings(&head)?;
        body = http_content_decoding::decode_codings(&layers, body, limit).await.map_err(super::decode_error)?;
    }
    Ok(Response { head, encoded_len, body, certificates })
}

async fn fetch(
    executor: &LocalExecutor<'_>, stream: Async<TcpStream>, probe: Probe, request: Request,
) -> io::Result<Response> {
    let url = RequestUrl::parse(&request.url).map_err(|_| io::ErrorKind::InvalidInput)?;
    let secure = url.is_cryptographic();
    let limit = request.kind.limit();
    let prepared = prepare(request, url)?;
    if !secure { return read(executor, stream, probe, prepared, limit, Vec::new()).await; }
    let tls = BrowserTls::new(CertificatePolicy::new(Vec::new()));
    let stream = tls.connect(stream, prepared.destination().host(), &[NextProto::Http11]).await
        .map_err(|error| io::Error::new(io::ErrorKind::PermissionDenied, error))?;
    let chain = stream.verified_chain().filter(|chain| !chain.is_empty())
        .ok_or(io::ErrorKind::PermissionDenied)?.to_vec();
    read(executor, stream, probe, prepared, limit, chain).await
}

pub fn run() -> io::Result<()> {
    let socket = child::channel()?;
    let stream = TcpStream::from(rustix::io::dup(io::stdout())?);
    stream.peer_addr()?;
    let probe = Probe(stream.try_clone()?);
    smol::initialize_reactor_without_timerfd()?;
    let stream = Async::new(stream)?;
    let executor = LocalExecutor::new();
    child::restrict(sandbox::native_network_filter(), 24, wire::MAX_REPLY as u64)?;
    let request = wire::request(&socket)?;
    let result = smol::block_on(executor.run(fetch(&executor, stream, probe, request)));
    wire::finish(&socket, result)
}
