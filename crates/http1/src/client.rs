use std::collections::VecDeque;
use std::convert::Infallible;
use std::error::Error as StdError;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use futures_io::{AsyncRead, AsyncWrite};
use h12tiny_core::io::FuturesIo;
use http_body::{Body, Frame, SizeHint};
use hyper::ext::{Http1RequestBody, Http1RequestHead};
use socks_egress::{ConnectError, Destination};

use crate::net_error::NetError;
use crate::request::{self, BodyFraming, InvalidRequest, RequestInfo, WireRequest};
use crate::request_url::RequestUrl;
use crate::response_headers::HttpResponseHeaders;
use crate::response_reader::{ChromiumResponse, ConnectionVerdict, Misdirection, RejectedResponse, ResponseError, ResponseReader};
use crate::stream_parser::SocketLiveness;

const TRANSPORT_READ_SIZE: usize = 64 * 1024;

pub struct RequestBody {
    frames: VecDeque<Bytes>,
}

impl Body for RequestBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        Poll::Ready(self.frames.pop_front().map(|frame| Ok(Frame::data(frame))))
    }

    fn is_end_stream(&self) -> bool {
        self.frames.is_empty()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.frames.iter().map(|frame| frame.len() as u64).sum())
    }
}

#[derive(Clone, Debug)]
pub struct PreparedRequest {
    url: RequestUrl,
    method: Vec<u8>,
    wire: WireRequest,
}

impl PreparedRequest {
    pub fn new(info: &RequestInfo) -> Result<Self, InvalidRequest> {
        Ok(PreparedRequest { url: info.url.clone(), method: info.method.clone(), wire: request::build(info)? })
    }

    pub fn wire_bytes(&self) -> Vec<u8> {
        self.wire.wire_bytes()
    }

    /// Returns the value of a prepared header, matching its name case-insensitively.
    pub fn header(&self, name: &[u8]) -> Option<&[u8]> {
        self.wire.headers.get(name)
    }

    pub fn destination(&self) -> Destination {
        self.url.destination()
    }

    /// The path and query sent in the request line.
    pub fn path_for_request(&self) -> &str {
        self.url.path_for_request()
    }

    fn hyper_request(&self, misdirection: Misdirection, liveness: Arc<dyn SocketLiveness>, verdict: Arc<ConnectionVerdict>) -> http::Request<RequestBody> {
        let (framing, frames) = match &self.wire.body {
            BodyFraming::Empty => (Http1RequestBody::Empty, VecDeque::new()),
            BodyFraming::Length(body) => (Http1RequestBody::Length(body.len() as u64), VecDeque::from([Bytes::copy_from_slice(body)])),
            BodyFraming::Chunked(chunks) => (Http1RequestBody::Chunked, chunks.iter().map(|chunk| Bytes::copy_from_slice(chunk)).collect()),
        };
        let mut request = http::Request::new(RequestBody { frames });
        request.extensions_mut().insert(Http1RequestHead::new(Bytes::copy_from_slice(&self.wire.head), framing));
        let url = self.url.clone();
        let method = self.method.clone();
        let accept_encoding = self.wire.headers.get(b"Accept-Encoding").map(<[u8]>::to_vec);
        hyper::ext::frame_response(&mut request, move || {
            Box::new(ResponseReader::new(&url, &method, accept_encoding.clone(), misdirection, liveness.clone(), verdict.clone()))
        });
        request
    }
}

pub struct Connected<S> {
    pub stream: S,
    pub liveness: Arc<dyn SocketLiveness>,
    pub verdict: Arc<ConnectionVerdict>,
}

#[derive(Debug)]
pub enum SendError<E = ConnectError> {
    Connect(E),
    Net(NetError),
    Transport(hyper::Error),
}

impl<E> SendError<E> {
    /// Transforms the dial error while preserving HTTP and transport failures.
    pub fn map_connect<T>(self, map: impl FnOnce(E) -> T) -> SendError<T> {
        match self {
            Self::Connect(error) => SendError::Connect(map(error)),
            Self::Net(error) => SendError::Net(error),
            Self::Transport(error) => SendError::Transport(error),
        }
    }
}

