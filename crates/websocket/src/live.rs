use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures_lite::io::{AsyncRead, AsyncWrite};
use h12tiny_web::{WebSocketClientFrameReader, WebSocketClientHandshake, WebSocketClientRequest, WebSocketClientWriter, WebSocketConnectError, WebSocketHandshakeOutcome};
use fastwebsockets::{Frame, OpCode, Payload, WebSocketError};
use super::{Channel, deflate_params, write_compressed};
use socks_egress::{Destination, RelayDialer, SocksConnector, Tunnel};
use tls_client::{BrowserTls, NextProto, TlsFailure, TlsStream};

/// An HTTP/1.1 WebSocket opening request.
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

/// Failure to establish a WebSocket.
#[derive(Debug)]
pub enum OpenError {
    /// The destination is not an acceptable WebSocket URL.
    InvalidUrl,
    /// The origin is not a serialized HTTP, HTTPS, or opaque origin.
    InvalidOrigin,
    /// The SOCKS relay could not establish the tunnel.
    Proxy(socks_egress::ConnectError),
    /// TLS negotiation or certificate verification failed.
    Tls(TlsFailure),
    /// The HTTP upgrade was rejected or malformed.
    Handshake(WebSocketConnectError),
    /// The selected extension parameters cannot be handled.
    UnsupportedExtension,
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl => f.write_str("invalid WebSocket URL"),
            Self::InvalidOrigin => f.write_str("invalid WebSocket origin"),
            Self::Proxy(error) => write!(f, "SOCKS connection failed: {error}"),
            Self::Tls(error) => write!(f, "TLS connection failed: {error}"),
            Self::Handshake(error) => write!(f, "WebSocket handshake failed: {error}"),
            Self::UnsupportedExtension => f.write_str("unsupported WebSocket extension parameters"),
        }
    }
}

impl std::error::Error for OpenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Proxy(error) => Some(error),
            Self::Tls(error) => Some(error),
            Self::Handshake(error) => Some(error),
            Self::InvalidUrl | Self::InvalidOrigin | Self::UnsupportedExtension => None,
        }
    }
}

/// The relay tunnel carrying a WebSocket, optionally protected by verified TLS.
#[derive(Debug)]
struct Transport<S>(TransportKind<S>);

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

const MAX_MESSAGE: usize = 64 * 1024 * 1024;

/// One complete message or peer close frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    /// A complete UTF-8 text message.
    Text(String),
    /// A complete binary message.
    Binary(Vec<u8>),
    /// The peer's close payload, including its optional status code.
    Close(Vec<u8>),
}

/// Failure while sending or receiving a WebSocket message.
#[derive(Debug)]
pub enum ChannelError {
    /// Framing or transport failed.
    Frame(WebSocketError),
    /// The frame sequence violated the WebSocket protocol.
    Protocol,
    /// A compressed payload was invalid or exceeded the output bound.
    Compression,
    /// A text message or close reason was not UTF-8.
    InvalidText,
    /// A message exceeded the channel limit.
    MessageTooLarge,
    /// The channel ended or a write was interrupted.
    Closed,
}

impl fmt::Display for ChannelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frame(error) => write!(f, "WebSocket frame error: {error}"),
            Self::Protocol => f.write_str("invalid WebSocket message sequence"),
            Self::Compression => f.write_str("invalid WebSocket compressed message"),
            Self::InvalidText => f.write_str("invalid UTF-8 in WebSocket message"),
            Self::MessageTooLarge => f.write_str("WebSocket message exceeds the limit"),
            Self::Closed => f.write_str("WebSocket is closed"),
        }
    }
}

impl std::error::Error for ChannelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self { Self::Frame(error) => Some(error), _ => None }
    }
}

struct Incoming {
    text: bool,
    compressed: bool,
    bytes: Vec<u8>,
}

/// A live client channel. Dropping it releases the underlying stream.
pub struct LiveChannel<S: AsyncRead + AsyncWrite> {
    reader: WebSocketClientFrameReader<S>,
    writer: WebSocketClientWriter<S>,
    size_limit: usize,
    channel: Channel,
    incoming: Option<Incoming>,
    server_no_context_takeover: bool,
    poisoned: bool,
    ended: bool,
}

impl<S: AsyncRead + AsyncWrite> fmt::Debug for LiveChannel<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.debug_struct("LiveChannel").finish_non_exhaustive() }
}

