use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures_lite::io::{AsyncRead, AsyncWrite};
use h12tiny_web::{WebSocketClientConnection, WebSocketClientHandshake, WebSocketConnectError, WebSocketHandshakeOutcome};
use socks_egress::{Destination, RelayDialer, SocksConnector, Tunnel};
use tls_client::{BrowserTls, NextProto, TlsFailure, TlsStream};

/// An opening request for a WebSocket through the appliance relay.
#[derive(Clone, Debug)]
pub struct OpenRequest {
    url: String,
    origin: String,
    user_agent: String,
    accept_language: Option<String>,
    headers: Vec<(String, String)>,
    subprotocols: Vec<String>,
}

impl OpenRequest {
    /// Sets the URL, document origin, and user agent used in the opening handshake.
    pub fn new(url: impl Into<String>, origin: impl Into<String>, user_agent: impl Into<String>) -> Self {
        Self { url: url.into(), origin: origin.into(), user_agent: user_agent.into(), accept_language: None, headers: Vec::new(), subprotocols: Vec::new() }
    }

    /// Adds a caller-provided opening header.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Adds an offered subprotocol in preference order.
    pub fn subprotocol(mut self, value: impl Into<String>) -> Self {
        self.subprotocols.push(value.into());
        self
    }

    /// Sets the accepted language header.
    pub fn accept_language(mut self, value: impl Into<String>) -> Self {
        self.accept_language = Some(value.into());
        self
    }
}

/// Failure to establish a WebSocket through the relay.
#[derive(Debug)]
pub enum OpenError {
    InvalidUrl,
    InvalidOrigin,
    Proxy(socks_egress::ConnectError),
    Tls(TlsFailure),
    Handshake(WebSocketConnectError),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl => f.write_str("invalid WebSocket URL"),
            Self::InvalidOrigin => f.write_str("invalid WebSocket origin"),
            Self::Proxy(error) => write!(f, "SOCKS connection failed: {error}"),
            Self::Tls(error) => write!(f, "TLS connection failed: {error}"),
            Self::Handshake(error) => write!(f, "WebSocket handshake failed: {error}"),
        }
    }
}

impl std::error::Error for OpenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Proxy(error) => Some(error),
            Self::Tls(error) => Some(error),
            Self::Handshake(error) => Some(error),
            Self::InvalidUrl | Self::InvalidOrigin => None,
        }
    }
}

/// The relay tunnel carrying a WebSocket, optionally protected by verified TLS.
#[derive(Debug)]
pub struct Transport<S>(TransportKind<S>);

#[derive(Debug)]
enum TransportKind<S> {
    Plain(Tunnel<S>),
    Secure(TlsStream<Tunnel<S>>),
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for Transport<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<std::io::Result<usize>> {
        match &mut self.0 {
            TransportKind::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            TransportKind::Secure(stream) => Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Transport<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        match &mut self.0 {
            TransportKind::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            TransportKind::Secure(stream) => Pin::new(stream).poll_write(cx, buf),
        }
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match &mut self.0 {
            TransportKind::Plain(stream) => Pin::new(stream).poll_flush(cx),
            TransportKind::Secure(stream) => Pin::new(stream).poll_flush(cx),
        }
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match &mut self.0 {
            TransportKind::Plain(stream) => Pin::new(stream).poll_close(cx),
            TransportKind::Secure(stream) => Pin::new(stream).poll_close(cx),
        }
    }
}

/// Opens an HTTP/1.1 WebSocket over SOCKS. Dropping the future closes an in-progress tunnel.
///
/// # Errors
/// Returns the URL, relay, certificate, TLS, or opening-handshake failure.
pub async fn open<D: RelayDialer>(relay: &SocksConnector<D>, tls: &BrowserTls, request: &OpenRequest) -> Result<(WebSocketClientConnection<Transport<D::Stream>>, WebSocketHandshakeOutcome), OpenError> {
    let uri: http::Uri = request.url.parse().map_err(|_| OpenError::InvalidUrl)?;
    let secure = match uri.scheme_str() { Some("ws") => false, Some("wss") => true, _ => return Err(OpenError::InvalidUrl) };
    let authority = uri.authority().ok_or(OpenError::InvalidUrl)?;
    if authority.as_str().contains('@') || request.url.contains('#') || authority.port().is_some() && authority.port_u16().is_none() {
        return Err(OpenError::InvalidUrl);
    }
    let host = authority.host().trim_start_matches('[').trim_end_matches(']');
    let port = authority.port_u16().unwrap_or(if secure { 443 } else { 80 });
    let destination = Destination::new(host, port).map_err(|_| OpenError::InvalidUrl)?;
    if request.origin != "null" && !request.origin.starts_with("http://") && !request.origin.starts_with("https://") {
        return Err(OpenError::InvalidOrigin);
    }
    let target = uri.path_and_query().map_or("/", |path| path.as_str());
    let encoding = if super::is_loopback(host) { "gzip, deflate, br, zstd" } else { "gzip, deflate" };
    let mut handshake = WebSocketClientHandshake::new(authority.as_str(), target)
        .origin(&request.origin).user_agent(&request.user_agent).accept_encoding(encoding)
        .header("Pragma", "no-cache").header("Cache-Control", "no-cache");
    if let Some(language) = &request.accept_language { handshake = handshake.accept_language(language); }
    for (name, value) in &request.headers { handshake = handshake.header(name, value); }
    for protocol in &request.subprotocols { handshake = handshake.subprotocol(protocol); }
    let handshake = handshake.prepare().map_err(OpenError::Handshake)?;
    let tunnel = relay.connect(&destination).await.map_err(OpenError::Proxy)?;
    let stream = if secure {
        Transport(TransportKind::Secure(tls.connect(tunnel, host, &[NextProto::Http11]).await.map_err(OpenError::Tls)?))
    } else {
        Transport(TransportKind::Plain(tunnel))
    };
    handshake.connect(stream).await.map_err(OpenError::Handshake)
}
