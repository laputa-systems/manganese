//! One request hop over HTTP/1: the accepted `http1` client builds the request
//! from the URLRequest-level header set, dials through the accepted
//! `socks-egress` connector, and parses the scripted response. The scripted
//! relay is the box's stand-in for the appliance's SOCKS5 relay, so the hop is
//! a real HTTP/1 transaction over a caller-dialed stream.

use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use http_cache::cache::NetResponse;
use http1::client::{self, Connected, PreparedRequest, SendError};
use http1::request::{CacheLoad, RequestInfo, UploadBody};
use http1::request_url::RequestUrl;
use http1::response_reader::ConnectionVerdict;
use http1::stream_parser::SocketLiveness;
use hyper::rt::{Sleep, Timer};
use socks_egress::{APPLIANCE_RELAY, RelayDialer, SocksConnector, Tunnel};

#[derive(Clone, Debug)]
pub struct Script {
    pub segments: Vec<Vec<u8>>,
    pub request_len: usize,
}

struct StreamState {
    script: Arc<Script>,
    socks_phase: u8,
    socks_reply: VecDeque<u8>,
    sent: Vec<u8>,
    next_segment: usize,
    reader: Option<std::task::Waker>,
}

struct ScriptedStream(Arc<Mutex<StreamState>>);

impl futures_io::AsyncRead for ScriptedStream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
        let mut state = self.0.lock().expect("stream lock");
        if !state.socks_reply.is_empty() {
            let size = buf.len().min(state.socks_reply.len());
            for (slot, byte) in buf.iter_mut().zip(state.socks_reply.drain(..size)) {
                *slot = byte;
            }
            return Poll::Ready(Ok(size));
        }
        if state.socks_phase != 2 {
            return Poll::Ready(Err(io::Error::other("the SOCKS client read before sending its request")));
        }
        if state.sent.len() < state.script.request_len {
            state.reader = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let script = state.script.clone();
        if let Some(segment) = script.segments.get(state.next_segment) {
            if buf.len() < segment.len() {
                return Poll::Ready(Err(io::Error::other("transport read buffer is smaller than a segment")));
            }
            buf[..segment.len()].copy_from_slice(segment);
            state.next_segment += 1;
            return Poll::Ready(Ok(segment.len()));
        }
        Poll::Ready(Ok(0))
    }
}