impl<S: AsyncRead + AsyncWrite + Unpin> LiveChannel<S> {
    /// Sends one text message, applying the negotiated compression policy.
    ///
    /// # Errors
    /// Returns a channel, compression, or transport error.
    pub async fn send_text(&mut self, text: &str) -> Result<(), ChannelError> {
        self.send(OpCode::Text, text.as_bytes()).await
    }

    /// Sends one binary message, applying the negotiated compression policy.
    ///
    /// # Errors
    /// Returns a channel, compression, or transport error.
    pub async fn send_binary(&mut self, bytes: &[u8]) -> Result<(), ChannelError> {
        self.send(OpCode::Binary, bytes).await
    }

    async fn send(&mut self, opcode: OpCode, bytes: &[u8]) -> Result<(), ChannelError> {
        if self.poisoned || self.ended || self.writer.is_closed() { return Err(ChannelError::Closed); }
        if bytes.len() >= self.size_limit { return Err(ChannelError::MessageTooLarge); }
        let frames = if self.channel.deflater.is_some() {
            let code = if opcode == OpCode::Text { 1 } else { 2 };
            write_compressed(&mut self.channel, true, code, bytes).ok_or(ChannelError::Compression)?
        } else {
            vec![Frame::new(true, opcode, None, Payload::Owned(bytes.to_vec()))]
        };
        for frame in frames { self.transmit(frame).await?; }
        Ok(())
    }

    async fn transmit(&mut self, frame: Frame<'static>) -> Result<(), ChannelError> {
        if self.poisoned { return Err(ChannelError::Closed); }
        self.poisoned = true;
        let result = self.writer.write_frame(frame).await.map_err(ChannelError::Frame);
        self.poisoned = result.is_err();
        result
    }

    /// Starts an orderly close handshake.
    ///
    /// # Errors
    /// Returns an invalid-code, closed-channel, or transport error.
    pub async fn close(&mut self, code: u16, reason: &str) -> Result<(), ChannelError> {
        if self.ended { return Err(ChannelError::Closed); }
        if !valid_close_code(code) || reason.len() > 123 { return Err(ChannelError::Protocol); }
        self.transmit(Frame::new(true, OpCode::Close, None, Payload::Owned([code.to_be_bytes().as_slice(), reason.as_bytes()].concat()))).await
    }

    /// Starts a closing handshake without a status code or reason.
    ///
    /// # Errors
    /// Returns a closed-channel or transport error.
    pub async fn close_without_status(&mut self) -> Result<(), ChannelError> {
        if self.ended || self.writer.is_closed() { return Err(ChannelError::Closed); }
        self.transmit(Frame::close_raw(Payload::Owned(Vec::new()))).await
    }

    /// Receives one complete message. Reads canceled while waiting for data can be resumed.
    ///
    /// # Errors
    /// Returns a protocol, compression, text, size, or transport error.
    pub async fn receive(&mut self) -> Result<Message, ChannelError> {
        if self.poisoned || self.ended { return Err(ChannelError::Closed); }
        let result = self.receive_message().await;
        if let Err(error) = &result {
            self.ended = true;
            let code: u16 = match error { ChannelError::InvalidText => 1007, ChannelError::MessageTooLarge => 1009, _ => 1002 };
            if !self.writer.is_closed() && !self.poisoned {
                let _ = self.transmit(Frame::new(true, OpCode::Close, None, Payload::Owned(code.to_be_bytes().to_vec()))).await;
            }
        }
        result
    }

