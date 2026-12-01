use std::error::Error as StdError;
use std::fmt::{self, Write as _};
use std::io;
use std::pin::pin;

use base64::Engine as _;
use bytes::Bytes;
use fastwebsockets::{
    after_handshake_split, FragmentCollectorRead, Role, WebSocketRead, WebSocketWrite,
};
use futures_lite::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, Chain, Cursor, ReadHalf, WriteHalf,
};
use futures_util::future::{select, Either};
use h12tiny_core::io::{FuturesIo, HyperIo};
use http::header::{CONNECTION, HOST, UPGRADE};
use http::{HeaderName, HeaderValue, StatusCode, Uri};
use http_body_util::Empty;

use crate::{websocket_accept, WebSocketConnection};

const MAX_RESPONSE_HEAD: usize = 256 * 1024;

/// A client-role RFC 6455 opening handshake that did not produce a connection.
#[derive(Debug)]
pub enum WebSocketConnectError {
    /// The URI's scheme is not `ws` or `wss`.
    Scheme,
    /// The URI has no authority to send as `Host`.
    MissingAuthority,
    /// The URI or a generated header is not valid HTTP.
    Request(http::Error),
    /// A caller-supplied request field cannot be written as an HTTP/1 header.
    Field(&'static str),
    /// The operating system could not supply a random `Sec-WebSocket-Key`.
    Key(getrandom::Error),
    /// The HTTP/1.1 exchange or the upgrade failed.
    Http(hyper::Error),
    /// The peer answered with a status other than `101 Switching Protocols`.
    Status(StatusCode),
    /// The `101` response lacks `Upgrade: websocket` or `Connection: Upgrade`.
    UpgradeHeaders,
    /// `Sec-WebSocket-Accept` is absent or does not match the sent key.
    Accept,
    /// The response head is not valid HTTP/1.
    InvalidResponse,
    /// The peer closed the connection before sending any response bytes.
    EmptyResponse,
    /// The connection was reset during the opening handshake.
    ConnectionReset,
    /// The peer closed the connection inside the response head.
    ConnectionClosed,
    /// The stream failed during the opening handshake.
    Io(io::Error),
    /// The selected subprotocol was absent, repeated, or not requested.
    Subprotocol,
    /// The accepted extensions are not a valid selection from the offer.
    Extensions,
}

impl fmt::Display for WebSocketConnectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scheme => formatter.write_str("WebSocket URIs use the ws or wss scheme"),
            Self::MissingAuthority => formatter.write_str("WebSocket URIs require an authority"),
            Self::Request(error) => write!(formatter, "invalid WebSocket request: {error}"),
            Self::Field(field) => write!(formatter, "invalid WebSocket request field: {field}"),
            Self::Key(error) => write!(formatter, "no randomness for Sec-WebSocket-Key: {error}"),
            Self::Http(error) => write!(formatter, "WebSocket handshake failed: {error}"),
            Self::Status(status) => write!(formatter, "WebSocket handshake answered {status}"),
            Self::UpgradeHeaders => formatter
                .write_str("WebSocket handshake response lacks Upgrade: websocket and Connection: Upgrade"),
            Self::Accept => formatter.write_str("Sec-WebSocket-Accept does not match the sent key"),
            Self::InvalidResponse => formatter.write_str("WebSocket handshake response is not valid HTTP/1"),
            Self::EmptyResponse => formatter.write_str("WebSocket handshake received no response"),
            Self::ConnectionReset => formatter.write_str("WebSocket handshake connection was reset"),
            Self::ConnectionClosed => formatter.write_str("WebSocket handshake connection closed inside the response head"),
            Self::Io(error) => write!(formatter, "WebSocket handshake I/O failed: {error}"),
            Self::Subprotocol => formatter.write_str("WebSocket handshake selected a subprotocol that was not requested"),
            Self::Extensions => formatter.write_str("WebSocket handshake accepted an extension that was not offered"),
        }
    }
}

impl StdError for WebSocketConnectError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Request(error) => Some(error),
            Self::Key(error) => Some(error),
            Self::Http(error) => Some(error),
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

/// The request fields a client WebSocket opening handshake writes.
///
/// The fixed fields keep the HTTP/1 request line followed by `Host` and
/// `Connection`, the caller's headers, the WebSocket upgrade headers, and the
/// optional `Sec-WebSocket-Protocol` and `Sec-WebSocket-Extensions` offers.
#[derive(Clone, Debug, Default)]
pub struct WebSocketClientHandshake {
    authority: String,
    target: String,
    origin: Option<String>,
    user_agent: Option<String>,
    accept_encoding: Option<String>,
    accept_language: Option<String>,
    subprotocols: Vec<String>,
    headers: Vec<(String, String)>,
    extension_offer: Option<String>,
}

impl WebSocketClientHandshake {
    /// Creates a handshake for `GET target HTTP/1.1` to `authority`.
    pub fn new(authority: impl Into<String>, target: impl Into<String>) -> Self {
        WebSocketClientHandshake {
            authority: authority.into(),
            target: target.into(),
            ..WebSocketClientHandshake::default()
        }
    }

    /// Sets the `Origin` header.
    pub fn origin(mut self, origin: impl Into<String>) -> Self {
        self.origin = Some(origin.into());
        self
    }

