//! An HTTP/2 request client over Smolith's `h2` engine.
//!
//! [`connect`] opens a session with the [`Profile`] Chromium 156 sends,
//! returns a [`Client`] that opens streams and a [`Connection`] future the
//! caller drives on its executor. Dropping a [`Response`] before the peer ends
//! the stream cancels it with `RST_STREAM(CANCEL)`.
//!
//! ```no_run
//! use h2_client::Client;
//! use futures_io::{AsyncRead, AsyncWrite};
//!
//! async fn open<T: AsyncRead + AsyncWrite + Unpin + 'static>(io: T, spawn: impl FnOnce(h2_client::Connection<T>)) -> Result<(), h2_client::Error> {
//!     let (client, connection) = h2_client::connect(io).await?;
//!     spawn(connection);
//!     let request = http::Request::builder().method("GET").uri("https://example.test/").body(()).expect("a request");
//!     let mut response = client.request(request).await?;
//!     while let Some(chunk) = response.next_chunk().await {
//!         let _chunk = chunk?;
//!     }
//!     Ok(())
//! }
//! ```

use std::fmt;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_io::{AsyncRead, AsyncWrite};
use http::{HeaderMap, Request};

mod profile;

#[doc(inline)]
pub use crate::profile::{Profile, RequestPriority};

/// What ended an HTTP/2 exchange.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// The peer reset the stream.
    StreamReset,
    /// The peer or the engine started a connection shutdown.
    GoAway,
    /// The transport ended before the exchange completed.
    Closed,
    /// A protocol violation or a request the engine refuses.
    Protocol,
    /// Reading or writing the transport failed.
    Transport,
}

/// A failed HTTP/2 exchange.
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    reason: Option<u32>,
    source: h2::Error,
}

impl Error {
    /// What ended the exchange.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The `RST_STREAM` or `GOAWAY` error code the peer sent, when it sent one.
    pub fn reason(&self) -> Option<u32> {
        self.reason
    }

    /// Whether the error came from a GOAWAY frame received from the peer.
    pub fn is_peer_goaway(&self) -> bool {
        self.source.is_go_away() && self.source.is_remote()
    }

    /// The transport failure, when the exchange ended with one.
    pub fn transport(&self) -> Option<&io::Error> {
        self.source.get_io()
    }

    fn classify(source: h2::Error) -> Self {
        let reason = source.reason().map(u32::from);
        let kind = if source.is_go_away() {
            ErrorKind::GoAway
        } else if source.is_reset() {
            if source.is_remote() { ErrorKind::StreamReset } else { ErrorKind::Protocol }
        } else if source.is_io() {
            match source.get_io().map(io::Error::kind) {
                Some(io::ErrorKind::UnexpectedEof) | Some(io::ErrorKind::ConnectionReset) | Some(io::ErrorKind::BrokenPipe) => ErrorKind::Closed,
                _ => ErrorKind::Transport,
            }
        } else {
            ErrorKind::Protocol
        };
        Error { kind, reason, source }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the HTTP/2 exchange failed ({:?})", self.kind)?;
        if let Some(reason) = self.reason {
            write!(f, " with error code {reason}")?;
        }
        write!(f, ": {}", self.source)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

impl From<h2::Error> for Error {
    fn from(source: h2::Error) -> Self {
        Error::classify(source)
    }
}

/// Opens an HTTP/2 session on `io`, which must already carry an established
/// transport whose ALPN selected `h2`.
///
/// # Errors
///
/// Returns the engine's failure when the preface or initial SETTINGS cannot be
/// written.
pub async fn connect<T>(io: T) -> Result<(Client, Connection<T>), Error>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    let mut builder = h2::client::Builder::new();
    Profile.apply(&mut builder);
    let (send, connection) = builder.handshake::<T, Bytes>(io).await?;
    Ok((Client { send }, Connection { inner: Box::pin(connection) }))
}

/// Opens streams on one HTTP/2 connection. Clones share the connection.
pub struct Client {
    send: h2::client::SendRequest<Bytes>,
}

impl Clone for Client {
    fn clone(&self) -> Self {
        Client { send: self.send.clone() }
    }
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("h2_client::Client").finish_non_exhaustive()
    }
}