    async fn receive_message(&mut self) -> Result<Message, ChannelError> {
        loop {
            let frame = self.reader.read_frame(&mut |_| async { Ok::<(), std::io::Error>(()) }).await.map_err(ChannelError::Frame)?;
            if frame.is_masked() { return Err(ChannelError::Protocol); }
            let opcode = frame.opcode;
            let fin = frame.fin;
            let rsv1 = frame.rsv1();
            let payload = frame.payload.to_vec();
            match opcode {
                OpCode::Close => {
                    if rsv1 || payload.len() == 1 { return Err(ChannelError::Protocol); }
                    if payload.len() >= 2 {
                        let code = u16::from_be_bytes([payload[0], payload[1]]);
                        if !valid_close_code(code) { return Err(ChannelError::Protocol); }
                        if std::str::from_utf8(&payload[2..]).is_err() { return Err(ChannelError::InvalidText); }
                    }
                    self.ended = true;
                    if !self.writer.is_closed() { self.transmit(Frame::close_raw(Payload::Owned(payload.clone()))).await?; }
                    return Ok(Message::Close(payload));
                }
                OpCode::Ping => {
                    if rsv1 { return Err(ChannelError::Protocol); }
                    self.transmit(Frame::pong(Payload::Owned(payload))).await?;
                    continue;
                }
                OpCode::Pong => {
                    if rsv1 { return Err(ChannelError::Protocol); }
                    continue;
                }
                OpCode::Text | OpCode::Binary => {
                    if self.incoming.is_some() { return Err(ChannelError::Protocol); }
                    if rsv1 && self.channel.inflater.is_none() { return Err(ChannelError::Protocol); }
                    self.incoming = Some(Incoming { text: opcode == OpCode::Text, compressed: rsv1, bytes: Vec::new() });
                }
                OpCode::Continuation => {
                    if self.incoming.is_none() || rsv1 { return Err(ChannelError::Protocol); }
                }
            }
            let incoming = self.incoming.as_mut().expect("a data frame starts a message");
            if incoming.compressed {
                let inflater = self.channel.inflater.as_mut().expect("compression was negotiated");
                let available = self.size_limit.saturating_sub(incoming.bytes.len());
                if !inflater.add_bounded(&payload, available) || fin && !inflater.finish_bounded(available) {
                    return Err(ChannelError::Compression);
                }
                incoming.bytes.extend(inflater.take_output(inflater.output_len()));
                if incoming.bytes.len() >= self.size_limit { return Err(ChannelError::MessageTooLarge); }
            } else {
                if payload.len() >= self.size_limit.saturating_sub(incoming.bytes.len()) { return Err(ChannelError::MessageTooLarge); }
                incoming.bytes.extend_from_slice(&payload);
            }
            if fin {
                let incoming = self.incoming.take().expect("the message is present");
                if incoming.compressed && self.server_no_context_takeover { self.channel.inflater = Some(super::Inflater::new()); }
                if incoming.text {
                    return String::from_utf8(incoming.bytes).map(Message::Text).map_err(|_| ChannelError::InvalidText);
                }
                return Ok(Message::Binary(incoming.bytes));
            }
        }
    }

}

fn handshake(request: &OpenRequest) -> Result<(http::Uri, WebSocketClientHandshake), OpenError> {
    let uri: http::Uri = request.url.parse().map_err(|_| OpenError::InvalidUrl)?;
    let secure = match uri.scheme_str() { Some("ws") => false, Some("wss") => true, _ => return Err(OpenError::InvalidUrl) };
    let authority = uri.authority().ok_or(OpenError::InvalidUrl)?;
    if authority.as_str().contains('@') || request.url.contains('#') || authority.port().is_some() && authority.port_u16().is_none() {
        return Err(OpenError::InvalidUrl);
    }
    let host = authority.host().trim_start_matches('[').trim_end_matches(']');
    if request.origin != "null" {
        let origin: http::Uri = request.origin.parse().map_err(|_| OpenError::InvalidOrigin)?;
        if !matches!(origin.scheme_str(), Some("http" | "https"))
            || origin.authority().is_none_or(|authority| authority.as_str().contains('@'))
            || origin.path() != "/" || origin.query().is_some()
            || request.origin.contains('#')
        {
            return Err(OpenError::InvalidOrigin);
        }
    }
    let target = uri.path_and_query().map_or("/", |path| path.as_str());
    let authority_header = if authority.port_u16() == Some(if secure { 443 } else { 80 }) { authority.host() } else { authority.as_str() };
    let encoding = if secure || super::is_loopback(host) { "gzip, deflate, br, zstd" } else { "gzip, deflate" };
    let mut handshake = WebSocketClientHandshake::new(authority_header, target)
        .origin(&request.origin).accept_encoding(encoding)
        .header("Pragma", "no-cache").header("Cache-Control", "no-cache")
        .header("User-Agent", &request.user_agent);
    if let Some(language) = &request.accept_language { handshake = handshake.accept_language(language); }
    for (name, value) in &request.headers { handshake = handshake.header(name, value); }
    for protocol in &request.subprotocols { handshake = handshake.subprotocol(protocol); }
    Ok((uri, handshake))
}