    /// Sets the `User-Agent` header.
    pub fn user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = Some(user_agent.into());
        self
    }

    /// Sets the `Accept-Encoding` header.
    pub fn accept_encoding(mut self, accept_encoding: impl Into<String>) -> Self {
        self.accept_encoding = Some(accept_encoding.into());
        self
    }

    /// Sets the `Accept-Language` header.
    pub fn accept_language(mut self, accept_language: impl Into<String>) -> Self {
        self.accept_language = Some(accept_language.into());
        self
    }

    /// Appends a requested subprotocol, in wire order.
    pub fn subprotocol(mut self, subprotocol: impl Into<String>) -> Self {
        self.subprotocols.push(subprotocol.into());
        self
    }

    /// Appends a caller header, preserving its order and duplicates.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Sets the `Sec-WebSocket-Extensions` offer.
    pub fn extension_offer(mut self, extension_offer: impl Into<String>) -> Self {
        self.extension_offer = Some(extension_offer.into());
        self
    }

    /// Builds the exact opening head and the state needed to validate its response.
    ///
    /// # Errors
    ///
    /// Returns [`WebSocketConnectError::Field`] when a request field cannot be
    /// written as an HTTP/1 header, and [`WebSocketConnectError::Key`] when the
    /// operating system cannot supply the random `Sec-WebSocket-Key`.
    pub fn prepare(self) -> Result<WebSocketClientRequest, WebSocketConnectError> {
        if self.authority.is_empty()
            || self.authority.bytes().any(|byte| byte <= b' ' || byte == 0x7f || byte == b'/' || byte == b'@')
        {
            return Err(WebSocketConnectError::Field("authority"));
        }
        if !self.target.starts_with('/') || self.target.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
            return Err(WebSocketConnectError::Field("request target"));
        }
        validate_header_value(self.origin.as_deref(), "Origin")?;
        validate_header_value(self.user_agent.as_deref(), "User-Agent")?;
        validate_header_value(self.accept_encoding.as_deref(), "Accept-Encoding")?;
        validate_header_value(self.accept_language.as_deref(), "Accept-Language")?;
        validate_header_value(self.extension_offer.as_deref(), "Sec-WebSocket-Extensions")?;
        for (name, value) in &self.headers {
            if HeaderName::from_bytes(name.as_bytes()).is_err() || HeaderValue::from_str(value).is_err() {
                return Err(WebSocketConnectError::Field("caller header"));
            }
        }
        for subprotocol in &self.subprotocols {
            if !is_token(subprotocol) {
                return Err(WebSocketConnectError::Field("Sec-WebSocket-Protocol"));
            }
        }
        let mut nonce = [0_u8; 16];
        getrandom::fill(&mut nonce).map_err(WebSocketConnectError::Key)?;
        let key = base64::engine::general_purpose::STANDARD.encode(nonce);
        let accept = websocket_accept(&key);
        let offered_extensions = match &self.extension_offer {
            Some(offer) => parse_extension_names(offer).ok_or(WebSocketConnectError::Field("Sec-WebSocket-Extensions"))?,
            None => Vec::new(),
        };
        let head = self.head(&key);
        Ok(WebSocketClientRequest {
            head,
            key,
            accept,
            subprotocols: self.subprotocols,
            offered_extensions,
        })
    }

    fn head(&self, key: &str) -> Vec<u8> {
        let mut head = String::new();
        let _ = write!(head, "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\n", self.target, self.authority);
        for (name, value) in &self.headers {
            let _ = write!(head, "{name}: {value}\r\n");
        }
        head.push_str("Upgrade: websocket\r\n");
        if let Some(origin) = &self.origin {
            let _ = write!(head, "Origin: {origin}\r\n");
        }
        head.push_str("Sec-WebSocket-Version: 13\r\n");
        if let Some(user_agent) = &self.user_agent {
            let _ = write!(head, "User-Agent: {user_agent}\r\n");
        }
        if let Some(accept_encoding) = &self.accept_encoding {
            let _ = write!(head, "Accept-Encoding: {accept_encoding}\r\n");
        }
        if let Some(accept_language) = &self.accept_language {
            let _ = write!(head, "Accept-Language: {accept_language}\r\n");
        }
        let _ = write!(head, "Sec-WebSocket-Key: {key}\r\n");
        if let Some(extension_offer) = &self.extension_offer {
            let _ = write!(head, "Sec-WebSocket-Extensions: {extension_offer}\r\n");
        }
        if !self.subprotocols.is_empty() {
            let _ = write!(head, "Sec-WebSocket-Protocol: {}\r\n", self.subprotocols.join(", "));
        }
        head.push_str("\r\n");
        head.into_bytes()
    }
}

/// The exact opening head and the key whose response it will accept.
#[derive(Clone, Debug)]
pub struct WebSocketClientRequest {
    head: Vec<u8>,
    key: String,
    accept: String,
    subprotocols: Vec<String>,
    offered_extensions: Vec<String>,
}

impl WebSocketClientRequest {
    /// Returns the request head, including its header block terminator.
    pub fn head(&self) -> &[u8] {
        &self.head
    }

    /// Returns the base64 `Sec-WebSocket-Key` written in the head.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Returns the `Sec-WebSocket-Accept` value the response must carry.
    pub fn accept(&self) -> &str {
        &self.accept
    }