fn response_error(error: &(dyn StdError + 'static)) -> Option<ResponseError> {
    let mut source = Some(error);
    while let Some(error) = source {
        if let Some(response) = error.downcast_ref::<ResponseError>() {
            return Some(*response);
        }
        if let Some(io) = error.downcast_ref::<std::io::Error>()
            && let Some(response) = io.get_ref().and_then(|inner| inner.downcast_ref::<ResponseError>())
        {
            return Some(*response);
        }
        source = error.source();
    }
    None
}

pub struct Response {
    pub headers: HttpResponseHeaders,
    body: hyper::body::Incoming,
    read_policy: Arc<Mutex<ReadPolicy>>,
    remaining_available: Option<usize>,
}

impl Response {
    /// Continue reading ready bytes up to the limit, closing the connection if a socket read stalls.
    pub fn read_available_body(&mut self, limit: usize) {
        self.remaining_available = Some(limit);
        let previous = std::mem::replace(&mut *self.read_policy.lock().expect("response read policy lock"), ReadPolicy::Available);
        if let ReadPolicy::Wait(Some(waker)) = previous { waker.wake(); }
    }

    pub async fn next_chunk(&mut self) -> Option<Result<Bytes, SendError>> {
        if self.remaining_available == Some(0) {
            return Some(Err(SendError::Net(NetError::ConnectionAborted)));
        }
        loop {
            let frame = std::future::poll_fn(|cx| Pin::new(&mut self.body).poll_frame(cx)).await?;
            match frame {
                Ok(frame) => match frame.into_data() {
                    Ok(mut data) => {
                        if let Some(remaining) = &mut self.remaining_available {
                            data.truncate(*remaining);
                            *remaining -= data.len();
                        }
                        return Some(Ok(data));
                    }
                    Err(_) => continue,
                },
                Err(error) => {
                    return Some(Err(match response_error(&error) {
                        Some(ResponseError::Net(net)) => SendError::Net(net),
                        _ => SendError::Transport(error),
                    }));
                }
            }
        }
    }
}

struct ResponseStream<S> {
    stream: S,
    read_policy: Arc<Mutex<ReadPolicy>>,
}

enum ReadPolicy { Wait(Option<Waker>), Available }

impl<S: AsyncRead + Unpin> AsyncRead for ResponseStream<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &mut [u8]) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.stream).poll_read(cx, bytes);
        if result.is_pending() {
            match &mut *self.read_policy.lock().expect("response read policy lock") {
                ReadPolicy::Available => return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into())),
                ReadPolicy::Wait(waker) => *waker = Some(cx.waker().clone()),
            }
        }
        result
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for ResponseStream<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_close(cx)
    }
}

pub type Spawn<'a> = &'a dyn Fn(Pin<Box<dyn Future<Output = ()>>>);

/// The result of sending one HTTP/1 request on an established connection.
pub enum Attempt {
    /// The final response for this attempt.
    Response(Response),
    /// The peer returned 421 and the selected policy calls for a fresh connection.
    Misdirected,
}

/// Sends one request on the supplied stream, leaving connection selection to the caller.
///
/// A retryable 421 is returned as [`Attempt::Misdirected`] after the response reader marks
/// the connection non-reusable.
pub async fn send_attempt<S>(
    request: &PreparedRequest,
    connected: Connected<S>,
    misdirection: Misdirection,
    spawn: Spawn<'_>,
) -> Result<Attempt, SendError<Infallible>>
where
    S: futures_io::AsyncRead + futures_io::AsyncWrite + Unpin + 'static,
{
    let read_policy = Arc::new(Mutex::new(ReadPolicy::Wait(None)));
    let stream = ResponseStream { stream: connected.stream, read_policy: Arc::clone(&read_policy) };
    let (mut sender, connection) = hyper::client::conn::http1::Builder::new()
        .read_buf_exact_size(Some(TRANSPORT_READ_SIZE))
        .handshake::<_, RequestBody>(FuturesIo::new(stream))
        .await
        .map_err(SendError::Transport)?;
    spawn(Box::pin(async move {
        let _ = connection.await;
    }));
    match sender.send_request(request.hyper_request(misdirection, connected.liveness, connected.verdict)).await {
        Ok(response) => {
            let (parts, mut body) = response.into_parts();
            if let Some(RejectedResponse(error)) = parts.extensions.get::<RejectedResponse>().copied() {
                spawn(Box::pin(async move { while let Some(Ok(_)) = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {} }));
                return Err(SendError::Net(error));
            }
            let ChromiumResponse(headers) = parts.extensions.get::<ChromiumResponse>().cloned().expect("framed responses carry their Chromium headers");
            Ok(Attempt::Response(Response { headers, body, read_policy, remaining_available: None }))
        }
        Err(error) => match response_error(&error) {
            Some(ResponseError::Misdirected) => Ok(Attempt::Misdirected),
            Some(ResponseError::Net(net)) => Err(SendError::Net(net)),
            None => Err(SendError::Transport(error)),
        },
    }
}

pub async fn send<S, D, F, E>(request: &PreparedRequest, mut dial: D, spawn: Spawn<'_>) -> Result<Response, SendError<E>>
where
    S: futures_io::AsyncRead + futures_io::AsyncWrite + Unpin + 'static,
    D: FnMut(Destination) -> F,
    F: Future<Output = Result<Connected<S>, E>>,
{
    let mut misdirection = Misdirection::Retry;
    loop {
        let connected = dial(request.destination()).await.map_err(SendError::Connect)?;
        match send_attempt(request, connected, misdirection, spawn).await.map_err(|error| error.map_connect(|never| match never {}))? {
            Attempt::Response(response) => return Ok(response),
            Attempt::Misdirected => misdirection = Misdirection::Accept,
        }
    }
}