impl Client {
    /// Sends a request without a body and returns the peer's response head.
    ///
    /// `request` must carry an absolute URI so the engine can write
    /// `:scheme`, `:authority` and `:path`. The connection's [`Connection`]
    /// future must be polled for this to make progress.
    ///
    /// # Errors
    ///
    /// Fails when the connection cannot open a stream, a peer reset arrives
    /// before the head, or the connection ends first. See [`Error::kind`].
    pub async fn request(&self, request: Request<()>) -> Result<Response, Error> {
        self.request_with_priority(request, RequestPriority::DEFAULT).await
    }

    /// Sends a bodyless request whose first HEADERS frame carries `priority`.
    ///
    /// # Errors
    ///
    /// Same as [`Self::request`].
    pub async fn request_with_priority(&self, request: Request<()>, priority: RequestPriority) -> Result<Response, Error> {
        self.request_with_body(request.map(|()| Bytes::new()), priority).await
    }

    /// Sends a buffered request body with the selected Chromium stream priority.
    ///
    /// The caller supplies any content headers. The engine queues the owned body
    /// and writes DATA as peer flow-control capacity becomes available. An
    /// empty body ends the stream in HEADERS.
    ///
    /// # Errors
    /// Returns the engine error if it cannot open the stream, queue the body, or
    /// receive the response head.
    pub async fn request_with_body(&self, request: Request<Bytes>, priority: RequestPriority) -> Result<Response, Error> {
        self.start_request_with_body(request, priority).await?.response().await
    }

    /// Opens a stream and queues its buffered body, without waiting for response headers.
    ///
    /// # Errors
    /// Returns the engine error if it cannot open the stream or queue the body.
    pub async fn start_request_with_body(&self, request: Request<Bytes>, priority: RequestPriority) -> Result<PendingResponse, Error> {
        let (parts, body) = request.into_parts();
        let empty = body.is_empty();
        let (response, mut send_stream) = self.open_stream(Request::from_parts(parts, ()), priority, empty).await?;
        if !empty {
            send_stream.send_data(body, true)?;
        }
        Ok(response)
    }

    /// Opens an HTTP/2 stream with a body supplied incrementally.
    ///
    /// Drive the connection while awaiting the response head or sending body
    /// chunks. The send half ends when [UploadStream::finish] succeeds.
    ///
    /// # Errors
    /// Returns the engine error if it cannot open the stream.
    pub async fn start_streaming_request(
        &self,
        request: Request<()>,
        priority: RequestPriority,
    ) -> Result<(PendingResponse, UploadStream), Error> {
        self.open_stream(request, priority, false).await.map(|(response, stream)| (response, UploadStream(stream)))
    }

    async fn open_stream(
        &self,
        mut request: Request<()>,
        priority: RequestPriority,
        end_on_headers: bool,
    ) -> Result<(PendingResponse, h2::SendStream<Bytes>), Error> {
        request.extensions_mut().insert(h2::ext::Priority::new(h2::StreamId::ZERO, priority.wire_weight(), true));
        let mut send = self.send.clone().ready().await?;
        let (response, stream) = send.send_request(request, end_on_headers)?;
        Ok((PendingResponse(response), stream))
    }
}

/// What prevented the request body from being sent.
#[derive(Debug)]
pub enum UploadError {
    /// The H2 engine rejected the DATA or flow-control operation.
    Stream(Error),
    /// The send half closed while the upload was waiting for flow-control capacity.
    Closed,
}

impl fmt::Display for UploadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stream(error) => error.fmt(f),
            Self::Closed => f.write_str("the HTTP/2 upload stream closed while waiting for capacity"),
        }
    }
}

impl std::error::Error for UploadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Stream(error) => Some(error),
            Self::Closed => None,
        }
    }
}

impl From<h2::Error> for UploadError {
    fn from(error: h2::Error) -> Self {
        Self::Stream(error.into())
    }
}

/// The send half of a streaming HTTP/2 request body.
#[derive(Debug)]
pub struct UploadStream(h2::SendStream<Bytes>);