/// Opens an HTTP/1.1 WebSocket over SOCKS. Dropping the future closes an in-progress tunnel.
///
/// # Errors
/// Returns the URL, relay, certificate, TLS, or opening-handshake failure.
pub async fn open<D: RelayDialer>(
    relay: &SocksConnector<D>, tls: &BrowserTls, request: &OpenRequest,
) -> Result<(LiveChannel<impl AsyncRead + AsyncWrite + Unpin + use<D>>, WebSocketHandshakeOutcome), OpenError> {
    let (uri, handshake) = handshake(request)?;
    let secure = uri.scheme_str() == Some("wss");
    let authority = uri.authority().ok_or(OpenError::InvalidUrl)?;
    let host = authority.host().trim_start_matches('[').trim_end_matches(']');
    let port = authority.port_u16().unwrap_or(if secure { 443 } else { 80 });
    let destination = Destination::new(host, port).map_err(|_| OpenError::InvalidUrl)?;
    let handshake = handshake.extension_offer("permessage-deflate; client_max_window_bits")
        .prepare().map_err(OpenError::Handshake)?;
    let tunnel = relay.connect(&destination).await.map_err(OpenError::Proxy)?;
    let stream = if secure {
        Transport(TransportKind::Secure(tls.connect(tunnel, host, &[NextProto::Http11]).await.map_err(OpenError::Tls)?))
    } else {
        Transport(TransportKind::Plain(tunnel))
    };
    establish(stream, handshake, MAX_MESSAGE).await
}

/// Upgrades a stream already connected to the requested authority. The caller
/// must authenticate TLS for wss before calling. Does not offer compression.
/// Data messages in either direction may contain up to `max_payload` bytes,
/// subject to the channel's hard ceiling of 64 MiB minus one byte.
///
/// # Errors
/// Returns the URL, origin or handshake failure.
pub async fn upgrade<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S, request: &OpenRequest, max_payload: usize,
) -> Result<(LiveChannel<S>, WebSocketHandshakeOutcome), OpenError> {
    let (_, handshake) = handshake(request)?;
    let prepared = handshake.prepare().map_err(OpenError::Handshake)?;
    establish(stream, prepared, max_payload.saturating_add(1).min(MAX_MESSAGE)).await
}

async fn establish<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S, handshake: WebSocketClientRequest, size_limit: usize,
) -> Result<(LiveChannel<S>, WebSocketHandshakeOutcome), OpenError> {
    let (connection, outcome) = handshake.connect_raw(stream).await.map_err(OpenError::Handshake)?;
    let extensions = outcome.extensions();
    let deflate = if extensions.is_empty() { None } else { Some(validated_deflate(extensions)?) };
    let server_no_context_takeover = extensions.split(';').any(|parameter| parameter.trim() == "server_no_context_takeover");
    let (mut reader, writer) = connection.split();
    // Control frames may carry 125 bytes even with a smaller data-message budget.
    reader.set_max_message_size(size_limit.max(126));
    reader.set_allow_rsv1(deflate.is_some());
    reader.set_auto_close(false);
    reader.set_auto_pong(false);
    Ok((LiveChannel { reader, writer, size_limit, channel: Channel::new(deflate), incoming: None, server_no_context_takeover, poisoned: false, ended: false }, outcome))
}

fn validated_deflate(extensions: &str) -> Result<super::DeflateParams, OpenError> {
    let params = deflate_params(extensions).ok_or(OpenError::UnsupportedExtension)?;
    let mut seen = Vec::new();
    for parameter in extensions.split(';').skip(1) {
        let parameter = parameter.trim();
        let name = parameter.split('=').next().unwrap_or("").trim();
        if seen.contains(&name) { return Err(OpenError::UnsupportedExtension); }
        seen.push(name);
        match name {
            "client_no_context_takeover" | "server_no_context_takeover" if parameter == name => {},
            "client_max_window_bits" if (8..=15).contains(&params.client_max_window_bits) && parameter.contains('=') => {},
            _ => return Err(OpenError::UnsupportedExtension),
        }
    }
    Ok(params)
}

fn valid_close_code(code: u16) -> bool {
    matches!(code, 1000..=1003 | 1007..=1013 | 3000..=4999)
}