    /// Writes the head, validates the `101` response, and returns the framed
    /// client connection with the negotiated subprotocol and extensions.
    ///
    /// The caller owns dialing, TLS for `wss`, and any deadline: drop the future
    /// to abandon the handshake. Bytes the peer sent after the response head
    /// remain available from the returned connection. This method has no
    /// `Send` bound, so a local executor may drive a non-`Send` stream.
    ///
    /// # Errors
    ///
    /// Returns [`WebSocketConnectError::Status`] for a non-`101` response,
    /// [`WebSocketConnectError::UpgradeHeaders`] or
    /// [`WebSocketConnectError::Accept`] for a `101` response that does not
    /// confirm this request, [`WebSocketConnectError::Subprotocol`] or
    /// [`WebSocketConnectError::Extensions`] for a selection outside the offer,
    /// and the response or I/O variants for a head that cannot be read.
    pub async fn connect<T>(
        self,
        io: T,
    ) -> Result<(WebSocketClientConnection<T>, WebSocketHandshakeOutcome), WebSocketConnectError>
    where
        T: AsyncRead + AsyncWrite + Unpin,
    {
        let (connection, outcome) = self.connect_raw(io).await?;
        Ok((WebSocketClientConnection { reader: FragmentCollectorRead::new(connection.reader), writer: connection.writer }, outcome))
    }

    /// Opens a connection whose reader yields individual frames for extension processing.
    /// Bytes buffered after the response head are retained in the reader.
    ///
    /// # Errors
    /// Returns the same opening errors as [`Self::connect`].
    pub async fn connect_raw<T>(
        self,
        mut io: T,
    ) -> Result<(WebSocketClientRawConnection<T>, WebSocketHandshakeOutcome), WebSocketConnectError>
    where
        T: AsyncRead + AsyncWrite + Unpin,
    {
        io.write_all(&self.head).await.map_err(io_failure)?;
        io.flush().await.map_err(io_failure)?;
        let mut received = Vec::with_capacity(1024);
        let mut chunk = [0_u8; 4096];
        let response_head_len = loop {
            if let Some(position) = find_head_end(&received) {
                break position + 4;
            }
            if received.len() > MAX_RESPONSE_HEAD {
                return Err(WebSocketConnectError::InvalidResponse);
            }
            match io.read(&mut chunk).await {
                Ok(0) => {
                    return Err(if received.is_empty() {
                        WebSocketConnectError::EmptyResponse
                    } else {
                        WebSocketConnectError::ConnectionClosed
                    });
                }
                Ok(size) => received.extend_from_slice(&chunk[..size]),
                Err(error) => return Err(io_failure(error)),
            }
        };
        let response = parse_response(&received[..response_head_len]).ok_or(WebSocketConnectError::InvalidResponse)?;
        let (subprotocol, extensions) = validate_response(
            &response,
            &self.accept,
            &self.subprotocols,
            &self.offered_extensions,
        )?;
        let leftover = received[response_head_len..].to_vec();
        let (read, write) = futures_lite::io::split(io);
        let (reader, writer) = after_handshake_split(Cursor::new(leftover).chain(read), write, Role::Client);
        Ok((
            WebSocketClientRawConnection { reader, writer },
            WebSocketHandshakeOutcome { subprotocol, extensions, response_head_len },
        ))
    }
}

/// The frame reader of a raw client connection, including bytes buffered during the handshake.
pub type WebSocketClientFrameReader<T> = WebSocketRead<Chain<Cursor<Vec<u8>>, ReadHalf<T>>>;

/// A client connection exposing frames for caller-owned extension processing.
pub struct WebSocketClientRawConnection<T>
where
    T: AsyncRead + AsyncWrite,
{
    reader: WebSocketClientFrameReader<T>,
    writer: WebSocketClientWriter<T>,
}

impl<T> WebSocketClientRawConnection<T>
where
    T: AsyncRead + AsyncWrite,
{
    /// Splits the raw connection into its reader and writer.
    pub fn split(self) -> (WebSocketClientFrameReader<T>, WebSocketClientWriter<T>) {
        (self.reader, self.writer)
    }
}

impl<T> fmt::Debug for WebSocketClientRawConnection<T>
where
    T: AsyncRead + AsyncWrite,
{
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("WebSocketClientRawConnection").finish_non_exhaustive()
    }
}

/// The reader half of a client connection opened by [`WebSocketClientRequest::connect`].
pub type WebSocketClientReader<T> = FragmentCollectorRead<Chain<Cursor<Vec<u8>>, ReadHalf<T>>>;

/// The writer half of a client connection opened by [`WebSocketClientRequest::connect`].
pub type WebSocketClientWriter<T> = WebSocketWrite<WriteHalf<T>>;

/// A framed client connection opened by [`WebSocketClientRequest::connect`].
pub struct WebSocketClientConnection<T>
where
    T: AsyncRead + AsyncWrite,
{
    reader: WebSocketClientReader<T>,
    writer: WebSocketClientWriter<T>,
}

impl<T> WebSocketClientConnection<T>
where
    T: AsyncRead + AsyncWrite,
{
    /// Splits the connection into independently owned reader and writer halves.
    pub fn split(self) -> (WebSocketClientReader<T>, WebSocketClientWriter<T>) {
        (self.reader, self.writer)
    }
}