impl UploadStream {
    /// Queues a body chunk as the peer grants stream and connection capacity.
    ///
    /// Poll the connection concurrently. Empty chunks have no effect.
    ///
    /// # Errors
    /// Returns an error if the stream closes or the engine rejects a DATA write.
    pub async fn send(&mut self, mut chunk: Bytes) -> Result<(), UploadError> {
        const MAX_H2_WINDOW: usize = 0x7fff_ffff;
        while !chunk.is_empty() {
            self.0.reserve_capacity(chunk.len().min(MAX_H2_WINDOW));
            let credit = self.0.capacity();
            let capacity = if credit == 0 {
                std::future::poll_fn(|cx| self.0.poll_capacity(cx)).await.ok_or(UploadError::Closed)??
            } else {
                credit
            };
            let len = capacity.min(chunk.len());
            self.0.send_data(chunk.split_to(len), false)?;
        }
        Ok(())
    }

    /// Marks the end of the request body on a final DATA frame.
    ///
    /// # Errors
    /// Returns the engine error if it cannot queue the final DATA frame.
    pub fn finish(mut self) -> Result<(), UploadError> {
        self.0.send_data(Bytes::new(), true)?;
        Ok(())
    }
}

/// An open HTTP/2 request stream awaiting response headers.
#[must_use = "the response head must be awaited or dropped to cancel the request"]
#[derive(Debug)]
pub struct PendingResponse(h2::client::ResponseFuture);

impl PendingResponse {
    /// The stream id assigned by the HTTP/2 connection.
    ///
    /// # Panics
    /// If the lock on the stream store is poisoned.
    pub fn stream_id(&self) -> u32 {
        self.0.stream_id().as_u32()
    }

    /// Waits for the response head.
    ///
    /// # Errors
    /// Returns the engine error if the stream ends before the response head arrives.
    pub async fn response(self) -> Result<Response, Error> {
        let response = self.0.await?;
        let (parts, body) = response.into_parts();
        Ok(Response { status: parts.status.as_u16(), headers: parts.headers, body, trailers: None })
    }
}

/// A response head and its body stream.
pub struct Response {
    status: u16,
    headers: HeaderMap,
    body: h2::RecvStream,
    trailers: Option<HeaderMap>,
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("h2_client::Response").field("status", &self.status).field("headers", &self.headers).finish_non_exhaustive()
    }
}

impl Response {
    /// The `:status` pseudo-header value.
    pub fn status(&self) -> u16 {
        self.status
    }

    /// The response's regular headers.
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// Encoded bytes attributed to the response header blocks received on this stream.
    pub fn encoded_header_length(&self) -> u64 { self.body.received_frame_bytes().header_block_ends }

    /// The H2 response byte count Chromium uses for CDP transfer size.
    ///
    /// Read until end of stream before calling this to include the complete response.
    ///
    /// # Panics
    /// If the frame counts sum to more than a `u64` can hold.
    pub fn encoded_data_length(&self) -> u64 {
        let bytes = self.body.received_frame_bytes();
        bytes.header_block_ends.checked_add(bytes.data_headers_and_payloads)
            .expect("the response byte count fits in u64")
    }

    /// The trailers that followed the body, once [`Self::next_chunk`] returned
    /// `None`.
    pub fn trailers(&self) -> Option<&HeaderMap> {
        self.trailers.as_ref()
    }

    /// Returns the next body chunk, or `None` after the peer's end of stream.
    ///
    /// Each chunk is released back to the connection's flow control before it
    /// is returned, so a body larger than the stream window keeps arriving.
    /// Dropping this response before `None` resets the stream.
    ///
    /// # Errors
    ///
    /// Yields the peer's reset or the connection's end as [`Error`].
    pub async fn next_chunk(&mut self) -> Option<Result<Bytes, Error>> {
        match self.body.data().await {
            Some(Ok(chunk)) => {
                let size = chunk.len();
                if let Err(error) = self.body.flow_control().release_capacity(size) {
                    return Some(Err(error.into()));
                }
                Some(Ok(chunk))
            }
            Some(Err(error)) => Some(Err(error.into())),
            None => {
                match self.body.trailers().await {
                    Ok(trailers) => self.trailers = trailers,
                    Err(error) => return Some(Err(error.into())),
                }
                None
            }
        }
    }
}

/// Drives one HTTP/2 connection. Poll it until it completes; a completed
/// connection has closed its transport.
pub struct Connection<T> {
    inner: Pin<Box<h2::client::Connection<T, Bytes>>>,
}

impl<T> fmt::Debug for Connection<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("h2_client::Connection").finish_non_exhaustive()
    }
}

impl<T> Future for Connection<T>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    type Output = Result<(), Error>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.inner.as_mut().poll(cx).map_err(Error::classify)
    }
}
