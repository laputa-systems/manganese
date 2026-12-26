#[cfg(test)]
mod tests;

use std::io;
use std::net::TcpStream;
use std::sync::Arc;

use http1::client::{Attempt, Connected, PreparedRequest, send_attempt};
use http1::redirect::is_redirect_status;
use http1::request::{RequestInfo, UploadBody};
use http1::request_url::RequestUrl;
use http1::response_headers::HttpResponseHeaders;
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

pub(super) fn headers(kind: Kind, url: &RequestUrl, agent: &super::AgentHeaders) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut headers = Vec::new();
    let mut add = |name: &str, value: &str| {
        headers.push((name.as_bytes().to_vec(), value.as_bytes().to_vec()));
    };
    let trustworthy = url.is_cryptographic() || url.is_localhost();
    if trustworthy && agent.send_client_hints() {
        add("sec-ch-ua", r#""Not:A-Brand";v="8", "Chromium";v="156""#);
        add("sec-ch-ua-mobile", "?0");
        add("sec-ch-ua-platform", r#""Linux""#);
    }
    if kind == Kind::Document { add("Upgrade-Insecure-Requests", "1"); }
    add("User-Agent", agent.agent());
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

pub(super) fn prepare(request: Request, url: RequestUrl) -> RequestInfo {
    let mut headers = headers(request.kind, &url, &request.agent);
    for (name, value) in request.validators.fields() {
        if !value.is_empty() { headers.push((name.to_vec(), value.to_vec())); }
    }
    RequestInfo {
        url,
        method: b"GET".to_vec(),
        cache_load: request.cache_load,
        upload: UploadBody::None,
        caller_headers: headers,
        referrer: (!request.referer.is_empty()).then_some(request.referer),
        user_agent: request.agent.agent().as_bytes().to_vec(),
        accept_language: request.agent.language().as_bytes().to_vec(),
        cookie_line: request.cookie.into_bytes(),
    }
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
    let (head, body) = result?;
    if head.version().major == 2 { return Err(io::ErrorKind::InvalidData.into()); }
    decode(head, body, limit, certificates).await
}

async fn decode(
    head: HttpResponseHeaders, mut body: Vec<u8>, limit: usize, certificates: Vec<Vec<u8>>,
) -> io::Result<Response> {
    let encoded_len = body.len();
    if head.response_code() == 304 {
        if !body.is_empty() { return Err(io::ErrorKind::InvalidData.into()); }
    } else if !is_redirect_status(head.response_code()) {
        let layers = super::codings(&head)?;
        body = http_content_decoding::decode_codings(&layers, body, limit).await.map_err(super::decode_error)?;
    }
    Ok(Response { head, encoded_len, body, certificates })
}

struct Http2 {
    authority: String,
    client: h2_client::Client,
    driver: smol::Task<Result<(), h2_client::Error>>,
    chain: Vec<Vec<u8>>,
}

impl Http2 {
    async fn read(&mut self, info: &RequestInfo, kind: Kind) -> io::Result<Response> {
        if !info.url.is_cryptographic() || info.url.host_and_optional_port() != self.authority {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if self.driver.is_finished() {
            if let Err(error) = (&mut self.driver).await { return Err(super::h2::before_headers(error)); }
            return Err(io::ErrorKind::NotConnected.into());
        }
        let (head, body) = super::h2::read(&self.client, info, kind).await?;
        decode(head, body, kind.limit(), self.chain.clone()).await
    }
}

async fn fetch(
    executor: &LocalExecutor<'_>, stream: Async<TcpStream>, probe: Probe, request: Request, certificates: CertificatePolicy,
    session: &mut Option<Http2>,
) -> io::Result<Response> {
    let url = RequestUrl::parse(&request.url).map_err(|_| io::ErrorKind::InvalidInput)?;
    let kind = request.kind;
    let info = prepare(request, url);
    let prepared = || PreparedRequest::new(&info).map_err(|_| io::ErrorKind::InvalidInput);
    if !info.url.is_cryptographic() {
        return read(executor, stream, probe, prepared()?, kind.limit(), Vec::new()).await;
    }
    let tls = BrowserTls::new(certificates);
    let stream = tls.connect(stream, info.url.destination().host(), &[NextProto::Http2, NextProto::Http11]).await
        .map_err(|error| io::Error::new(io::ErrorKind::PermissionDenied, error))?;
    let chain = stream.verified_chain().filter(|chain| !chain.is_empty())
        .ok_or(io::ErrorKind::PermissionDenied)?.to_vec();
    match stream.negotiated_protocol() {
        Some(NextProto::Http2) => {
            let (client, connection) = h2_client::connect(stream).await.map_err(io::Error::other)?;
            let active = session.insert(Http2 {
                authority: info.url.host_and_optional_port(), client, driver: executor.spawn(connection), chain,
            });
            active.read(&info, kind).await
        }
        Some(NextProto::Http11) | None => read(executor, stream, probe, prepared()?, kind.limit(), chain).await,
    }
}

pub fn run() -> io::Result<()> {
    let stream = TcpStream::from(rustix::io::dup(io::stdout())?);
    serve(stream, CertificatePolicy::new(Vec::new()))
}

fn serve(stream: TcpStream, certificates: CertificatePolicy) -> io::Result<()> {
    let socket = child::channel()?;
    stream.peer_addr()?;
    let probe = Probe(stream.try_clone()?);
    smol::initialize_reactor_without_timerfd()?;
    let stream = Async::new(stream)?;
    let executor = LocalExecutor::new();
    child::restrict(sandbox::native_network_filter(), 24, wire::MAX_REPLY as u64)?;
    let mut turn = wire::Turn::FIRST;
    let request = wire::request(&socket, turn)?;
    let mut session = None;
    let mut result = smol::block_on(executor.run(fetch(&executor, stream, probe, request, certificates, &mut session)));
    loop {
        let success = result.is_ok();
        wire::finish(&socket, turn, result)?;
        let (true, Some(active), Some(next)) = (success, &mut session, turn.next()) else { break; };
        turn = next;
        let request = match wire::request(&socket, turn) {
            Ok(request) => request,
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error),
        };
        let url = RequestUrl::parse(&request.url).map_err(|_| io::ErrorKind::InvalidInput)?;
        let kind = request.kind;
        result = smol::block_on(executor.run(active.read(&prepare(request, url), kind)));
    }
    Ok(())
}