impl<T> fmt::Debug for WebSocketClientConnection<T>
where
    T: AsyncRead + AsyncWrite,
{
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("WebSocketClientConnection").finish_non_exhaustive()
    }
}

/// The response properties a client WebSocket opening handshake validated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSocketHandshakeOutcome {
    subprotocol: Option<String>,
    extensions: String,
    response_head_len: usize,
}

impl WebSocketHandshakeOutcome {
    /// Returns the subprotocol the peer selected, if any.
    pub fn subprotocol(&self) -> Option<&str> {
        self.subprotocol.as_deref()
    }

    /// Returns the accepted `Sec-WebSocket-Extensions` values joined in wire order.
    pub fn extensions(&self) -> &str {
        &self.extensions
    }

    /// Returns the number of response bytes that formed the HTTP head.
    pub fn response_head_len(&self) -> usize {
        self.response_head_len
    }
}

/// Run a generic client opening handshake over an established stream.
///
/// This is [`WebSocketClientHandshake::prepare`] followed by
/// [`WebSocketClientRequest::connect`] for callers that do not need the key or
/// head. See [`WebSocketClientRequest::connect`] for the stream and error
/// contract.
///
/// # Errors
///
/// Returns the same errors as [`WebSocketClientHandshake::prepare`] and
/// [`WebSocketClientRequest::connect`].
pub async fn connect_websocket_with<T>(
    io: T,
    handshake: WebSocketClientHandshake,
) -> Result<(WebSocketClientConnection<T>, WebSocketHandshakeOutcome), WebSocketConnectError>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    handshake.prepare()?.connect(io).await
}

/// Run the client side of an RFC 6455 opening handshake over an established
/// stream and return a framed client-role connection.
///
/// The caller owns dialing, TLS for `wss`, and any deadline: drop the future
/// to abandon the handshake. `uri` supplies the request target and the `Host`
/// header; no `Origin`, subprotocol, or extension is offered. Every frame the
/// returned writer emits is masked, and the reader collects fragmented
/// messages up to the parser's default message limit.
pub async fn connect_websocket<T>(
    io: T,
    uri: &Uri,
) -> Result<WebSocketConnection, WebSocketConnectError>
where
    T: futures_lite::io::AsyncRead + futures_lite::io::AsyncWrite + Unpin + Send + 'static,
{
    if !matches!(uri.scheme_str(), Some("ws" | "wss")) {
        return Err(WebSocketConnectError::Scheme);
    }
    let authority = uri
        .authority()
        .ok_or(WebSocketConnectError::MissingAuthority)?;
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce).map_err(WebSocketConnectError::Key)?;
    let key = base64::engine::general_purpose::STANDARD.encode(nonce);
    let target = uri.path_and_query().map_or("/", |target| target.as_str());
    let request = http::Request::get(target)
        .header(HOST, authority.as_str())
        .header(CONNECTION, "Upgrade")
        .header(UPGRADE, "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", &key)
        .body(Empty::<Bytes>::new())
        .map_err(WebSocketConnectError::Request)?;

    let (mut sender, connection) = hyper::client::conn::http1::handshake(FuturesIo::new(io))
        .await
        .map_err(WebSocketConnectError::Http)?;
    let mut connection = pin!(connection.with_upgrades());
    let send = pin!(sender.send_request(request));
    let (response, connection_finished) = match select(send, connection.as_mut()).await {
        Either::Left((response, _)) => (response, false),
        Either::Right((Ok(()), send)) => (send.await, true),
        Either::Right((Err(error), _)) => return Err(WebSocketConnectError::Http(error)),
    };
    let mut response = response.map_err(WebSocketConnectError::Http)?;
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Err(WebSocketConnectError::Status(response.status()));
    }
    let headers = response.headers();
    if !has_token(headers, UPGRADE, "websocket") || !has_token(headers, CONNECTION, "upgrade") {
        return Err(WebSocketConnectError::UpgradeHeaders);
    }
    let expected = websocket_accept(&key);
    if headers
        .get("sec-websocket-accept")
        .is_none_or(|accept| accept.as_bytes() != expected.as_bytes())
    {
        return Err(WebSocketConnectError::Accept);
    }
    let on_upgrade = hyper::upgrade::on(&mut response);
    if !connection_finished {
        connection.await.map_err(WebSocketConnectError::Http)?;
    }
    let upgraded = on_upgrade.await.map_err(WebSocketConnectError::Http)?;
    let (read, write) = futures_lite::io::split(HyperIo::new(upgraded));
    let (reader, writer) = after_handshake_split(read, write, Role::Client);
    Ok(WebSocketConnection {
        reader: FragmentCollectorRead::new(reader),
        writer,
    })
}

fn has_token(headers: &http::HeaderMap, name: http::header::HeaderName, expected: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|token| token.trim().eq_ignore_ascii_case(expected))
}

fn validate_header_value(value: Option<&str>, field: &'static str) -> Result<(), WebSocketConnectError> {
    match value {
        Some(value) if HeaderValue::from_str(value).is_err() => Err(WebSocketConnectError::Field(field)),
        _ => Ok(()),
    }
}

fn is_token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

fn io_failure(error: io::Error) -> WebSocketConnectError {
    match error.kind() {
        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe => {
            WebSocketConnectError::ConnectionReset
        }
        _ => WebSocketConnectError::Io(error),
    }
}