impl futures_io::AsyncWrite for ScriptedStream {
    fn poll_write(self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let mut state = self.0.lock().expect("stream lock");
        match state.socks_phase {
            0 => {
                state.socks_phase = 1;
                state.socks_reply.extend([0x05, 0x00]);
                return Poll::Ready(Ok(buf.len()));
            }
            1 => {
                state.socks_phase = 2;
                state.socks_reply.extend([0x05, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
                return Poll::Ready(Ok(buf.len()));
            }
            _ => {}
        }
        state.sent.extend_from_slice(buf);
        if state.sent.len() >= state.script.request_len
            && let Some(reader) = state.reader.take()
        {
            reader.wake();
        }
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[derive(Clone)]
struct ScriptedRelay {
    script: Arc<Script>,
}

impl RelayDialer for ScriptedRelay {
    type Stream = ScriptedStream;
    type Connect = std::future::Ready<io::Result<ScriptedStream>>;

    fn connect(&self, _relay: SocketAddr) -> Self::Connect {
        let state = StreamState {
            script: self.script.clone(),
            socks_phase: 0,
            socks_reply: VecDeque::new(),
            sent: Vec::new(),
            next_segment: 0,
            reader: None,
        };
        std::future::ready(Ok(ScriptedStream(Arc::new(Mutex::new(state)))))
    }
}

struct ScriptLiveness(Arc<Mutex<StreamState>>);

impl SocketLiveness for ScriptLiveness {
    fn has_undelivered_data(&self) -> bool {
        let state = self.0.lock().expect("stream lock");
        state.next_segment < state.script.segments.len()
    }

    fn is_peer_open(&self) -> bool {
        false
    }
}

struct UnreachedDeadline;

impl Future for UnreachedDeadline {
    type Output = ();
    fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()> {
        Poll::Pending
    }
}

impl Sleep for UnreachedDeadline {}

struct UnadvancedMockTime;

impl Timer for UnadvancedMockTime {
    fn sleep(&self, _duration: Duration) -> Pin<Box<dyn Sleep>> {
        Box::pin(UnreachedDeadline)
    }

    fn sleep_until(&self, _deadline: std::time::Instant) -> Pin<Box<dyn Sleep>> {
        Box::pin(UnreachedDeadline)
    }
}

fn response_bytes(status: &str, headers: &[(Vec<u8>, Vec<u8>)], body: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(status.as_bytes());
    bytes.extend_from_slice(b"\r\n");
    for (name, value) in headers {
        bytes.extend_from_slice(name);
        bytes.extend_from_slice(b": ");
        bytes.extend_from_slice(value);
        bytes.extend_from_slice(b"\r\n");
    }
    bytes.extend_from_slice(b"\r\n");
    bytes.extend_from_slice(body);
    bytes
}

/// Send one hop's request through `http1` over a scripted SOCKS5 relay and
/// return the parsed transaction response.
pub fn send(
    method: &str,
    url: &str,
    headers: &[(Vec<u8>, Vec<u8>)],
    body: &[u8],
    chunked: bool,
    status: &str,
    response_headers: &[(Vec<u8>, Vec<u8>)],
    response_body: &[u8],
) -> Result<NetResponse, i32> {
    let url = RequestUrl::parse(url).map_err(|_| -300)?;
    let referrer = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(b"Referer"))
        .and_then(|(_, value)| String::from_utf8(value.clone()).ok());
    let upload = if body.is_empty() {
        UploadBody::None
    } else if chunked {
        UploadBody::Chunked(vec![body.to_vec()])
    } else {
        UploadBody::Bytes(body.to_vec())
    };
    let info = RequestInfo {
        url,
        method: method.as_bytes().to_vec(),
        cache_load: CacheLoad::Normal,
        upload,
        caller_headers: headers.to_vec(),
        referrer,
        user_agent: Vec::new(),
        accept_language: Vec::new(),
        cookie_line: Vec::new(),
    };
    let request = PreparedRequest::new(&info).map_err(|_| -4)?;
    let wire_response = response_bytes(status, response_headers, response_body);
    let script = Arc::new(Script { segments: vec![wire_response], request_len: request.wire_bytes().len() });
    let outcome: Arc<Mutex<Option<Result<NetResponse, i32>>>> = Arc::new(Mutex::new(None));
    let executor = std::rc::Rc::new(smol::LocalExecutor::new());
    {
        let outcome = outcome.clone();
        let script = script.clone();
        let spawner = executor.clone();
        executor
            .spawn(async move {
                let connector = SocksConnector::new(
                    APPLIANCE_RELAY,
                    ScriptedRelay { script: script.clone() },
                    Arc::new(UnadvancedMockTime),
                );
                let dial = |destination| {
                    let connector = connector.clone();
                    async move {
                        let tunnel: Tunnel<ScriptedStream> = connector.connect(&destination).await?;
                        let state = tunnel.get_ref().0.clone();
                        let verdict = Arc::new(ConnectionVerdict::default());
                        Ok(Connected { stream: tunnel, liveness: Arc::new(ScriptLiveness(state)), verdict })
                    }
                };
                let spawner = spawner.clone();
                let spawn = |future| spawner.spawn(future).detach();
                let result = match client::send(&request, dial, &spawn).await {
                    Ok(mut response) => {
                        let status = String::from_utf8_lossy(response.headers.status_line()).into_owned();
                        let headers = response
                            .headers
                            .header_lines()
                            .into_iter()
                            .map(|(name, value)| (name.to_vec(), value.to_vec()))
                            .collect();
                        let mut body = Vec::new();
                        let mut error = None;
                        while let Some(chunk) = response.next_chunk().await {
                            match chunk {
                                Ok(data) => body.extend_from_slice(&data),
                                Err(failure) => {
                                    error = Some(failure);
                                    break;
                                }
                            }
                        }
                        match error {
                            Some(failure) => Err(map_error(failure)),
                            None => Ok(NetResponse { status, headers, body }),
                        }
                    }
                    Err(error) => Err(map_error(error)),
                };
                *outcome.lock().expect("outcome lock") = Some(result);
            })
            .detach();
    }
    while executor.try_tick() {}
    let result = outcome.lock().expect("outcome lock").take();
    result.unwrap_or(Err(-9))
}

fn map_error(error: SendError) -> i32 {
    match error {
        SendError::Connect(connect) => connect.net_error().code() as i32,
        SendError::Net(net) => net.code() as i32,
        SendError::Transport(_) => -2,
    }
}