fn find_head_end(data: &[u8]) -> Option<usize> {
    data.windows(4).position(|window| window == b"\r\n\r\n")
}

struct ClientResponse {
    status: u16,
    headers: Vec<(String, String)>,
}

impl ClientResponse {
    fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers.iter().filter(move |(header, _)| header == name).map(|(_, value)| value.as_str())
    }

    fn single<'a>(&'a self, name: &'a str) -> Result<&'a str, ()> {
        let mut values = self.values(name);
        let Some(value) = values.next() else { return Err(()) };
        if values.next().is_some() {
            return Err(());
        }
        Ok(value)
    }

    fn has_token(&self, name: &str, token: &str) -> bool {
        self.values(name).flat_map(|value| value.split(',')).any(|value| value.trim().eq_ignore_ascii_case(token))
    }
}

fn parse_response(data: &[u8]) -> Option<ClientResponse> {
    let position = find_head_end(data)?;
    let mut lines = data[..position].split(|byte| *byte == b'\n').map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    let status_line = lines.next()?;
    let status_text = String::from_utf8_lossy(status_line);
    let mut parts = status_text.split_whitespace();
    if !parts.next()?.starts_with("HTTP/") {
        return None;
    }
    let status = parts.next()?.parse::<u16>().ok()?;
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        if line.starts_with(b" ") || line.starts_with(b"\t") {
            if let Some((_, value)) = headers.last_mut() {
                value.push(' ');
                value.push_str(String::from_utf8_lossy(line).trim());
            }
            continue;
        }
        if line.is_empty() {
            continue;
        }
        let colon = line.iter().position(|byte| *byte == b':')?;
        let name = String::from_utf8_lossy(&line[..colon]).trim().to_ascii_lowercase();
        let value = String::from_utf8_lossy(&line[colon + 1..]).trim().to_owned();
        headers.push((name, value));
    }
    Some(ClientResponse { status, headers })
}

type Extension = (String, Vec<(String, Option<String>)>);

fn parse_extension_header(value: &str) -> Option<Vec<Extension>> {
    let bytes = value.as_bytes();
    let mut position = 0;
    let mut extensions = Vec::new();
    loop {
        while position < bytes.len() && matches!(bytes[position], b' ' | b'\t') {
            position += 1;
        }
        if position == bytes.len() {
            break;
        }
        let start = position;
        while position < bytes.len() && (bytes[position].is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&bytes[position])) {
            position += 1;
        }
        if position == start {
            return None;
        }
        let name = String::from_utf8_lossy(&bytes[start..position]).into_owned();
        let mut parameters = Vec::new();
        loop {
            while position < bytes.len() && matches!(bytes[position], b' ' | b'\t') {
                position += 1;
            }
            if position == bytes.len() || bytes[position] != b';' {
                break;
            }
            position += 1;
            while position < bytes.len() && matches!(bytes[position], b' ' | b'\t') {
                position += 1;
            }
            let start = position;
            while position < bytes.len() && (bytes[position].is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&bytes[position])) {
                position += 1;
            }
            if position == start {
                return None;
            }
            let parameter = String::from_utf8_lossy(&bytes[start..position]).into_owned();
            while position < bytes.len() && matches!(bytes[position], b' ' | b'\t') {
                position += 1;
            }
            let mut parsed_value = None;
            if position < bytes.len() && bytes[position] == b'=' {
                position += 1;
                while position < bytes.len() && matches!(bytes[position], b' ' | b'\t') {
                    position += 1;
                }
                let quoted = position < bytes.len() && bytes[position] == b'"';
                if quoted {
                    position += 1;
                    let mut out = Vec::new();
                    loop {
                        match *bytes.get(position)? {
                            b'"' => {
                                position += 1;
                                break;
                            }
                            b'\\' => {
                                out.push(*bytes.get(position + 1)?);
                                position += 2;
                            }
                            byte => {
                                out.push(byte);
                                position += 1;
                            }
                        }
                    }
                    parsed_value = Some(String::from_utf8_lossy(&out).into_owned());
                } else {
                    let start = position;
                    while position < bytes.len() && !matches!(bytes[position], b' ' | b'\t' | b';' | b',') {
                        position += 1;
                    }
                    parsed_value = Some(String::from_utf8_lossy(&bytes[start..position]).into_owned());
                }
            }
            parameters.push((parameter, parsed_value));
        }
        extensions.push((name, parameters));
        while position < bytes.len() && matches!(bytes[position], b' ' | b'\t') {
            position += 1;
        }
        if position < bytes.len() && bytes[position] == b',' {
            position += 1;
            continue;
        }
        break;
    }
    Some(extensions)
}

fn parse_extension_names(offer: &str) -> Option<Vec<String>> {
    Some(parse_extension_header(offer)?.into_iter().map(|(name, _)| name).collect())
}

fn window_bits(value: &str) -> Option<u8> {
    let bits = value.parse::<u8>().ok()?;
    (8..=15).contains(&bits).then_some(bits)
}

fn validate_extensions(response: &ClientResponse, offered: &[String]) -> Result<String, WebSocketConnectError> {
    let values = response.values("sec-websocket-extensions").collect::<Vec<_>>();
    if values.is_empty() {
        return Ok(String::new());
    }
    let mut seen = false;
    for value in &values {
        let extensions = parse_extension_header(value).ok_or(WebSocketConnectError::Extensions)?;
        if extensions.is_empty() {
            return Err(WebSocketConnectError::Extensions);
        }
        for (name, parameters) in extensions {
            if !offered.iter().any(|offer| offer == &name) || seen {
                return Err(WebSocketConnectError::Extensions);
            }
            seen = true;
            let mut server_no_context = false;
            let mut client_no_context = false;
            let mut server_bits = false;
            let mut client_bits = false;
            for (parameter, value) in parameters {
                match parameter.as_str() {
                    "server_no_context_takeover" => {
                        if server_no_context || value.is_some() {
                            return Err(WebSocketConnectError::Extensions);
                        }
                        server_no_context = true;
                    }
                    "client_no_context_takeover" => {
                        if client_no_context || value.is_some() {
                            return Err(WebSocketConnectError::Extensions);
                        }
                        client_no_context = true;
                    }
                    "server_max_window_bits" => {
                        if server_bits || value.as_deref().and_then(window_bits).is_none() {
                            return Err(WebSocketConnectError::Extensions);
                        }
                        server_bits = true;
                    }
                    "client_max_window_bits" => {
                        if client_bits || value.as_deref().and_then(window_bits).is_none() {
                            return Err(WebSocketConnectError::Extensions);
                        }
                        client_bits = true;
                    }
                    _ => return Err(WebSocketConnectError::Extensions),
                }
            }
        }
    }
    Ok(values.join(", "))
}

fn validate_response(
    response: &ClientResponse,
    accept: &str,
    requested: &[String],
    offered_extensions: &[String],
) -> Result<(Option<String>, String), WebSocketConnectError> {
    if response.status != 101 {
        let status = StatusCode::from_u16(response.status).map_err(|_| WebSocketConnectError::InvalidResponse)?;
        return Err(WebSocketConnectError::Status(status));
    }
    let upgrade = response.single("upgrade").map_err(|()| WebSocketConnectError::UpgradeHeaders)?;
    if !upgrade.eq_ignore_ascii_case("websocket") {
        return Err(WebSocketConnectError::UpgradeHeaders);
    }
    let received = response.single("sec-websocket-accept").map_err(|()| WebSocketConnectError::Accept)?;
    if received != accept {
        return Err(WebSocketConnectError::Accept);
    }
    if !response.has_token("connection", "upgrade") {
        return Err(WebSocketConnectError::UpgradeHeaders);
    }
    let subprotocol = match response.values("sec-websocket-protocol").collect::<Vec<_>>().as_slice() {
        [] => {
            if !requested.is_empty() {
                return Err(WebSocketConnectError::Subprotocol);
            }
            None
        }
        [value] => {
            if !requested.iter().any(|requested| requested == value) {
                return Err(WebSocketConnectError::Subprotocol);
            }
            Some((*value).to_owned())
        }
        _ => return Err(WebSocketConnectError::Subprotocol),
    };
    let extensions = validate_extensions(response, offered_extensions)?;
    Ok((subprotocol, extensions))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::task::{Context, Poll};

    use futures_lite::io::{AsyncRead, AsyncWrite};

    use super::*;

    type BuildResponse = dyn Fn(&[u8]) -> Vec<u8>;

    struct Script {
        written: Rc<RefCell<Vec<u8>>>,
        response: Rc<RefCell<Option<Vec<u8>>>>,
        build: Option<Box<BuildResponse>>,
        failure: Option<io::ErrorKind>,
        position: usize,
    }

    impl Script {
        fn new(build: impl Fn(&[u8]) -> Vec<u8> + 'static) -> (Self, Rc<RefCell<Vec<u8>>>) {
            let written = Rc::new(RefCell::new(Vec::new()));
            (
                Script {
                    written: Rc::clone(&written),
                    response: Rc::new(RefCell::new(None)),
                    build: Some(Box::new(build)),
                    failure: None,
                    position: 0,
                },
                written,
            )
        }
    }

    impl AsyncRead for Script {
        fn poll_read(self: std::pin::Pin<&mut Self>, _cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
            let this = self.get_mut();
            if this.response.borrow().is_none() {
                let response = (this.build.as_ref().unwrap())(&this.written.borrow());
                *this.response.borrow_mut() = Some(response);
            }
            let response = this.response.borrow();
            let response = response.as_ref().unwrap();
            if this.position < response.len() {
                let size = buf.len().min(response.len() - this.position);
                buf[..size].copy_from_slice(&response[this.position..this.position + size]);
                this.position += size;
                return Poll::Ready(Ok(size));
            }
            match this.failure {
                Some(kind) => Poll::Ready(Err(io::Error::from(kind))),
                None => Poll::Ready(Ok(0)),
            }
        }
    }

    impl AsyncWrite for Script {
        fn poll_write(self: std::pin::Pin<&mut Self>, _cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
            self.written.borrow_mut().extend_from_slice(buf);
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: std::pin::Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_close(self: std::pin::Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    fn base(accept: &str) -> String {
        format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n")
    }

    fn with_headers(accept: &str, headers: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n{headers}\r\n"
        )
        .into_bytes()
    }

    fn error_for(
        handshake: WebSocketClientHandshake,
        build: impl Fn(&str) -> Vec<u8> + 'static,
        failure: Option<io::ErrorKind>,
    ) -> WebSocketConnectError {
        let prepared = handshake.prepare().unwrap();
        let accept = prepared.accept().to_owned();
        let (mut script, _) = Script::new(move |_| build(&accept));
        script.failure = failure;
        futures_lite::future::block_on(prepared.connect(script)).err().unwrap()
    }

    #[test]
    fn raw_connection_retains_post_handshake_extension_frames() {
        let prepared = WebSocketClientHandshake::new("example.test", "/")
            .extension_offer("permessage-deflate; client_max_window_bits").prepare().unwrap();
        let accept = prepared.accept().to_owned();
        let (script, _) = Script::new(move |_| {
            let mut bytes = with_headers(&accept, "Sec-WebSocket-Extensions: permessage-deflate\r\n");
            bytes.extend_from_slice(b"\xc1\x02\x01\x02\x82\x81\x01\x02\x03\x04\x79");
            bytes
        });
        let (connection, outcome) = futures_lite::future::block_on(prepared.connect_raw(script)).unwrap();
        assert_eq!(outcome.extensions(), "permessage-deflate");
        let (mut reader, _) = connection.split();
        reader.set_allow_rsv1(true);
        let frame = futures_lite::future::block_on(reader.read_frame(&mut |_| async { Ok::<(), io::Error>(()) })).unwrap();
        assert!(frame.rsv1());
        assert_eq!(frame.opcode, fastwebsockets::OpCode::Text);
        assert_eq!(&*frame.payload, &[1, 2]);
        assert!(!frame.is_masked());
        let frame = futures_lite::future::block_on(reader.read_frame(&mut |_| async { Ok::<(), io::Error>(()) })).unwrap();
        assert!(frame.is_masked());
    }

    #[test]
    fn the_opening_head_carries_every_request_field_in_wire_order() {
        let prepared = WebSocketClientHandshake::new("anchor.test:8080", "/chat?room=1")
            .origin("http://origin.test")
            .user_agent("Agent/1.0")
            .accept_encoding("gzip, deflate")
            .accept_language("en-US,en;q=0.9")
            .subprotocol("chat")
            .subprotocol("superchat")
            .header("Pragma", "no-cache")
            .header("Cache-Control", "no-cache")
            .header("X-Test", "one")
            .header("X-Test", "two")
            .extension_offer("permessage-deflate; client_max_window_bits")
            .prepare()
            .unwrap();
        let key = prepared.key().to_owned();
        let accept = prepared.accept().to_owned();
        let head = String::from_utf8(prepared.head().to_vec()).unwrap();
        assert_eq!(
            head,
            format!(
                "GET /chat?room=1 HTTP/1.1\r\nHost: anchor.test:8080\r\nConnection: Upgrade\r\nPragma: no-cache\r\nCache-Control: no-cache\r\nX-Test: one\r\nX-Test: two\r\nUpgrade: websocket\r\nOrigin: http://origin.test\r\nSec-WebSocket-Version: 13\r\nUser-Agent: Agent/1.0\r\nAccept-Encoding: gzip, deflate\r\nAccept-Language: en-US,en;q=0.9\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\nSec-WebSocket-Protocol: chat, superchat\r\n\r\n"
            )
        );
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(&key).unwrap().len(), 16);

        let response_head = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: superchat\r\nSec-WebSocket-Extensions: permessage-deflate; server_no_context_takeover\r\n\r\n"
        );
        let head_len = response_head.len();
        let (script, written) = Script::new(move |_| {
            let mut bytes = response_head.clone().into_bytes();
            bytes.extend_from_slice(b"\x81\x02ok");
            bytes
        });
        let (mut connection, outcome) = futures_lite::future::block_on(prepared.connect(script)).unwrap();
        assert_eq!(outcome.subprotocol(), Some("superchat"));
        assert_eq!(outcome.extensions(), "permessage-deflate; server_no_context_takeover");
        assert_eq!(outcome.response_head_len(), head_len);
        assert_eq!(written.borrow().as_slice(), head.as_bytes());
        let frame = futures_lite::future::block_on(connection.reader.read_frame(&mut |_| async { Ok::<(), io::Error>(()) })).unwrap();
        assert_eq!(&*frame.payload, b"ok");
    }

    #[test]
    fn omitted_optional_fields_are_not_written() {
        let prepared = WebSocketClientHandshake::new("host.test", "/").prepare().unwrap();
        let head = String::from_utf8(prepared.head().to_vec()).unwrap();
        assert!(head.contains("Host: host.test\r\n"));
        assert!(!head.contains("Origin:"));
        assert!(!head.contains("User-Agent:"));
        assert!(!head.contains("Accept-Encoding:"));
        assert!(!head.contains("Accept-Language:"));
        assert!(!head.contains("Sec-WebSocket-Extensions:"));
        assert!(!head.contains("Sec-WebSocket-Protocol:"));
    }

    #[test]
    fn invalid_request_fields_are_rejected_before_writing() {
        let cases = [
            WebSocketClientHandshake::new("", "/"),
            WebSocketClientHandshake::new("host", "relative"),
            WebSocketClientHandshake::new("host", "/bad target"),
            WebSocketClientHandshake::new("host", "/").header("Bad Name", "value"),
            WebSocketClientHandshake::new("host", "/").header("X-Test", "bad\r\nvalue"),
            WebSocketClientHandshake::new("host", "/").subprotocol("bad,protocol"),
            WebSocketClientHandshake::new("host", "/").extension_offer(";bad"),
        ];
        for handshake in cases {
            assert!(matches!(handshake.prepare(), Err(WebSocketConnectError::Field(_))));
        }
    }

    #[test]
    fn a_non_101_response_reports_its_status() {
        let error = error_for(
            WebSocketClientHandshake::new("host", "/"),
            |_| b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
            None,
        );
        assert!(matches!(error, WebSocketConnectError::Status(status) if status == StatusCode::NOT_FOUND), "{error}");
    }

    #[test]
    fn a_response_without_the_upgrade_confirmation_is_rejected() {
        for head in [
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: other\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n",
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: keep-alive\r\nSec-WebSocket-Accept: {accept}\r\n\r\n",
        ] {
            let error = error_for(WebSocketClientHandshake::new("host", "/"), move |accept| {
                head.replace("{accept}", accept).into_bytes()
            }, None);
            assert!(matches!(error, WebSocketConnectError::UpgradeHeaders), "{error}");
        }
    }

    #[test]
    fn a_response_without_the_matching_accept_is_rejected() {
        let error = error_for(
            WebSocketClientHandshake::new("host", "/"),
            |_| base("wrong").into_bytes(),
            None,
        );
        assert!(matches!(error, WebSocketConnectError::Accept), "{error}");
    }

    #[test]
    fn a_response_must_select_one_requested_subprotocol() {
        let without_request = error_for(
            WebSocketClientHandshake::new("host", "/"),
            |accept| with_headers(accept, "Sec-WebSocket-Protocol: chat\r\n"),
            None,
        );
        assert!(matches!(without_request, WebSocketConnectError::Subprotocol), "{without_request}");
        let not_offered = error_for(
            WebSocketClientHandshake::new("host", "/").subprotocol("chat"),
            |accept| with_headers(accept, "Sec-WebSocket-Protocol: superchat\r\n"),
            None,
        );
        assert!(matches!(not_offered, WebSocketConnectError::Subprotocol), "{not_offered}");
        let repeated = error_for(
            WebSocketClientHandshake::new("host", "/").subprotocol("chat"),
            |accept| with_headers(accept, "Sec-WebSocket-Protocol: chat\r\nSec-WebSocket-Protocol: chat\r\n"),
            None,
        );
        assert!(matches!(repeated, WebSocketConnectError::Subprotocol), "{repeated}");
    }

    #[test]
    fn a_response_must_select_only_offered_and_valid_extensions() {
        let not_offered = error_for(
            WebSocketClientHandshake::new("host", "/"),
            |accept| with_headers(accept, "Sec-WebSocket-Extensions: permessage-deflate\r\n"),
            None,
        );
        assert!(matches!(not_offered, WebSocketConnectError::Extensions), "{not_offered}");
        for value in [
            "other",
            "permessage-deflate; unknown_parameter",
            "permessage-deflate; server_max_window_bits=7",
            "permessage-deflate; server_no_context_takeover; server_no_context_takeover",
            "permessage-deflate, permessage-deflate",
        ] {
            let error = error_for(
                WebSocketClientHandshake::new("host", "/").extension_offer("permessage-deflate"),
                move |accept| with_headers(accept, &format!("Sec-WebSocket-Extensions: {value}\r\n")),
                None,
            );
            assert!(matches!(error, WebSocketConnectError::Extensions), "{value}: {error}");
        }
    }

    #[test]
    fn a_closed_stream_in_the_response_head_is_classified() {
        let empty = error_for(WebSocketClientHandshake::new("host", "/"), |_| Vec::new(), None);
        assert!(matches!(empty, WebSocketConnectError::EmptyResponse), "{empty}");
        let partial = error_for(WebSocketClientHandshake::new("host", "/"), |_| b"HTTP/1.1 101 Swit".to_vec(), None);
        assert!(matches!(partial, WebSocketConnectError::ConnectionClosed), "{partial}");
        let reset = error_for(
            WebSocketClientHandshake::new("host", "/"),
            |_| b"HTTP/1.1 101 Swit".to_vec(),
            Some(io::ErrorKind::ConnectionReset),
        );
        assert!(matches!(reset, WebSocketConnectError::ConnectionReset), "{reset}");
        let would_block = error_for(
            WebSocketClientHandshake::new("host", "/"),
            |_| b"HTTP/1.1 101 Swit".to_vec(),
            Some(io::ErrorKind::WouldBlock),
        );
        assert!(matches!(&would_block, WebSocketConnectError::Io(error) if error.kind() == io::ErrorKind::WouldBlock), "{would_block}");
    }

    #[test]
    fn a_malformed_response_head_is_rejected() {
        for response in [
            b"HTTP/1.1 nope\r\n\r\n".to_vec(),
            b"HTTP/1.1 101 Switching Protocols\r\nBadHeader\r\n\r\n".to_vec(),
            b"NOTHTTP/1.1 101 Switching Protocols\r\n\r\n".to_vec(),
        ] {
            let error = error_for(WebSocketClientHandshake::new("host", "/"), move |_| response.clone(), None);
            assert!(matches!(error, WebSocketConnectError::InvalidResponse), "{error}");
        }
    }
}
