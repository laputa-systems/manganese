use std::cell::Cell;
use std::future::Future;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream as StdTcpStream};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver as SyncReceiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http1::client::{self, Connected, SendError};
use http1::request_url::RequestUrl;
use http1::response_reader::{ConnectionVerdict, Misdirection};
use runtime::Deadline;
use rustls::crypto::{Credentials, Identity, SingleCredential};
use rustls::enums::ApplicationProtocol;
use rustls::error::{AlertDescription, Error as TlsError};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{Connection, ServerConfig, ServerSide, Tcp, VecInput};
use smol::channel::{self, Sender as AsyncSender};
use socks_egress::{ConnectError, Destination, SocksConnector, Tunnel};
use crate::netlog::{H2RequestEnd, NetLog, Param, SourceType};
use crate::cdp::Cdp;
use tls_client::{BrowserTls, CertificatePolicy, NextProto, TlsFailure, TlsStream, TrustEntry, TrustKind};

use crate::{ConnectionCounter, RelayObservations, RetainedConnections, TestLiveness, TrackedRelay, TrackedStream, egress, make_request, spawn_relay, RelayMode, OBSERVATION_TIMEOUT, RELAY_POLL_INTERVAL, TRIGGER_ELAPSED};

pub const HTTPS_URL: &str = "https://verified.https.test/witness";
pub const ROOT: &[u8] = include_bytes!("../data/root.der");
const LEAF: &[u8] = include_bytes!("../data/leaf.der");
const EXPIRED: &[u8] = include_bytes!("../data/expired.der");
const UNTRUSTED: &[u8] = include_bytes!("../data/untrusted.der");
const LEAF_KEY: &[u8] = include_bytes!("../data/leaf.key.der");
const RSA_ROOT: &[u8] = include_bytes!("../data/rsa-root.der");
const RSA_LEAF: &[u8] = include_bytes!("../data/rsa-leaf.der");
const RSA_LEAF_KEY: &[u8] = include_bytes!("../data/rsa-leaf.key.der");
const CHROMIUM_PROTOCOLS: [NextProto; 2] = [NextProto::Http2, NextProto::Http11];
const HTTP1_ONLY: [NextProto; 1] = [NextProto::Http11];
const ORIGIN_READ_TIMEOUT: Duration = Duration::from_millis(1000);
const CONTENT_TYPE_HANDSHAKE: u8 = 22;
const H2_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
const H2_FRAME_SETTINGS: u8 = 0x4;
const H2_FRAME_HEADERS: u8 = 0x1;
const H2_FRAME_DATA: u8 = 0x0;
const H2_FRAME_RESET: u8 = 0x3;
const H2_FRAME_GOAWAY: u8 = 0x7;
const H2_REFUSED_STREAM: u32 = 7;
const H2_HTTP_1_1_REQUIRED: u32 = 13;
const H2_NO_ERROR: u32 = 0;
const MAX_H2_UNPROCESSED_RETRIES: u8 = 2;
const H2_FLAG_ACK: u8 = 0x1;
const H2_FLAG_END_STREAM: u8 = 0x1;
const H2_FLAG_END_HEADERS: u8 = 0x4;
const H2_MAX_FRAME_SIZE: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presented {
    Verified,
    Expired,
    Untrusted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credential {
    Rsa,
    Ec,
}

#[derive(Debug)]
struct ForceSuite(u16);

impl rustls::server::CipherSuiteSelector for ForceSuite {
    fn select_tls12_cipher_suite(
        &self,
        _client: &mut dyn Iterator<Item = &'static rustls::Tls12CipherSuite>,
        server: &[&'static rustls::Tls12CipherSuite],
    ) -> Option<&'static rustls::Tls12CipherSuite> {
        server.iter().copied().find(|suite| suite.common.suite.0 == self.0)
    }

    fn select_tls13_cipher_suite(
        &self,
        _client: &mut dyn Iterator<Item = &'static rustls::Tls13CipherSuite>,
        server: &[&'static rustls::Tls13CipherSuite],
    ) -> Option<&'static rustls::Tls13CipherSuite> {
        server.iter().copied().find(|suite| suite.common.suite.0 == self.0)
    }
}

impl Presented {
    fn der(self) -> &'static [u8] {
        match self {
            Presented::Verified => LEAF,
            Presented::Expired => EXPIRED,
            Presented::Untrusted => UNTRUSTED,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Versions {
    Tls13AndTls12,
    Tls12Only,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    CloseNotify,
    Truncate,
}

#[derive(Debug)]
pub enum OriginScript {
    Respond { response: Vec<u8>, closing: Closing },
    Answer(Vec<u8>),
    StallHandshake { hello_seen: AsyncSender<()>, observed: AsyncSender<()> },
    StallResponse { request_seen: AsyncSender<()>, observed: AsyncSender<()> },
    HoldResponse { request_seen: AsyncSender<()>, observed: AsyncSender<()> },
    StallBody { partial: Vec<u8>, request_seen: AsyncSender<()>, release: SyncReceiver<()>, observed: AsyncSender<()> },
    /// Writes a response head and waits before sending the rest of its body.
    DeferredBody { partial: Vec<u8>, rest: Vec<u8>, head_sent: AsyncSender<()>, release: SyncReceiver<()> },
    /// Holds a response until the request has reached the origin and is released.
    DeferredResponse { response: Vec<u8>, request_seen: AsyncSender<()>, release: SyncReceiver<()> },
    H2Respond { body: Vec<u8>, closing: Closing },
    /// Ends the response stream and keeps the origin socket open for the client's shutdown.
    H2Idle(Vec<u8>),
    /// Resets the request stream before sending response headers.
    H2Reset { code: u32 },
    /// Closes the transport before sending response headers.
    H2Eof,
    /// Writes encoded HTTP/2 response frames for the first stream.
    H2WireResponse(Vec<u8>),
    /// Holds one response while a second stream redirects on the same connection.
    H2ParallelRedirect { head_sent: AsyncSender<()> },
    /// Reads the complete request body before writing an H2 response.
    H2ReadUpload(Vec<u8>),
    /// Refuses the first request streams, then completes on the same connection.
    H2Refuse {
        /// Number of stream resets before a success response is allowed.
        count: u8,
        /// Body returned if another stream opens after those refusals.
        body: Vec<u8>,
    },
    /// Leaves the request unprocessed by sending GOAWAY with last stream 0.
    H2GoAway {
        /// Number of stream refusals to send on this connection before GOAWAY.
        prior_refusals: u8,
        /// GOAWAY error code.
        code: u32,
    },
    H2Stall { body: Vec<u8>, request_seen: AsyncSender<()>, release: SyncReceiver<()>, observed: AsyncSender<()> },
}

#[derive(Debug, Default)]
pub struct H2Observations {
    pub preface: Mutex<Vec<u8>>,
    pub settings: Mutex<Vec<(u16, u32)>>,
    pub headers: Mutex<Option<H2Headers>>,
    /// Complete DATA payloads received across the relay's request streams.
    pub request_bodies: Mutex<Vec<Vec<u8>>>,
    /// Request stream ids observed on the relay's H2 connections.
    pub request_streams: Mutex<Vec<u32>>,
    pub reset: Mutex<Option<(u32, u32)>>,
    pub goaway: Mutex<Option<(u32, u32)>>,
}

#[derive(Clone, Debug)]
pub struct H2Headers {
    pub flags: u8,
    pub payload: Vec<u8>,
}

#[derive(Debug)]
pub struct HttpsOrigin {
    pub presented: Presented,
    pub credential: Credential,
    pub forced_suite: Option<u16>,
    pub alpn: Vec<Vec<u8>>,
    pub max_fragment_size: Option<usize>,
    pub segment: Option<usize>,
    pub versions: Versions,
    pub script: OriginScript,
}

impl HttpsOrigin {
    pub fn new(script: OriginScript) -> Self {
        Self {
            presented: Presented::Verified,
            credential: Credential::Ec,
            forced_suite: None,
            alpn: vec![b"http/1.1".to_vec()],
            max_fragment_size: None,
            segment: None,
            versions: Versions::Tls13AndTls12,
            script,
        }
    }

    fn config(&self) -> Arc<ServerConfig> {
        let mut provider = rustls_graviola::default_provider();
        if self.versions == Versions::Tls12Only {
            provider.tls13_cipher_suites = Default::default();
        }
        let provider = Arc::new(provider);
        let (certificate, key) = match self.credential {
            Credential::Rsa => (RSA_LEAF, RSA_LEAF_KEY),
            Credential::Ec => (self.presented.der(), LEAF_KEY),
        };
        let key = provider.key_provider.load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.to_vec()))).expect("the fixture key loads");
        let identity = Identity::from_cert_chain(vec![CertificateDer::from(certificate.to_vec())]).expect("a fixture chain");
        let credentials = Credentials::new_unchecked(Arc::new(identity), key);
        let mut config = ServerConfig::builder(provider)
            .with_no_client_auth()
            .with_server_credential_resolver(Arc::new(SingleCredential::from(credentials)))
            .expect("the fixture origin configuration");
        config.alpn_protocols = self.alpn.iter().map(|protocol| ApplicationProtocol::from(protocol.clone())).collect();
        config.max_fragment_size = self.max_fragment_size;
        if let Some(suite) = self.forced_suite {
            config.cipher_suite_selector = Box::leak(Box::new(ForceSuite(suite)));
        }
        Arc::new(config)
    }
}

#[derive(Debug, Default)]
pub struct TlsObservations {
    pub client_hello: Mutex<Vec<u8>>,
    pub server_name: Mutex<Option<String>>,
    pub alpn: Mutex<Option<Vec<u8>>>,
    pub negotiated_suite: Mutex<Option<u16>>,
    pub client_alert: Mutex<Option<AlertDescription>>,
    pub client_close_notify: AtomicBool,
    pub client_bytes_after_response: AtomicUsize,
}

fn send(stream: &mut StdTcpStream, bytes: &[u8], segment: Option<usize>) -> io::Result<()> {
    match segment {
        None => stream.write_all(bytes)?,
        Some(size) => {
            for chunk in bytes.chunks(size) {
                stream.write_all(chunk)?;
                stream.flush()?;
            }
        }
    }
    stream.flush()
}

pub(crate) fn read_record(stream: &mut StdTcpStream) -> io::Result<Vec<u8>> {
    let mut header = [0u8; 5];
    stream.read_exact(&mut header)?;
    let mut record = header.to_vec();
    record.resize(5 + usize::from(u16::from_be_bytes([header[3], header[4]])), 0);
    stream.read_exact(&mut record[5..])?;
    Ok(record)
}

fn wait_for_release(release: &SyncReceiver<()>, stop: &AtomicBool) {
    while !stop.load(Ordering::SeqCst) {
        match release.recv_timeout(RELAY_POLL_INTERVAL) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

struct Origin<'a> {
    stream: &'a mut StdTcpStream,
    segment: Option<usize>,
    conn: Connection<ServerSide, Tcp>,
    input: VecInput,
    plaintext: Vec<u8>,
    tls: &'a TlsObservations,
}

impl Origin<'_> {
    fn flush(&mut self, output: &mut Vec<u8>) -> io::Result<()> {
        let result = send(self.stream, output, self.segment);
        output.clear();
        result
    }

    fn process(&mut self) -> Result<bool, TlsError> {
        let mut output = Vec::new();
        let processed = self.conn.read_tls(&mut self.input, &mut output).handle_all(&mut self.plaintext);
        let _alert_or_handshake_bytes = self.flush(&mut output);
        match processed {
            Ok(state) => Ok(state.peer_has_closed()),
            Err(error) => {
                if let TlsError::AlertReceived(alert) = error {
                    *self.tls.client_alert.lock().expect("alert lock") = Some(alert);
                }
                Err(error)
            }
        }
    }

    fn read_more(&mut self) -> io::Result<usize> {
        let mut buffer = [0u8; 4096];
        let count = self.stream.read(&mut buffer)?;
        let mut bytes = &buffer[..count];
        if count == 0 {
            self.input.read(&mut bytes)?;
        }
        while !bytes.is_empty() {
            self.input.read(&mut bytes)?;
        }
        Ok(count)
    }

    fn request(&mut self) -> Option<Vec<u8>> {
        loop {
            self.process().ok()?;
            if !self.conn.is_handshaking() {
                *self.tls.server_name.lock().expect("server name lock") = self.conn.side().server_name().map(|name| name.as_ref().to_owned());
                *self.tls.alpn.lock().expect("alpn lock") = self.conn.alpn_protocol().map(|protocol| protocol.as_ref().to_vec());
                *self.tls.negotiated_suite.lock().expect("suite lock") = self.conn.negotiated_cipher_suite().map(|suite| suite.suite().0);
                if let Some(end) = self.plaintext.windows(4).position(|window| window == b"\r\n\r\n") {
                    let head_len = end + 4;
                    let content_length = self.plaintext[..end].split(|byte| *byte == b'\n').find_map(|line| {
                        let mut fields = line.splitn(2, |byte| *byte == b':');
                        if fields.next()?.eq_ignore_ascii_case(b"content-length") { fields.next() } else { None }
                    });
                    let body_len: usize = match content_length {
                        Some(value) => std::str::from_utf8(value.trim_ascii()).ok()?.parse().ok()?,
                        None => 0,
                    };
                    let mut request = std::mem::take(&mut self.plaintext);
                    self.read_exact_plain(&mut request, head_len.checked_add(body_len)?).ok()?;
                    return Some(request);
                }
            }
            match self.read_more() {
                Ok(0) | Err(_) => return None,
                Ok(_) => {}
            }
        }
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut output = Vec::new();
        self.conn.write(rustls::crypto::cipher::OutboundPlain::from(bytes), &mut output).map_err(io::Error::other)?;
        self.flush(&mut output)
    }

    fn close_notify(&mut self) -> io::Result<()> {
        let mut output = Vec::new();
        self.conn.send_close_notify(&mut output).map_err(io::Error::other)?;
        self.flush(&mut output)
    }

    fn wait_established(&mut self) -> bool {
        while self.conn.is_handshaking() {
            if self.process().is_err() {
                return false;
            }
            if self.conn.is_handshaking() && matches!(self.read_more(), Ok(0) | Err(_)) {
                return false;
            }
        }
        *self.tls.server_name.lock().expect("server name lock") = self.conn.side().server_name().map(|name| name.as_ref().to_owned());
        *self.tls.alpn.lock().expect("alpn lock") = self.conn.alpn_protocol().map(|protocol| protocol.as_ref().to_vec());
        *self.tls.negotiated_suite.lock().expect("suite lock") = self.conn.negotiated_cipher_suite().map(|suite| suite.suite().0);
        true
    }

    fn fill_plaintext(&mut self) -> io::Result<()> {
        loop {
            match self.process() {
                Ok(peer_closed) => {
                    if !self.plaintext.is_empty() {
                        return Ok(());
                    }
                    if peer_closed {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                }
                Err(error) => return Err(io::Error::other(error)),
            }
            match self.read_more() {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(_) => {}
                Err(error) => return Err(error),
            }
        }
    }

    fn take_plaintext(&mut self, buffer: &mut Vec<u8>) {
        buffer.extend_from_slice(&self.plaintext);
        self.plaintext.clear();
    }

    fn read_exact_plain(&mut self, buffer: &mut Vec<u8>, size: usize) -> io::Result<()> {
        while buffer.len() < size {
            self.fill_plaintext()?;
            self.take_plaintext(buffer);
        }
        Ok(())
    }

    fn read_frame(&mut self, buffer: &mut Vec<u8>) -> io::Result<Option<H2Frame>> {
        loop {
            while buffer.len() < 9 {
                match self.fill_plaintext() {
                    Ok(()) => self.take_plaintext(buffer),
                    Err(error) if error.kind() == io::ErrorKind::UnexpectedEof && buffer.is_empty() => return Ok(None),
                    Err(error) => return Err(error),
                }
            }
            let size = usize::from(buffer[0]) << 16 | usize::from(buffer[1]) << 8 | usize::from(buffer[2]);
            if size > H2_MAX_FRAME_SIZE {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "a frame exceeds the default maximum"));
            }
            if buffer.len() < 9 + size {
                self.fill_plaintext()?;
                self.take_plaintext(buffer);
                continue;
            }
            let frame = H2Frame {
                kind: buffer[3],
                flags: buffer[4],
                stream: u32::from_be_bytes([buffer[5], buffer[6], buffer[7], buffer[8]]),
                payload: buffer[9..9 + size].to_vec(),
            };
            buffer.drain(..9 + size);
            return Ok(Some(frame));
        }
    }

    fn observe_client_frames(&mut self, observations: &RelayObservations, response: Option<(&[u8], &[u8])>) {
        let mut buffer = Vec::new();
        loop {
            match self.read_frame(&mut buffer) {
                Ok(Some(frame)) => match frame.kind {
                    H2_FRAME_HEADERS if response.is_some() => {
                        let (headers, body) = response.expect("the idle origin has a document");
                        observations.h2.request_streams.lock().expect("stream ids lock").push(frame.stream);
                        let mut wire = h2_frame(H2_FRAME_HEADERS, H2_FLAG_END_HEADERS, frame.stream, headers);
                        wire.extend_from_slice(&h2_frame(H2_FRAME_DATA, H2_FLAG_END_STREAM, frame.stream, body));
                        self.write(&wire).expect("the idle origin serves the next document");
                    }
                    H2_FRAME_RESET if frame.payload.len() >= 4 => {
                        let code = u32::from_be_bytes([frame.payload[0], frame.payload[1], frame.payload[2], frame.payload[3]]);
                        *observations.h2.reset.lock().expect("reset lock") = Some((frame.stream, code));
                    }
                    H2_FRAME_GOAWAY if frame.payload.len() >= 8 => {
                        let last = u32::from_be_bytes([frame.payload[0], frame.payload[1], frame.payload[2], frame.payload[3]]);
                        let code = u32::from_be_bytes([frame.payload[4], frame.payload[5], frame.payload[6], frame.payload[7]]);
                        *observations.h2.goaway.lock().expect("goaway lock") = Some((last, code));
                    }
                    _ => {}
                },
                Ok(None) => {
                    observations.peer_closed.store(true, Ordering::SeqCst);
                    return;
                }
                Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    observations.timed_out.store(true, Ordering::SeqCst);
                    return;
                }
                Err(error) if matches!(error.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe) => {
                    observations.peer_closed.store(true, Ordering::SeqCst);
                    return;
                }
                Err(_) => return,
            }
        }
    }

    fn observe_client_after_response(&mut self) {
        let mut buffer = [0u8; 4096];
        loop {
            match self.stream.read(&mut buffer) {
                Ok(0) | Err(_) => return,
                Ok(count) => {
                    self.tls.client_bytes_after_response.fetch_add(count, Ordering::SeqCst);
                    let mut bytes = &buffer[..count];
                    while !bytes.is_empty() {
                        if self.input.read(&mut bytes).is_err() {
                            return;
                        }
                    }
                    if let Ok(true) = self.process() {
                        self.tls.client_close_notify.store(true, Ordering::SeqCst);
                    }
                }
            }
        }
    }
}

struct H2Frame {
    kind: u8,
    flags: u8,
    stream: u32,
    payload: Vec<u8>,
}

fn h2_frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(9 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes()[1..]);
    frame.push(kind);
    frame.push(flags);
    frame.extend_from_slice(&stream.to_be_bytes());
    frame.extend_from_slice(payload);
    frame
}

fn h2_decode_settings(payload: &[u8]) -> Vec<(u16, u32)> {
    payload
        .chunks(6)
        .filter(|entry| entry.len() == 6)
        .map(|entry| (u16::from_be_bytes([entry[0], entry[1]]), u32::from_be_bytes([entry[2], entry[3], entry[4], entry[5]])))
        .collect()
}

fn hpack_integer(out: &mut Vec<u8>, value: usize, prefix_bits: u8, prefix: u8) {
    let limit = (1usize << prefix_bits) - 1;
    if value < limit {
        out.push(prefix | value as u8);
        return;
    }
    out.push(prefix | limit as u8);
    let mut remaining = value - limit;
    while remaining >= 128 {
        out.push((remaining as u8 & 0x7f) | 0x80);
        remaining >>= 7;
    }
    out.push(remaining as u8);
}

fn hpack_string(out: &mut Vec<u8>, value: &[u8]) {
    hpack_integer(out, value.len(), 7, 0);
    out.extend_from_slice(value);
}

fn hpack_header(out: &mut Vec<u8>, name_index: usize, value: &[u8]) {
    hpack_integer(out, name_index, 4, 0);
    hpack_string(out, value);
}

fn hpack_status_ok(out: &mut Vec<u8>) {
    hpack_integer(out, 8, 7, 0x80);
}

pub(crate) fn serve(stream: &mut StdTcpStream, origin: &HttpsOrigin, observations: &RelayObservations, stop: &AtomicBool) {
    stream.set_read_timeout(Some(ORIGIN_READ_TIMEOUT)).expect("a bounded origin read");
    let tls = &observations.tls;
    let Ok(hello) = read_record(stream) else {
        observations.peer_closed.store(true, Ordering::SeqCst);
        return;
    };
    assert_eq!(hello[0], CONTENT_TYPE_HANDSHAKE, "the client speaks TLS first");
    *tls.client_hello.lock().expect("hello lock") = hello.clone();
    match &origin.script {
        OriginScript::Answer(bytes) => {
            let _answered = send(stream, bytes, origin.segment);
            let _half_closed = stream.shutdown(std::net::Shutdown::Write);
            observations.server_closed.store(true, Ordering::SeqCst);
            crate::observe_client_close(stream, observations);
            return;
        }
        OriginScript::StallHandshake { hello_seen, observed } => {
            let _ = hello_seen.try_send(());
            crate::observe_client_close(stream, observations);
            let _ = observed.try_send(());
            return;
        }
        _ => {}
    }
    let mut server = Origin { stream, segment: origin.segment, conn: Connection::new(origin.config()).expect("a fixture server connection"), input: VecInput::default(), plaintext: Vec::new(), tls };
    let mut bytes = &hello[..];
    while !bytes.is_empty() {
        server.input.read(&mut bytes).expect("the ClientHello fits the input buffer");
    }
    match &origin.script {
        OriginScript::H2Respond { .. } | OriginScript::H2Idle(_) | OriginScript::H2Stall { .. }
        | OriginScript::H2Reset { .. } | OriginScript::H2Eof | OriginScript::H2WireResponse(_) | OriginScript::H2ParallelRedirect { .. } | OriginScript::H2ReadUpload(_) | OriginScript::H2Refuse { .. } | OriginScript::H2GoAway { .. } => {
            serve_h2(&mut server, origin, observations, stop);
            return;
        }
        _ => {}
    }
    let Some(request) = server.request() else {
        observations.peer_closed.store(true, Ordering::SeqCst);
        return;
    };
    *observations.request.lock().expect("request lock") = String::from_utf8_lossy(&request).into_owned();
    observations.request_seen.store(true, Ordering::SeqCst);
    match &origin.script {
        OriginScript::Respond { response, closing } => {
            server.write(response).expect("the origin writes its response");
            if *closing == Closing::CloseNotify {
                server.close_notify().expect("the origin sends close_notify");
            }
            observations.server_closed.store(true, Ordering::SeqCst);
            server.stream.shutdown(std::net::Shutdown::Write).expect("the origin half-closes");
            server.observe_client_after_response();
        }
        OriginScript::StallResponse { request_seen, observed } => {
            let _ = request_seen.try_send(());
            crate::observe_client_close(server.stream, observations);
            let _ = observed.try_send(());
        }
        OriginScript::HoldResponse { request_seen, observed } => {
            server.stream.set_read_timeout(Some(Duration::from_secs(60))).expect("a bounded origin read");
            let _ = request_seen.try_send(());
            crate::observe_client_close(server.stream, observations);
            let _ = observed.try_send(());
        }
        OriginScript::StallBody { partial, request_seen, release, observed } => {
            server.write(partial).expect("the origin writes a partial response");
            let _ = request_seen.try_send(());
            wait_for_release(release, stop);
            crate::observe_client_close(server.stream, observations);
            let _ = observed.try_send(());
        }
        OriginScript::DeferredBody { partial, rest, head_sent, release } => {
            server.write(partial).expect("the origin writes the response head");
            let _ = head_sent.try_send(());
            wait_for_release(release, stop);
            server.write(rest).expect("the origin writes the deferred body");
            server.close_notify().expect("the origin sends close_notify");
            observations.server_closed.store(true, Ordering::SeqCst);
            let _ = server.stream.shutdown(std::net::Shutdown::Write);
            server.observe_client_after_response();
        }
        OriginScript::DeferredResponse { response, request_seen, release } => {
            let _ = request_seen.try_send(());
            wait_for_release(release, stop);
            server.write(response).expect("the origin writes the deferred response");
            server.close_notify().expect("the origin sends close_notify");
            observations.server_closed.store(true, Ordering::SeqCst);
            let _ = server.stream.shutdown(std::net::Shutdown::Write);
            server.observe_client_after_response();
        }
        OriginScript::Answer(_) | OriginScript::StallHandshake { .. } => unreachable!("answered before the server handshake"),
        OriginScript::H2Respond { .. } | OriginScript::H2Idle(_) | OriginScript::H2Stall { .. }
        | OriginScript::H2Reset { .. } | OriginScript::H2Eof | OriginScript::H2WireResponse(_) | OriginScript::H2ParallelRedirect { .. } | OriginScript::H2ReadUpload(_) | OriginScript::H2Refuse { .. } | OriginScript::H2GoAway { .. } => unreachable!("the HTTP/2 origin served the tunnel"),
    }
}

fn receive_h2_upload(server: &mut Origin<'_>, buffer: &mut Vec<u8>, stream: u32) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let frame = server.read_frame(buffer).ok()??;
        if frame.kind != H2_FRAME_DATA || frame.stream != stream {
            continue;
        }
        body.extend_from_slice(&frame.payload);
        if frame.flags & H2_FLAG_END_STREAM != 0 {
            return Some(body);
        }
    }
}

fn serve_h2(server: &mut Origin<'_>, origin: &HttpsOrigin, observations: &RelayObservations, stop: &AtomicBool) {
    if !server.wait_established() {
        observations.peer_closed.store(true, Ordering::SeqCst);
        return;
    }
    let mut buffer = Vec::new();
    if server.read_exact_plain(&mut buffer, H2_PREFACE.len()).is_err() || buffer[..H2_PREFACE.len()] != *H2_PREFACE {
        observations.peer_closed.store(true, Ordering::SeqCst);
        return;
    }
    *observations.h2.preface.lock().expect("preface lock") = buffer.drain(..H2_PREFACE.len()).collect();
    let mut settings = Vec::new();
    let (mut stream, request_flags) = loop {
        match server.read_frame(&mut buffer) {
            Ok(Some(frame)) => {
                if frame.kind == H2_FRAME_SETTINGS && frame.flags & H2_FLAG_ACK == 0 {
                    settings = h2_decode_settings(&frame.payload);
                }
                if frame.kind == H2_FRAME_HEADERS {
                    *observations.h2.headers.lock().expect("headers lock") = Some(H2Headers { flags: frame.flags, payload: frame.payload.clone() });
                    break (frame.stream, frame.flags);
                }
            }
            _ => {
                observations.peer_closed.store(true, Ordering::SeqCst);
                return;
            }
        }
    };
    *observations.h2.settings.lock().expect("settings lock") = settings;
    observations.request_seen.store(true, Ordering::SeqCst);
    let mut wire = Vec::new();
    wire.extend_from_slice(&h2_frame(H2_FRAME_SETTINGS, 0, 0, &[]));
    wire.extend_from_slice(&h2_frame(H2_FRAME_SETTINGS, H2_FLAG_ACK, 0, &[]));
    if request_flags & H2_FLAG_END_STREAM == 0
        && matches!(origin.script, OriginScript::H2ReadUpload(_) | OriginScript::H2Refuse { .. }
            | OriginScript::H2Reset { .. } | OriginScript::H2GoAway { .. } | OriginScript::H2Eof)
    {
        server.write(&wire).expect("the origin sends initial SETTINGS");
        wire.clear();
        let Some(body) = receive_h2_upload(server, &mut buffer, stream) else { return };
        observations.h2.request_bodies.lock().expect("request bodies lock").push(body);
    }
    observations.h2.request_streams.lock().expect("stream ids lock").push(stream);
    if let OriginScript::H2ParallelRedirect { head_sent } = &origin.script {
        let first = stream;
        let mut ok = Vec::new();
        hpack_status_ok(&mut ok);
        hpack_header(&mut ok, 20, b"*");
        wire.extend_from_slice(&h2_frame(H2_FRAME_HEADERS, H2_FLAG_END_HEADERS, first, &ok));
        wire.extend_from_slice(&h2_frame(H2_FRAME_DATA, 0, first, b"before"));
        server.write(&wire).expect("the origin starts the held stream");
        let _ = head_sent.try_send(());
        let mut redirected = None;
        let mut final_stream = None;
        let mut reset = false;
        while final_stream.is_none() || !reset {
            let Ok(Some(frame)) = server.read_frame(&mut buffer) else { return; };
            if frame.kind == H2_FRAME_HEADERS {
                observations.h2.request_streams.lock().expect("stream ids lock").push(frame.stream);
                if redirected.is_none() {
                    redirected = Some(frame.stream);
                    let mut headers = Vec::new();
                    hpack_header(&mut headers, 8, b"302");
                    hpack_header(&mut headers, 20, b"*");
                    hpack_header(&mut headers, 46, b"/final");
                    server.write(&h2_frame(H2_FRAME_HEADERS, H2_FLAG_END_HEADERS, frame.stream, &headers)).expect("the origin redirects the second stream");
                } else { final_stream = Some(frame.stream); }
            } else if frame.kind == H2_FRAME_RESET && Some(frame.stream) == redirected && frame.payload.len() == 4 {
                let code = u32::from_be_bytes(frame.payload[..4].try_into().expect("a reset has a code"));
                *observations.h2.reset.lock().expect("reset lock") = Some((frame.stream, code));
                reset = true;
            }
        }
        let final_stream = final_stream.expect("the final request arrived");
        let mut wire = h2_frame(H2_FRAME_HEADERS, H2_FLAG_END_HEADERS, final_stream, &ok);
        wire.extend_from_slice(&h2_frame(H2_FRAME_DATA, H2_FLAG_END_STREAM, final_stream, b"final"));
        wire.extend_from_slice(&h2_frame(H2_FRAME_DATA, H2_FLAG_END_STREAM, first, b"after"));
        server.write(&wire).expect("the held and final streams complete");
        server.observe_client_frames(observations, None);
        return;
    }
    let refusals = match origin.script {
        OriginScript::H2Refuse { count, .. } => count,
        OriginScript::H2GoAway { prior_refusals, .. } => prior_refusals,
        _ => 0,
    };
    for _ in 0..refusals {
        wire.extend_from_slice(&h2_frame(H2_FRAME_RESET, 0, stream, &H2_REFUSED_STREAM.to_be_bytes()));
        server.write(&wire).expect("the origin refuses the stream");
        wire.clear();
        loop {
            let Ok(Some(frame)) = server.read_frame(&mut buffer) else { return };
            if frame.kind == H2_FRAME_HEADERS {
                stream = frame.stream;
                observations.h2.request_streams.lock().expect("stream ids lock").push(stream);
                if frame.flags & H2_FLAG_END_STREAM == 0 {
                    let Some(body) = receive_h2_upload(server, &mut buffer, stream) else { return };
                    observations.h2.request_bodies.lock().expect("request bodies lock").push(body);
                }
                break;
            }
        }
    }
    let fails_before_headers = match origin.script {
        OriginScript::H2Reset { code } => {
            wire.extend_from_slice(&h2_frame(H2_FRAME_RESET, 0, stream, &code.to_be_bytes()));
            true
        }
        OriginScript::H2Eof => true,
        OriginScript::H2GoAway { code, .. } => {
            let mut payload = [0; 8];
            payload[4..].copy_from_slice(&code.to_be_bytes());
            wire.extend_from_slice(&h2_frame(H2_FRAME_GOAWAY, 0, 0, &payload));
            true
        }
        _ => false,
    };
    if fails_before_headers {
        server.write(&wire).expect("the HTTP/2 origin sends its final frames");
        server.stream.shutdown(std::net::Shutdown::Write).expect("the HTTP/2 origin half-closes");
        server.observe_client_frames(observations, None);
        return;
    }
    if let OriginScript::H2WireResponse(frames) = &origin.script {
        assert_eq!(stream, 1, "the captured response belongs to the first stream");
        wire.extend_from_slice(frames);
        server.write(&wire).expect("the HTTP/2 origin sends the captured frames");
        server.observe_client_frames(observations, None);
        return;
    }
    let mut headers = Vec::new();
    hpack_status_ok(&mut headers);
    hpack_header(&mut headers, 31, b"text/plain");
    wire.extend_from_slice(&h2_frame(H2_FRAME_HEADERS, H2_FLAG_END_HEADERS, stream, &headers));
    match &origin.script {
        OriginScript::H2Respond { body, .. } | OriginScript::H2Idle(body) | OriginScript::H2ReadUpload(body)
        | OriginScript::H2Refuse { body, .. } => {
            wire.extend_from_slice(&h2_frame(H2_FRAME_DATA, H2_FLAG_END_STREAM, stream, body));
            server.write(&wire).expect("the HTTP/2 origin writes its response");
            if let OriginScript::H2Respond { closing, .. } = &origin.script {
                if *closing == Closing::CloseNotify {
                    server.close_notify().expect("the HTTP/2 origin sends close_notify");
                }
                observations.server_closed.store(true, Ordering::SeqCst);
                let _ = server.stream.shutdown(std::net::Shutdown::Write);
            }
            let repeat = matches!(origin.script, OriginScript::H2Idle(_)).then_some((headers.as_slice(), body.as_slice()));
            server.observe_client_frames(observations, repeat);
        }
        OriginScript::H2Stall { body, request_seen, release, observed } => {
            wire.extend_from_slice(&h2_frame(H2_FRAME_DATA, 0, stream, body));
            server.write(&wire).expect("the HTTP/2 origin writes its partial response");
            let _ = request_seen.try_send(());
            wait_for_release(release, stop);
            server.observe_client_frames(observations, None);
            let _ = observed.try_send(());
        }
        _ => unreachable!("only HTTP/2 scripts reach the HTTP/2 origin"),
    }
}

pub fn fixture_tls() -> BrowserTls {
    BrowserTls::new(CertificatePolicy::new(vec![TrustEntry { kind: TrustKind::Anchor, der: ROOT.to_vec(), dns_names: Vec::new(), cidrs: Vec::new() }]))
}

pub fn rsa_fixture_tls() -> BrowserTls {
    BrowserTls::new(CertificatePolicy::new(vec![TrustEntry { kind: TrustKind::Anchor, der: RSA_ROOT.to_vec(), dns_names: Vec::new(), cidrs: Vec::new() }]))
}

#[derive(Debug)]
pub enum HttpsDialError {
    Connect(ConnectError),
    Tls(TlsFailure),
    Http2(h2_client::Error),
    ProtocolChanged,
}

impl std::fmt::Display for HttpsDialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpsDialError::Connect(error) => write!(f, "the SOCKS5 egress failed: {error}"),
            HttpsDialError::Tls(error) => write!(f, "the TLS handshake failed: {error}"),
            HttpsDialError::Http2(error) => write!(f, "the HTTP/2 session failed: {error}"),
            HttpsDialError::ProtocolChanged => f.write_str("the connection negotiated HTTP/2 while the HTTP/1 path was retrying"),
        }
    }
}

impl std::error::Error for HttpsDialError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            HttpsDialError::Connect(error) => Some(error),
            HttpsDialError::Tls(error) => Some(error),
            HttpsDialError::Http2(error) => Some(error),
            HttpsDialError::ProtocolChanged => None,
        }
    }
}

impl HttpsDialError {
    pub fn net_error(&self) -> Option<i32> {
        match self {
            HttpsDialError::Connect(error) => Some(error.net_error().code()),
            HttpsDialError::Tls(TlsFailure::Transport(error)) => Some(socks_egress::NetError::from_io(error).code()),
            HttpsDialError::Tls(failure) => failure.net_error(),
            HttpsDialError::Http2(error) => h2_net_error(error),
            HttpsDialError::ProtocolChanged => None,
        }
    }
}

/// Why a fetch through the assembly failed.
#[derive(Debug)]
pub enum FetchError {
    /// The shared origin transfer failed with this Chromium network error.
    SharedDocument(i32),
    /// The separate network role's document request failed.
    NetworkRole(crate::network_role::RequestError),
    Http1(SendError<HttpsDialError>),
    Http2(h2_client::Error),
    /// The caller's cancellation deadline fired.
    Cancelled,
    /// The controlled cancellation producer was dropped before firing.
    CancellationSourceClosed,
    /// The request target is not a canonical URL for the requested protocol.
    InvalidTarget,
    /// The profile's request filters blocked the connection before egress.
    BlockedByClient,
    /// A document redirect could not be followed.
    Redirect(RedirectFailure),
    /// The form could not be prepared for either protocol.
    InvalidForm(InvalidForm),
    /// A failure while starting or sending a streaming request.
    StreamedUpload(StreamingUploadFailure),
}

/// Why a document redirect could not be followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectFailure {
    /// The Location is invalid.
    Invalid,
    /// The destination scheme cannot be navigated through the network.
    Unsafe,
    /// The redirect chain exceeds the document request limit.
    TooMany,
}

impl RedirectFailure {
    pub(crate) fn net_error(self) -> i32 {
        match self { Self::Invalid => -303, Self::Unsafe => -311, Self::TooMany => -310 }
    }
}

/// A form request rejected before opening a tunnel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidForm {
    /// The destination needs a canonical HTTPS URL.
    Target,
    /// The source needs a valid URL with the same origin as the destination.
    Source,
    /// The supplied Content-Type is not a valid field value.
    ContentType,
}

impl std::fmt::Display for InvalidForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Target => f.write_str("a form destination requires a canonical HTTPS URL"),
            Self::Source => f.write_str("the form source must have the same HTTPS origin as the destination"),
            Self::ContentType => f.write_str("the form Content-Type is not a valid header value"),
        }
    }
}

impl std::error::Error for InvalidForm {}

/// A streamed request could not negotiate H2 or deliver its body.
#[derive(Debug)]
pub enum StreamingUploadFailure {
    /// The request target is not a canonical absolute HTTPS URL.
    InvalidTarget,
    /// The caller declared a fixed length for a body delimited by EOF.
    ContentLength,
    /// The tunnel did not negotiate H2.
    Alpn,
    /// Reading the caller's upload source failed.
    Read(io::Error),
    /// The H2 engine could not send the request body.
    Send(h2_client::UploadError),
}

impl std::fmt::Display for StreamingUploadFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidTarget => f.write_str("a streamed request requires a canonical HTTPS URL"),
            Self::ContentLength => f.write_str("the streamed request body length is determined by EOF"),
            Self::Alpn => f.write_str("a streamed request requires H2 ALPN"),
            Self::Read(error) => write!(f, "reading the streamed request body failed: {error}"),
            Self::Send(error) => write!(f, "sending the streamed request body failed: {error}"),
        }
    }
}

impl std::error::Error for StreamingUploadFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidTarget | Self::ContentLength | Self::Alpn => None,
            Self::Read(error) => Some(error),
            Self::Send(error) => Some(error),
        }
    }
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::SharedDocument(code) => write!(f, "shared document failed with {code}"),
            FetchError::NetworkRole(error) => error.fmt(f),
            FetchError::Http1(SendError::Connect(error)) => write!(f, "the HTTP/1 connection failed: {error}"),
            FetchError::Http1(SendError::Net(error)) => write!(f, "the HTTP/1 fetch failed with {error}"),
            FetchError::Http1(SendError::Transport(error)) => write!(f, "the HTTP/1 transport failed: {error}"),
            FetchError::Http2(error) => write!(f, "the HTTP/2 fetch failed: {error}"),
            FetchError::Cancelled => f.write_str("the HTTPS request was cancelled"),
            FetchError::CancellationSourceClosed => f.write_str("the cancellation source closed before firing"),
            FetchError::InvalidTarget => f.write_str("the request requires a canonical URL for its protocol"),
            FetchError::BlockedByClient => f.write_str("the profile blocked the request"),
            FetchError::Redirect(reason) => write!(f, "document redirect failed with {}", crate::cdp::error_text(reason.net_error())),
            FetchError::InvalidForm(error) => error.fmt(f),
            FetchError::StreamedUpload(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for FetchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FetchError::Http1(_) | FetchError::SharedDocument(_) => None,
            FetchError::NetworkRole(error) => Some(error),
            FetchError::Http2(error) => Some(error),
            FetchError::Cancelled | FetchError::CancellationSourceClosed | FetchError::InvalidTarget | FetchError::BlockedByClient | FetchError::Redirect(_) => None,
            FetchError::InvalidForm(error) => Some(error),
            FetchError::StreamedUpload(error) => Some(error),
        }
    }
}

impl FetchError {
    /// Returns the Chromium net error for failures with a known mapping.
    pub fn net_error(&self) -> Option<i32> {
        match self {
            FetchError::SharedDocument(code) => Some(*code),
            FetchError::NetworkRole(crate::network_role::RequestError::Network(code)) => Some(*code),
            FetchError::NetworkRole(crate::network_role::RequestError::Cancelled) => Some(crate::cdp::ERR_ABORTED),
            FetchError::NetworkRole(crate::network_role::RequestError::Control(_)) => None,
            FetchError::Http1(SendError::Connect(error)) => error.net_error(),
            FetchError::Http1(SendError::Net(error)) => Some(error.code() as i32),
            FetchError::Http1(SendError::Transport(_)) => None,
            FetchError::Http2(error) => h2_net_error(error),
            FetchError::Cancelled => Some(crate::cdp::ERR_ABORTED),
            FetchError::BlockedByClient => Some(crate::cdp::ERR_BLOCKED_BY_CLIENT),
            FetchError::Redirect(reason) => Some(reason.net_error()),
            FetchError::CancellationSourceClosed | FetchError::InvalidTarget => None,
            FetchError::InvalidForm(_) => None,
            FetchError::StreamedUpload(StreamingUploadFailure::Alpn) => Some(crate::cdp::ERR_ALPN_NEGOTIATION_FAILED),
            FetchError::StreamedUpload(StreamingUploadFailure::InvalidTarget | StreamingUploadFailure::ContentLength | StreamingUploadFailure::Read(_)) => None,
            FetchError::StreamedUpload(StreamingUploadFailure::Send(h2_client::UploadError::Stream(error))) => h2_net_error(error),
            FetchError::StreamedUpload(StreamingUploadFailure::Send(h2_client::UploadError::Closed)) => {
                Some(http1::net_error::NetError::ConnectionClosed.code() as i32)
            }
        }
    }
}

fn h2_unprocessed_goaway(error: &h2_client::Error) -> bool {
    error.is_peer_goaway() && error.reason() == Some(H2_NO_ERROR)
}

fn h2_http1_required(error: &h2_client::Error) -> bool {
    error.reason() == Some(H2_HTTP_1_1_REQUIRED)
        && (error.kind() == h2_client::ErrorKind::StreamReset || error.is_peer_goaway())
}

fn h2_net_error(error: &h2_client::Error) -> Option<i32> {
    if h2_http1_required(error) {
        return Some(crate::cdp::ERR_HTTP_1_1_REQUIRED);
    }
    if error.is_peer_goaway() {
        return Some(if h2_unprocessed_goaway(error) {
            crate::cdp::ERR_HTTP2_SERVER_REFUSED_STREAM
        } else {
            crate::cdp::ERR_HTTP2_PROTOCOL_ERROR
        });
    }

    if let Some(transport) = error.transport() {
        return Some(match transport.kind() {
            io::ErrorKind::UnexpectedEof => http1::net_error::NetError::ConnectionClosed.code() as i32,
            _ => socks_egress::NetError::from_io(transport).code(),
        });
    }

    match (error.kind(), error.reason()) {
        (h2_client::ErrorKind::StreamReset, Some(H2_REFUSED_STREAM)) => Some(crate::cdp::ERR_HTTP2_SERVER_REFUSED_STREAM),
        (h2_client::ErrorKind::StreamReset | h2_client::ErrorKind::Protocol | h2_client::ErrorKind::GoAway, Some(_)) => {
            Some(crate::cdp::ERR_HTTP2_PROTOCOL_ERROR)
        }
        _ => None,
    }
}

impl From<SendError<HttpsDialError>> for FetchError {
    fn from(error: SendError<HttpsDialError>) -> Self {
        FetchError::Http1(error)
    }
}

impl From<HttpsDialError> for FetchError {
    fn from(error: HttpsDialError) -> Self {
        FetchError::Http1(SendError::Connect(error))
    }
}

type HttpsStream = TlsStream<Tunnel<TrackedStream>>;

enum Dialed<H2 = HttpsStream> {
    Http1(Connected<HttpsStream>),
    Http2(H2),
}

struct SessionSecurity {
    chain: Option<Vec<Vec<u8>>>,
    ct: Option<tls_client::CtCompliance>,
    version: Option<u16>,
    suite: Option<u16>,
}

impl SessionSecurity {
    fn from_stream(stream: &HttpsStream) -> Self {
        Self { chain: stream.verified_chain().map(<[Vec<u8>]>::to_vec), ct: stream.certificate_transparency(),
            version: stream.tls_version(), suite: stream.cipher_suite() }
    }

    fn report(&self, cdp: &Cdp) {
        cdp.set_verified_chain(self.chain.as_deref());
        cdp.set_certificate_transparency(self.ct);
        cdp.set_tls_parameters(self.version, self.suite);
    }
}

struct DocumentSession {
    client: h2_client::Client,
    driver: smol::Task<()>,
    security: SessionSecurity,
}

#[derive(Clone, PartialEq, Eq)]
enum SessionPartition {
    Navigation,
    Resource(crate::resource_fetch::ResourcePoolKey),
}

#[derive(PartialEq, Eq)]
struct SessionKey {
    destination: Destination,
    partition: SessionPartition,
}

struct PooledOrigin {
    tls: BrowserTls,
    http2: std::cell::RefCell<Option<Rc<DocumentSession>>>,
}

impl PooledOrigin {
    fn http2(&self) -> Option<Rc<DocumentSession>> {
        let mut http2 = self.http2.borrow_mut();
        if http2.as_ref().is_some_and(|current| current.driver.is_finished()) { http2.take(); }
        http2.clone()
    }

    fn discard_http2(&self, session: &Rc<DocumentSession>) {
        let mut http2 = self.http2.borrow_mut();
        if http2.as_ref().is_some_and(|current| Rc::ptr_eq(current, session)) { http2.take(); }
    }
}

pub(crate) struct DocumentSessions {
    executor: std::rc::Weak<smol::LocalExecutor<'static>>,
    sessions: std::cell::RefCell<std::collections::VecDeque<(SessionKey, Rc<PooledOrigin>)>>,
}

impl DocumentSessions {
    pub(crate) fn new(executor: &Rc<smol::LocalExecutor<'static>>) -> Self {
        Self { executor: Rc::downgrade(executor), sessions: Default::default() }
    }

    fn origin(&self, key: SessionKey, tls: &BrowserTls) -> Rc<PooledOrigin> {
        let mut sessions = self.sessions.borrow_mut();
        let origin = match sessions.iter().position(|(cached, _)| cached == &key) {
            Some(index) => sessions.remove(index).expect("the origin was found").1,
            None => {
                if sessions.len() == crate::MAX_RETAINED_CONNECTIONS { sessions.pop_front(); }
                Rc::new(PooledOrigin { tls: tls.with_isolated_sessions(), http2: std::cell::RefCell::new(None) })
            }
        };
        sessions.push_back((key, Rc::clone(&origin)));
        origin
    }
}

enum ConnectLogPhase {
    Transport,
    Tls,
    Complete,
}

struct ConnectLogGuard<'a> {
    log: &'a NetLog,
    retained: &'a RetainedConnections,
    phase: ConnectLogPhase,
}

impl Drop for ConnectLogGuard<'_> {
    fn drop(&mut self) {
        match self.phase {
            ConnectLogPhase::Transport => {
                crate::netlog::connect_transport_cancelled(self.log, SourceType::SslConnectJob, self.retained.len() != 0);
                crate::netlog::tls_connect_failed(self.log, Some(crate::cdp::ERR_ABORTED));
            }
            ConnectLogPhase::Tls => crate::netlog::tls_connect_failed(self.log, Some(crate::cdp::ERR_ABORTED)),
            ConnectLogPhase::Complete => {}
        }
    }
}

async fn dial_https(
    egress: &SocksConnector<TrackedRelay>,
    retained: &RetainedConnections,
    relay: SocketAddr,
    tls: &BrowserTls,
    destination: &Destination,
    protocols: &[NextProto],
    negotiated: &Cell<Option<Option<NextProto>>>,
    log: &NetLog,
) -> Result<Dialed, HttpsDialError> {
    crate::netlog::connect_begin(log, relay, SourceType::SslConnectJob);
    let mut connect_log = ConnectLogGuard { log, retained, phase: ConnectLogPhase::Transport };
    let mut attempt = 1;
    let stream = loop {
        let tunnel = match egress.connect(destination).await {
            Ok(tunnel) => {
                crate::netlog::connect_transport_complete(log, SourceType::SslConnectJob);
                connect_log.phase = ConnectLogPhase::Tls;
                tunnel
            }
            Err(error) => {
                crate::netlog::connect_failed(log, SourceType::SslConnectJob, &error);
                connect_log.phase = ConnectLogPhase::Complete;
                return Err(HttpsDialError::Connect(error));
            }
        };
        crate::netlog::tls_handshake_begin(log, attempt);
        match tls.connect(tunnel, destination.host(), protocols).await {
            Ok(stream) => {
                crate::netlog::tls_handshake_complete(log, attempt);
                connect_log.phase = ConnectLogPhase::Complete;
                break stream;
            }
            Err(failure) => {
                let retry = attempt == 1 && retry_tls_handshake(&failure);
                let error = HttpsDialError::Tls(failure);
                let code = error.net_error();
                crate::netlog::tls_handshake_failed(log, attempt, code);
                // The witness retains a duplicate socket handle until the attempt ends.
                retained.release();
                if !retry {
                    crate::netlog::tls_connect_failed(log, code);
                    connect_log.phase = ConnectLogPhase::Complete;
                    return Err(error);
                }
                attempt += 1;
                crate::netlog::connect_attempt(log, relay, SourceType::SslConnectJob);
                connect_log.phase = ConnectLogPhase::Transport;
            }
        }
    };
    let protocol = stream.negotiated_protocol();
    negotiated.set(Some(protocol));
    match protocol {
        Some(NextProto::Http2) => Ok(Dialed::Http2(stream)),
        _ => Ok(Dialed::Http1(Connected { stream, liveness: Arc::new(TestLiveness), verdict: Arc::new(ConnectionVerdict::default()) })),
    }
}

fn retry_tls_handshake(failure: &TlsFailure) -> bool {
    // Chromium's SSLConnectJob still retries these errors once after removing its SHA-1 fallback.
    match failure {
        TlsFailure::Closed => true,
        TlsFailure::Transport(error) => socks_egress::NetError::from_io(error) == socks_egress::NetError::ConnectionReset,
        TlsFailure::Handshake { net_error, .. } => matches!(
            net_error,
            tls_client::NetError::SslProtocolError | tls_client::NetError::SslVersionOrCipherMismatch
        ),
        TlsFailure::Certificate(_) => false,
    }
}

fn h2_request_builder(spec: &str) -> http::request::Builder {
    let url = RequestUrl::parse(spec).expect("a canonical request URL");
    let scheme = if url.is_cryptographic() { "https" } else { "http" };
    let target = format!("{scheme}://{}{}", url.host_and_optional_port(), url.path_for_request());
    http::Request::builder()
        .method("GET")
        .version(http::Version::HTTP_2)
        .uri(target)
}

fn h2_request(spec: &str) -> http::Request<()> {
    h2_request_builder(spec)
        .header("user-agent", "manganese-assembly-witness/1")
        .header("accept", "*/*")
        .body(())
        .expect("a valid HTTP/2 request")
}

fn h2_navigation_builder(info: &http1::request::RequestInfo, prepared: &http1::client::PreparedRequest, url: &str) -> http::request::Builder {
    let mut request = h2_request_builder(url).method(info.method.as_slice());
    if let http1::request::UploadBody::Bytes(body) = &info.upload {
        request = request.header("content-length", body.len());
    }
    if let Some(value) = prepared.header(b"Pragma") { request = request.header("pragma", value); }
    if let Some(value) = prepared.header(b"Cache-Control") { request = request.header("cache-control", value); }
    for (name, value) in &info.caller_headers {
        request = request.header(name.as_slice(), value.as_slice());
    }
    if let Some(referrer) = &info.referrer {
        request = request.header("referer", referrer);
    }
    request = request.header("accept-encoding", prepared.header(b"Accept-Encoding").expect("the request advertises encodings"))
        .header("accept-language", &info.accept_language[..]);
    if let Some(value) = prepared.header(b"Cookie") { request = request.header("cookie", value); }
    request.header("priority", "u=0, i")
}

#[derive(Debug)]
pub struct HttpsFetch {
    pub outcome: Result<Vec<u8>, FetchError>,
    pub negotiated: Option<Option<NextProto>>,
}

/// A received HTTP response, with field values retained as bytes.
#[derive(PartialEq, Eq)]
pub struct NetworkResponse {
    /// The status code received from the peer.
    pub status: i32,
    /// The received field names and values, including repeated fields.
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    /// The complete response body.
    pub body: Vec<u8>,
}

impl std::fmt::Debug for NetworkResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkResponse").field("status", &self.status)
            .field("header_count", &self.headers.len()).field("body_len", &self.body.len()).finish()
    }
}

impl NetworkResponse {
    pub(crate) fn head_only(status: i32, headers: &[(&[u8], &[u8])]) -> Self {
        let headers = headers.iter().map(|(name, value)| (name.to_vec(), value.to_vec())).collect();
        Self { status, headers, body: Vec::new() }
    }
}

/// The result and ALPN observation of a cancellable HTTPS request.
#[derive(Debug)]
pub struct HttpsResponseFetch {
    /// The complete response or the reason the request ended.
    pub outcome: Result<NetworkResponse, FetchError>,
    /// ALPN selection if a TLS connection completed.
    pub negotiated: Option<Option<NextProto>>,
}

impl HttpsResponseFetch {
    fn body_only(self) -> HttpsFetch {
        HttpsFetch { outcome: self.outcome.map(|response| response.body), negotiated: self.negotiated }
    }
}

fn body_error(error: SendError) -> FetchError {
    FetchError::Http1(error.map_connect(HttpsDialError::Connect))
}

pub fn https_fetch_through(relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str, tls: &BrowserTls) -> HttpsFetch {
    https_fetch_through_traced(relay, counter, url, tls, &NetLog::disabled(), &Cdp::disabled())
}

pub fn https_fetch_through_logged(relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str, tls: &BrowserTls, log: &NetLog) -> HttpsFetch {
    https_fetch_through_traced(relay, counter, url, tls, log, &Cdp::disabled())
}

fn fetch_error_text(error: &FetchError) -> String {
    crate::cdp::error_text(error.net_error().unwrap_or(crate::cdp::ERR_FAILED))
}

pub fn https_fetch_through_traced(
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    url: &str,
    tls: &BrowserTls,
    log: &NetLog,
    cdp: &Cdp,
) -> HttpsFetch {
    smol::block_on(https_request_through(relay, counter, url, tls, log, cdp, HttpsRequest::Transaction, None)).body_only()
}

/// Runs a top-level navigation through SOCKS and verified TLS, tracing the negotiated HTTP protocol.
pub fn https_navigate_through_traced(
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    url: &str,
    tls: &BrowserTls,
    log: &NetLog,
    cdp: &Cdp,
) -> HttpsFetch {
    smol::block_on(https_request_through(relay, counter, url, tls, log, cdp, HttpsRequest::Navigation, None)).body_only()
}

/// The source of a fixed-length form navigation.
#[derive(Clone, Copy)]
pub enum FormSource<'a> {
    /// A form submitted from an opaque document without user activation.
    Opaque,
    /// A user-activated form submitted from a same-origin HTTPS document.
    SameOriginActivated {
        /// The canonical URL of the source document.
        document_url: &'a str,
    },
}

impl std::fmt::Debug for FormSource<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Opaque => "Opaque",
            Self::SameOriginActivated { .. } => "SameOriginActivated",
        })
    }
}

/// The URL, source, media type, and buffered body for a fixed-length HTTPS POST.
pub struct HttpsPost<'a> {
    /// A canonical HTTPS URL.
    pub url: &'a str,
    /// The document and activation that initiated the form submission.
    pub source: FormSource<'a>,
    /// The value to send in Content-Type.
    pub content_type: &'a str,
    /// The request body bytes.
    pub body: &'a [u8],
}

impl std::fmt::Debug for HttpsPost<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpsPost").field("source", &self.source).field("body_len", &self.body.len()).finish_non_exhaustive()
    }
}

/// Sends a fixed-length form POST through SOCKS and verified TLS,
/// using the protocol selected by ALPN.
///
/// The client can replay the buffered upload when the peer explicitly rejects
/// the H2 attempt before response headers.
///
/// Invalid destinations, sources and media type field values fail before any tunnel is opened.
pub fn https_post_through_traced(
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    post: HttpsPost<'_>,
    tls: &BrowserTls,
    log: &NetLog,
    cdp: &Cdp,
) -> HttpsFetch {
    if let Err(error) = validate_post(&post) {
        return invalid_form(error).body_only();
    }
    smol::block_on(https_request_through(relay, counter, post.url, tls, log, cdp, HttpsRequest::Post(post), None)).body_only()
}

fn validate_post(post: &HttpsPost<'_>) -> Result<(), InvalidForm> {
    if !canonical_https_target(post.url) {
        return Err(InvalidForm::Target);
    }
    if http::HeaderValue::from_str(post.content_type).is_err() {
        return Err(InvalidForm::ContentType);
    }
    Ok(())
}

pub(crate) fn canonical_https_target(url: &str) -> bool {
    url.parse::<http::Uri>().is_ok_and(|uri| {
        uri.scheme_str() == Some("https")
            && uri.authority().is_some_and(|authority| !authority.as_str().contains('@'))
    }) && RequestUrl::parse(url).is_ok()
}

fn invalid_form(error: InvalidForm) -> HttpsResponseFetch {
    HttpsResponseFetch { outcome: Err(FetchError::InvalidForm(error)), negotiated: None }
}

/// An HTTPS Fetch request head and a reader for a body with no fixed length.
pub struct HttpsStreamedRequest<'a> {
    /// The absolute, canonical HTTPS request head. Caller headers are used as supplied.
    pub head: http::Request<()>,
    /// Reads the body incrementally. EOF ends the request.
    pub body: &'a mut (dyn futures_io::AsyncRead + Unpin),
}

impl std::fmt::Debug for HttpsStreamedRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpsStreamedRequest").field("method", self.head.method()).finish_non_exhaustive()
    }
}

/// Sends a streamed request through SOCKS and verified TLS with H2 ALPN.
///
/// The reader is consumed once. A streaming request creates one CDP Fetch lifecycle.
///
/// Invalid targets and heads with Content-Length fail before any tunnel is opened.
pub fn https_streamed_request_through_traced(
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    streamed: HttpsStreamedRequest<'_>,
    tls: &BrowserTls,
    log: &NetLog,
    cdp: &Cdp,
) -> HttpsFetch {
    let url = streamed.head.uri().to_string();
    if let Err(error) = validate_streamed(&streamed) {
        return HttpsFetch { outcome: Err(FetchError::StreamedUpload(error)), negotiated: None };
    }
    smol::block_on(https_request_through(relay, counter, &url, tls, log, cdp, HttpsRequest::Streamed(streamed), None)).body_only()
}

fn validate_streamed(streamed: &HttpsStreamedRequest<'_>) -> Result<(), StreamingUploadFailure> {
    let uri = streamed.head.uri();
    let url = uri.to_string();
    if uri.scheme_str() != Some("https")
        || uri.authority().is_some_and(|authority| authority.as_str().contains('@'))
        || RequestUrl::parse(&url).is_err()
    {
        Err(StreamingUploadFailure::InvalidTarget)
    } else if streamed.head.headers().contains_key(http::header::CONTENT_LENGTH) {
        Err(StreamingUploadFailure::ContentLength)
    } else {
        Ok(())
    }
}

/// A request using the normal verified HTTPS connection and response path.
pub enum CancellableHttpsRequest<'a> {
    /// A witness transaction using its existing request headers.
    Transaction(&'a str),
    /// A top-level navigation.
    Navigation(&'a str),
    /// A buffered form navigation.
    Form(HttpsPost<'a>),
    /// An H2 request with a caller-provided streaming body.
    Streamed(HttpsStreamedRequest<'a>),
}

impl std::fmt::Debug for CancellableHttpsRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transaction(_) => f.write_str("Transaction"),
            Self::Navigation(_) => f.write_str("Navigation"),
            Self::Form(post) => f.debug_tuple("Form").field(post).finish(),
            Self::Streamed(post) => f.debug_tuple("Streamed").field(post).finish(),
        }
    }
}

/// Executes a request until it completes, the deadline fires, or its producer closes.
///
/// A fired deadline wins if it and the request are ready in the same poll. The
/// request future, connection tasks and retained sockets are dropped before return.
/// Invalid requests fail before a CDP lifecycle begins.
/// Dropping a polled request also closes its resources and cancels its CDP lifecycle.
/// The future runs on a local executor and is not `Send`.
///
/// An enabled CDP recorder belongs to one request. Use a fresh recorder for each call.
pub async fn https_request_cancellable(
    relay: SocketAddr, counter: Arc<ConnectionCounter>, request: CancellableHttpsRequest<'_>,
    tls: &BrowserTls, deadline: Deadline, log: &NetLog, cdp: &Cdp,
) -> HttpsResponseFetch {
    match request {
        CancellableHttpsRequest::Transaction(url) | CancellableHttpsRequest::Navigation(url)
            if !canonical_https_target(url) => {
            HttpsResponseFetch { outcome: Err(FetchError::InvalidTarget), negotiated: None }
        }
        CancellableHttpsRequest::Transaction(url) => Box::pin(https_request_through(relay, counter, url, tls, log, cdp, HttpsRequest::Transaction, Some(deadline))).await,
        CancellableHttpsRequest::Navigation(url) => Box::pin(https_request_through(relay, counter, url, tls, log, cdp, HttpsRequest::Navigation, Some(deadline))).await,
        CancellableHttpsRequest::Form(post) => {
            if let Err(error) = validate_post(&post) {
                return invalid_form(error);
            }
            Box::pin(https_request_through(relay, counter, post.url, tls, log, cdp, HttpsRequest::Post(post), Some(deadline))).await
        }
        CancellableHttpsRequest::Streamed(streamed) => {
            if let Err(error) = validate_streamed(&streamed) {
                return HttpsResponseFetch { outcome: Err(FetchError::StreamedUpload(error)), negotiated: None };
            }
            let url = streamed.head.uri().to_string();
            Box::pin(https_request_through(relay, counter, &url, tls, log, cdp, HttpsRequest::Streamed(streamed), Some(deadline))).await
        }
    }
}

pub(crate) async fn https_navigation(
    relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str,
    tls: &BrowserTls, sessions: &DocumentSessions, headers: crate::DocumentHeaders, log: &NetLog, cdp: &Cdp,
    head_gate: &crate::resource_fetch::ResponseHeadGate<'_>,
) -> HttpsResponseFetch {
    if !canonical_https_target(url) {
        return HttpsResponseFetch { outcome: Err(FetchError::InvalidTarget), negotiated: None };
    }
    https_request_through(relay, counter, url, tls, log, cdp, HttpsRequest::Document(headers, sessions, head_gate), None).await
}

pub(crate) async fn https_resource(
    relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str, info: &http1::request::RequestInfo,
    tls: &BrowserTls, pool: Option<(&DocumentSessions, &crate::resource_fetch::ResourcePoolKey)>,
    head_gate: &crate::resource_fetch::ResponseHeadGate<'_>, cdp: &Cdp,
) -> Result<NetworkResponse, FetchError> {
    if !canonical_https_target(url) { return Err(FetchError::InvalidTarget); }
    let request = HttpsRequest::Resource { info, head_gate, pool };
    Box::pin(https_request_through(relay, counter, url, tls, &NetLog::disabled(), cdp, request, None)).await.outcome
}

pub(crate) async fn https_isolated_document(relay: SocketAddr, counter: Arc<ConnectionCounter>, url: &str,
    tls: &BrowserTls, sessions: &DocumentSessions, info: &http1::request::RequestInfo, log: &NetLog, cdp: &Cdp) -> HttpsResponseFetch {
    if !canonical_https_target(url) {
        return HttpsResponseFetch { outcome: Err(FetchError::InvalidTarget), negotiated: None };
    }
    https_request_through(relay, counter, url, tls, log, cdp, HttpsRequest::IsolatedDocument(info, sessions), None).await
}

enum HttpsRequest<'a> {
    Transaction,
    Navigation,
    Document(crate::DocumentHeaders, &'a DocumentSessions, &'a crate::resource_fetch::ResponseHeadGate<'a>),
    IsolatedDocument(&'a http1::request::RequestInfo, &'a DocumentSessions),
    Resource { info: &'a http1::request::RequestInfo, head_gate: &'a crate::resource_fetch::ResponseHeadGate<'a>,
        pool: Option<(&'a DocumentSessions, &'a crate::resource_fetch::ResourcePoolKey)> },
    Post(HttpsPost<'a>),
    Streamed(HttpsStreamedRequest<'a>),
}

pub(crate) struct CdpRequestGuard<'a>(Option<&'a Cdp>);

impl<'a> CdpRequestGuard<'a> {
    pub(crate) fn new(cdp: &'a Cdp) -> Self { Self(Some(cdp)) }
    pub(crate) fn disarm(&mut self) { self.0.take(); }
}

impl Drop for CdpRequestGuard<'_> {
    fn drop(&mut self) {
        if let Some(cdp) = self.0 { cdp.cancel_if_pending(); }
    }
}

async fn https_request_through(
    relay: SocketAddr,
    counter: Arc<ConnectionCounter>,
    url: &str,
    tls: &BrowserTls,
    log: &NetLog,
    cdp: &Cdp,
    mut kind: HttpsRequest<'_>,
    deadline: Option<Deadline>,
) -> HttpsResponseFetch {
    let executor = smol::LocalExecutor::new();
    let body_mode = if matches!(kind, HttpsRequest::Document(..) | HttpsRequest::IsolatedDocument(..) | HttpsRequest::Resource { .. }) { crate::content_decoding::BodyMode::Document } else { crate::content_decoding::BodyMode::Raw };
    let (mut info, head_gate) = match &kind {
        HttpsRequest::Resource { info, head_gate, .. } => ((*info).clone(), Some(*head_gate)),
        HttpsRequest::IsolatedDocument(info, _) => ((*info).clone(), None),
        HttpsRequest::Document(_, _, head_gate) => (crate::navigation_request_info(url), Some(*head_gate)),
        _ => (crate::navigation_request_info(url), None),
    };
    let cache = match &kind {
        HttpsRequest::Document(headers, ..) => headers.cache.clone(),
        _ => None,
    };
    let sessions = match &mut kind {
        HttpsRequest::Document(headers, sessions, _) => { headers.apply(&mut info); Some((*sessions, SessionPartition::Navigation)) }
        HttpsRequest::IsolatedDocument(_, sessions) => Some((*sessions, SessionPartition::Navigation)),
        HttpsRequest::Resource { pool, .. } => pool.map(|(sessions, key)| (sessions, SessionPartition::Resource(key.clone()))),
        _ => None,
    };
    if let HttpsRequest::Post(post) = &kind {
        info.method = b"POST".to_vec();
        info.upload = http1::request::UploadBody::Bytes(post.body.to_vec());
        info.cache_load = http1::request::CacheLoad::ValidateCache;
        let (origin, site, activated) = match post.source {
            FormSource::Opaque => ("null".to_owned(), b"cross-site".as_slice(), false),
            FormSource::SameOriginActivated { document_url } => {
                let Ok(source) = RequestUrl::parse(document_url) else {
                    return invalid_form(InvalidForm::Source);
                };
                if source.scheme() != info.url.scheme() || source.host_and_optional_port() != info.url.host_and_optional_port() {
                    return invalid_form(InvalidForm::Source);
                }
                let origin = format!("https://{}", source.host_and_optional_port());
                let referrer = format!("{origin}{}", source.path_for_request());
                if referrer.parse::<http::Uri>().is_err() {
                    return invalid_form(InvalidForm::Source);
                }
                info.referrer = Some(referrer);
                (origin, b"same-origin".as_slice(), true)
            }
        };
        let headers = &mut info.caller_headers;
        let user_agent = headers.iter().position(|(name, _)| name.eq_ignore_ascii_case(b"User-Agent")).expect("navigation has a user agent");
        headers.insert(user_agent, (b"Content-Type".to_vec(), post.content_type.as_bytes().to_vec()));
        let accept = headers.iter().position(|(name, _)| name.eq_ignore_ascii_case(b"Accept")).expect("navigation has an accept header");
        headers.insert(accept, (b"Origin".to_vec(), origin.into_bytes()));
        if !activated {
            headers.retain(|(name, _)| !name.eq_ignore_ascii_case(b"Sec-Fetch-User"));
        }
        let fetch_site = headers.iter_mut().find(|(name, _)| name.eq_ignore_ascii_case(b"Sec-Fetch-Site")).expect("HTTPS navigation has fetch metadata");
        fetch_site.1 = site.to_vec();
    }
    let Ok(mut request) = http1::client::PreparedRequest::new(&info) else {
        return HttpsResponseFetch { outcome: Err(FetchError::InvalidTarget), negotiated: None };
    };
    let negotiated = Cell::new(None);
    let exchange = HttpsExchange { relay, counter: &counter, url, tls, log, executor: &executor, negotiated: &negotiated };
    let outcome = executor.run(async {
        let mut cdp_guard = CdpRequestGuard::new(cdp);
        let authorized = match &kind {
            HttpsRequest::Streamed(streamed) => {
                cdp.fetch_request_will_be_sent(streamed.head.method().as_str(), url);
                false
            }
            _ => cdp.document_request(url, &mut info, &mut request).await?,
        };
        let cache = cache.as_ref().filter(|_| !authorized && !cdp.intercepts_authentication());
        let pending = match crate::document_cache::lookup(cache, url, &mut info, &mut request, cdp).await {
            crate::document_cache::Lookup::Hit(response) => return Ok(response),
            crate::document_cache::Lookup::Reading(reader) => return reader.receive(cdp).await,
            crate::document_cache::Lookup::Fetch(pending) => pending,
            crate::document_cache::Lookup::Repair(repair) => {
                let HttpsRequest::Document(_, sessions, gate) = &kind else { unreachable!("a repair belongs to a cached document"); };
                let (sessions, gate) = (*sessions, *gate);
                let exchange = &exchange;
                let result = repair.deliver(&info, cdp, |info| async move {
                    let private = Cdp::recording_identity();
                    let request = http1::client::PreparedRequest::new(&info).map_err(|_| FetchError::InvalidTarget)?;
                    let mut kind = HttpsRequest::IsolatedDocument(&info, sessions);
                    let response = Box::pin(exchange.send(&mut kind, &info, &request, Some((sessions, SessionPartition::Navigation)),
                        crate::content_decoding::BodyMode::Document, Some(gate), &private)).await?;
                    let identity = private.take_response_identity().ok_or(FetchError::InvalidTarget)?;
                    Ok(crate::document_cache::RangeReply { response, identity, transferred: private.transport_length().unwrap_or(0) })
                }).await?;
                if let Some(response) = result { return Ok(response); }
                None
            }
        };
        if pending.as_ref().is_some_and(crate::document_cache::Pending::writes_disk) { cdp.capture_cache_body(); }
        let fetch = Box::pin(exchange.send(&mut kind, &info, &request, sessions, body_mode, head_gate, cdp));
        let outcome = if let Some(deadline) = deadline {
            let cancel = async {
                match deadline.wait().await {
                    Ok(_) => Err(FetchError::Cancelled),
                    Err(_) => Err(FetchError::CancellationSourceClosed),
                }
            };
            let result = smol::future::or(cancel, fetch).await;
            match &result {
                Err(FetchError::Cancelled) => cdp.loading_failed(&crate::cdp::error_text(crate::cdp::ERR_ABORTED), true),
                Err(FetchError::CancellationSourceClosed) => cdp.loading_failed(&crate::cdp::error_text(crate::cdp::ERR_FAILED), false),
                _ => {}
            }
            result
        } else {
            fetch.await
        };
        if outcome.is_ok() && cdp.has_auth_retry() { cdp_guard.disarm(); }
        match (outcome, pending) {
            (Ok(response), Some(write)) => Ok(write.finish(response, cdp.take_encoded_body(), cdp)),
            (Err(error), Some(write)) => {
                if let Some(body) = cdp.take_truncated_body() { write.store_truncated(body); }
                Err(error)
            }
            (outcome, None) => outcome,
        }
    }).await;
    HttpsResponseFetch { outcome, negotiated: negotiated.get() }
}

struct HttpsExchange<'a, 'tasks> {
    relay: SocketAddr,
    counter: &'a Arc<ConnectionCounter>,
    url: &'a str,
    tls: &'a BrowserTls,
    log: &'a NetLog,
    executor: &'a smol::LocalExecutor<'tasks>,
    negotiated: &'a Cell<Option<Option<NextProto>>>,
}

impl HttpsExchange<'_, '_> {
    async fn send(&self, kind: &mut HttpsRequest<'_>, info: &http1::request::RequestInfo, request: &http1::client::PreparedRequest,
        sessions: Option<(&DocumentSessions, SessionPartition)>, body_mode: crate::content_decoding::BodyMode,
        head_gate: Option<&crate::resource_fetch::ResponseHeadGate<'_>>, cdp: &Cdp) -> Result<NetworkResponse, FetchError> {
        let Self { relay, counter, url, tls, log, executor, negotiated } = *self;
        let retained = RetainedConnections::default();
        let egress = egress(relay, Arc::clone(counter), &retained);
        let tasks = std::cell::RefCell::new(Vec::new());
        let spawn = |future: Pin<Box<dyn Future<Output = ()>>>| {
            tasks.borrow_mut().push(executor.spawn(future));
        };
        let close_attempt = || {
            tasks.borrow_mut().clear();
            retained.release();
        };
        let mut protocols: &[NextProto] = &CHROMIUM_PROTOCOLS;
        crate::netlog::proxy_resolution(log, relay);
        let mut misdirection = Misdirection::Retry;
        let mut h2_session_id = 0;
        let mut unprocessed_retries = 0;
        let mut retry_unprocessed = || {
            if unprocessed_retries >= MAX_H2_UNPROCESSED_RETRIES {
                return false;
            }
            unprocessed_retries += 1;
            log.event(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_RESTART_AFTER_ERROR",
                &[("net_error", Param::Int(i64::from(crate::cdp::ERR_HTTP2_SERVER_REFUSED_STREAM)))]);
            true
        };
        loop {
            let destination = request.destination();
            let pool = sessions.as_ref().map(|(owner, partition)| {
                let key = SessionKey { destination: destination.clone(), partition: partition.clone() };
                (*owner, owner.origin(key, tls))
            });
            let cached = pool.as_ref().filter(|_| protocols.contains(&NextProto::Http2)).and_then(|(_, origin)| origin.http2());
            let reused = cached.is_some();
            let dialed = if let Some(session) = cached {
                negotiated.set(Some(Some(NextProto::Http2)));
                Dialed::Http2(session)
            } else {
                let connection_tls = pool.as_ref().map_or(tls, |(_, origin)| &origin.tls);
                match dial_https(&egress, &retained, relay, connection_tls, &destination, protocols, negotiated, log).await {
                    Ok(Dialed::Http1(connected)) => {
                        SessionSecurity::from_stream(&connected.stream).report(cdp);
                        Dialed::Http1(connected)
                    }
                    Ok(Dialed::Http2(stream)) => {
                        let security = SessionSecurity::from_stream(&stream);
                        let (client, connection) = match h2_client::connect(stream).await {
                            Ok(connected) => connected,
                            Err(error) => {
                                let error = FetchError::Http1(SendError::Connect(HttpsDialError::Http2(error)));
                                cdp.loading_failed(&fetch_error_text(&error), false);
                                return Err(error);
                            }
                        };
                        let drive = async move { let _ = connection.await; };
                        let driver = match &pool {
                            Some((pool, _)) => pool.executor.upgrade().expect("document requests run on the service executor").spawn(drive),
                            None => executor.spawn(drive),
                        };
                        let session = Rc::new(DocumentSession { client, driver, security });
                        if let Some((_, origin)) = &pool { origin.http2.replace(Some(Rc::clone(&session))); }
                        Dialed::Http2(session)
                    }
                    Err(error) => {
                        let error = FetchError::from(error);
                        cdp.loading_failed(&fetch_error_text(&error), false);
                        return Err(error);
                    }
                }
            };
            match dialed {
                Dialed::Http1(_) if matches!(kind, HttpsRequest::Streamed(_)) => {
                    let error = FetchError::StreamedUpload(StreamingUploadFailure::Alpn);
                    cdp.loading_failed(&fetch_error_text(&error), false);
                    return Err(error);
                }
                Dialed::Http1(connected) => {
                    let wire = request.wire_bytes();
                    crate::netlog::request_body(log, &wire);
                    crate::netlog::request_sent(log, &wire);
                    log.begin(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_HEADERS");
                    let mut response = match client::send_attempt(request, connected, misdirection, &spawn).await {
                        Ok(client::Attempt::Response(response)) => response,
                        Ok(client::Attempt::Misdirected) => {
                            log.end(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_HEADERS");
                            log.event(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_RESTART_MISDIRECTED_REQUEST", &[]);
                            misdirection = Misdirection::Accept;
                            close_attempt();
                            continue;
                        }
                        Err(error) => {
                            let error = FetchError::from(error.map_connect(|never| match never {}));
                            cdp.loading_failed(&fetch_error_text(&error), false);
                            return Err(error);
                        }
                    };
                    crate::netlog::response_headers(log, &response.headers);
                    log.end(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_HEADERS");
                    if let Some(gate) = head_gate {
                        let status = response.headers.response_code();
                        let headers = response.headers.header_lines();
                        match gate(status, &headers).resolve().await {
                            crate::resource_fetch::HeadAction::Read => {}
                            crate::resource_fetch::HeadAction::Finish => return Ok(NetworkResponse::head_only(status, &headers)),
                            crate::resource_fetch::HeadAction::Reject => return Err(FetchError::Http1(SendError::Net(http1::net_error::NetError::Failed))),
                        }
                    }
                    match cdp.http1_head_decision(&response.headers).await {
                        crate::resource_fetch::HeadAction::Read => {}
                        crate::resource_fetch::HeadAction::Finish => return Ok(NetworkResponse::head_only(response.headers.response_code(), &response.headers.header_lines())),
                        crate::resource_fetch::HeadAction::Reject => return Err(FetchError::Http1(SendError::Net(http1::net_error::NetError::Failed))),
                    }
                    let mut body = Vec::new();
                    let mut transferred = 0;
                    loop {
                        log.begin(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_BODY");
                        let next = response.next_chunk().await;
                        log.end(SourceType::UrlRequest, 1, "HTTP_TRANSACTION_READ_BODY");
                        match next {
                            Some(Ok(chunk)) => {
                                transferred += chunk.len();
                                cdp.receive_chunk(&chunk, &mut body).await.map_err(body_error)?;
                            }
                            Some(Err(error)) => {
                                if matches!(error, SendError::Net(http1::net_error::NetError::ContentLengthMismatch))
                                    && !response.headers.has_header(b"content-encoding") {
                                    cdp.preserve_truncated_body(response.headers.response_code(), body);
                                }
                                let error = body_error(error);
                                cdp.loading_failed(&fetch_error_text(&error), false);
                                return Err(error);
                            }
                            None => break,
                        }
                    }
                    let encoded_length = crate::cdp::encoded_data_length(&response.headers, transferred);
                    let body = match cdp.decode_body(body_mode, response.headers.response_code(), &response.headers.header_lines(), body).await {
                        Ok(body) => body,
                        Err(()) => {
                            let error = FetchError::Http1(SendError::Net(http1::net_error::NetError::ContentDecodingFailed));
                            cdp.loading_failed(&fetch_error_text(&error), false);
                            return Err(error);
                        }
                    };
                    cdp.finish_download().await;
                    cdp.body_finished(encoded_length, &response.headers.header_lines(), &body);
                    let headers = response.headers.header_lines().into_iter()
                        .map(|(name, value)| (name.to_vec(), value.to_vec())).collect();
                    return Ok(NetworkResponse { status: response.headers.response_code(), headers, body });
                }
                Dialed::Http2(session) => {
                    session.security.report(cdp);
                    let client = &session.client;
                    h2_session_id += 1;
                    crate::netlog::h2_session_begin(log, h2_session_id, destination.host());
                    if let HttpsRequest::Streamed(streamed) = kind {
                        return match send_h2_streamed(client, streamed, log, h2_session_id).await {
                            Ok((response, stream_id)) => {
                                let accepted = streamed.head.headers().get(http::header::ACCEPT_ENCODING).map_or(&[][..], http::HeaderValue::as_bytes);
                                complete_h2_response(response, accepted, stream_id, h2_session_id, log, cdp, body_mode, head_gate).await
                            }
                            Err(error) => {
                                cdp.loading_failed(&fetch_error_text(&error), false);
                                crate::netlog::h2_session_close(log, h2_session_id);
                                Err(error)
                            }
                        };
                    }
                    let (request, priority) = match &kind {
                        HttpsRequest::Transaction => (h2_request(url).map(|()| Default::default()), h2_client::RequestPriority::DEFAULT),
                        HttpsRequest::Navigation | HttpsRequest::Document(..) | HttpsRequest::IsolatedDocument(..) => (
                            h2_navigation_builder(info, request, url).body(Default::default()).expect("a valid HTTP/2 navigation"),
                            h2_client::RequestPriority::Highest,
                        ),
                        HttpsRequest::Post(post) => (
                            h2_navigation_builder(info, request, url)
                                .body(post.body.to_vec().into()).expect("a valid HTTP/2 POST"),
                            h2_client::RequestPriority::Highest,
                        ),
                        HttpsRequest::Resource { .. } => {
                            let body = match &info.upload {
                                http1::request::UploadBody::Bytes(body) => body.clone().into(),
                                _ => Default::default(),
                            };
                            let request = h2_navigation_builder(info, request, url).body(body)
                                .map_err(|_| FetchError::InvalidTarget)?;
                            (request, h2_client::RequestPriority::DEFAULT)
                        }
                        HttpsRequest::Streamed(_) => unreachable!("streaming requests use the send half"),
                    };
                    let open = async {
                        loop {
                            let pending = client.start_request_with_body(request.clone(), priority).await?;
                            let stream_id = pending.stream_id();
                            let end = if request.body().is_empty() { H2RequestEnd::Headers } else { H2RequestEnd::Data };
                            crate::netlog::h2_request_sent(log, h2_session_id, &request, priority.wire_weight(), stream_id, end);
                            match pending.response().await {
                                Ok(response) => break Ok((response, stream_id)),
                                Err(error) if error.kind() == h2_client::ErrorKind::StreamReset
                                    && error.reason() == Some(H2_REFUSED_STREAM)
                                    && retry_unprocessed() => {}
                                Err(error) => break Err(error),
                            }
                        }
                    };
                    let (response, stream_id) = match open.await {
                        Ok(opened) => opened,
                        Err(error) if (h2_unprocessed_goaway(&error) || (reused && error.kind() == h2_client::ErrorKind::Closed))
                            && retry_unprocessed() =>
                        {
                            crate::netlog::h2_session_close(log, h2_session_id);
                            if let Some((_, origin)) = &pool { origin.discard_http2(&session); }
                            close_attempt();
                            continue;
                        }
                        Err(error) if h2_http1_required(&error) => {
                            protocols = &HTTP1_ONLY;
                            crate::netlog::h2_session_close(log, h2_session_id);
                            if let Some((_, origin)) = &pool { origin.discard_http2(&session); }
                            close_attempt();
                            continue;
                        }
                        Err(error) => {
                            if error.is_peer_goaway() {
                                if let Some((_, origin)) = &pool { origin.discard_http2(&session); }
                                crate::netlog::h2_session_close(log, h2_session_id);
                            }
                            let error = FetchError::Http2(error);
                            cdp.loading_failed(&fetch_error_text(&error), false);
                            return Err(error);
                        }
                    };
                    let accepted = request.headers().get(http::header::ACCEPT_ENCODING).map_or(&[][..], http::HeaderValue::as_bytes);
                    return complete_h2_response(response, accepted, stream_id, h2_session_id, log, cdp, body_mode, head_gate).await;
                }
            }
        }
    }
}

async fn complete_h2_response(
    mut response: h2_client::Response,
    accept_encoding: &[u8],
    stream_id: u32,
    h2_session_id: usize,
    log: &NetLog,
    cdp: &Cdp,
    mode: crate::content_decoding::BodyMode,
    head_gate: Option<&crate::resource_fetch::ResponseHeadGate<'_>>,
) -> Result<NetworkResponse, FetchError> {
    crate::netlog::h2_response(log, h2_session_id, response.status(), stream_id);
    let mime_type = crate::cdp::media_type(response.headers().get(http::header::CONTENT_TYPE).map(|value| value.as_bytes()).unwrap_or_default());
    let headers: Vec<(&[u8], &[u8])> = response.headers().iter().map(|(name, value)| (name.as_str().as_bytes(), value.as_bytes())).collect();
    let status = i32::from(response.status());
    let encoding = response.headers().get_all(http::header::CONTENT_ENCODING).iter().map(http::HeaderValue::as_bytes).collect::<Vec<_>>().join(&b',');
    let redirect = http1::redirect::is_redirect_status(status) && response.headers().get_all(http::header::LOCATION).iter()
        .any(|value| !http1::http_util::trim_lws(value.as_bytes()).is_empty());
    if !http1::http_util::content_encodings_valid(accept_encoding, &encoding, redirect) {
        let error = FetchError::Http1(SendError::Net(http1::net_error::NetError::ContentDecodingFailed));
        cdp.loading_failed(&fetch_error_text(&error), false);
        crate::netlog::h2_session_close(log, h2_session_id);
        return Err(error);
    }
    let action = match head_gate {
        Some(gate) => gate(status, &headers).resolve().await,
        None => crate::resource_fetch::HeadAction::Read,
    };
    let action = match action {
        crate::resource_fetch::HeadAction::Read => cdp.response_head_decision(status, &mime_type, "h2", "", &headers).await,
        action => action,
    };
    match action {
        crate::resource_fetch::HeadAction::Read => {}
        crate::resource_fetch::HeadAction::Finish => {
            crate::netlog::h2_session_close(log, h2_session_id);
            return Ok(NetworkResponse::head_only(status, &headers));
        }
        crate::resource_fetch::HeadAction::Reject => {
            crate::netlog::h2_session_close(log, h2_session_id);
            return Err(FetchError::Http1(SendError::Net(http1::net_error::NetError::Failed)));
        }
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.next_chunk().await {
        match chunk {
            Ok(chunk) => cdp.receive_chunk(&chunk, &mut body).await.map_err(body_error)?,
            Err(error) if error.kind() == h2_client::ErrorKind::StreamReset
                && error.reason() == Some(H2_NO_ERROR) => break,
            Err(error) => {
                let error = FetchError::Http2(error);
                cdp.loading_failed(&fetch_error_text(&error), false);
                return Err(error);
            }
        }
    }
    let encoded_bytes = usize::try_from(response.encoded_data_length())
        .expect("the transfer size fits the x86-64 target");
    let headers: Vec<(&[u8], &[u8])> = response.headers().iter().map(|(name, value)| (name.as_str().as_bytes(), value.as_bytes())).collect();
    let body = match cdp.decode_body(mode, i32::from(response.status()), &headers, body).await {
        Ok(body) => body,
        Err(()) => {
            let error = FetchError::Http1(SendError::Net(http1::net_error::NetError::ContentDecodingFailed));
            cdp.loading_failed(&fetch_error_text(&error), false);
            crate::netlog::h2_session_close(log, h2_session_id);
            return Err(error);
        }
    };
    cdp.finish_download().await;
    cdp.body_finished(encoded_bytes, &headers, &body);
    crate::netlog::h2_session_close(log, h2_session_id);
    let headers = response.headers().iter().map(|(name, value)| (name.as_str().as_bytes().to_vec(), value.as_bytes().to_vec())).collect();
    Ok(NetworkResponse { status: i32::from(response.status()), headers, body })
}

async fn send_h2_streamed(
    client: &h2_client::Client,
    streamed: &mut HttpsStreamedRequest<'_>,
    log: &NetLog,
    session_id: usize,
) -> Result<(h2_client::Response, u32), FetchError> {
    let priority = h2_client::RequestPriority::Medium;
    let (pending, mut upload) = client.start_streaming_request(streamed.head.clone(), priority).await.map_err(FetchError::Http2)?;
    let stream_id = pending.stream_id();
    crate::netlog::h2_request_sent(log, session_id, &streamed.head, priority.wire_weight(), stream_id, H2RequestEnd::Data);

    let send = async {
        let mut buffer = [0; 16_384];
        loop {
            let count = smol::io::AsyncReadExt::read(&mut *streamed.body, &mut buffer).await
                .map_err(|error| FetchError::StreamedUpload(StreamingUploadFailure::Read(error)))?;
            if count == 0 {
                break;
            }
            upload.send(buffer[..count].to_vec().into()).await
                .map_err(|error| FetchError::StreamedUpload(StreamingUploadFailure::Send(error)))?;
        }
        upload.finish().map_err(|error| FetchError::StreamedUpload(StreamingUploadFailure::Send(error)))
    };
    let head = async { pending.response().await.map_err(FetchError::Http2) };
    let ((), response) = smol::future::try_zip(send, head).await?;
    Ok((response, stream_id))
}

pub fn https_fetch(relay: &crate::Relay, tls: &BrowserTls) -> HttpsFetch {
    https_fetch_through(relay.address(), relay.counter().clone(), HTTPS_URL, tls)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    TlsHandshake,
    ResponseHeaders,
    ResponseBody,
}

#[derive(Debug)]
pub struct HttpsCancellation {
    pub outcome: &'static str,
    pub active_connections: usize,
    pub retained_connections: usize,
    pub peer_closed: bool,
    pub relay_timed_out: bool,
    pub request_seen: bool,
}

pub fn cancel_https(phase: Phase) -> HttpsCancellation {
    cancel_https_traced(phase, &Cdp::disabled())
}

pub fn cancel_https_traced(phase: Phase, cdp: &Cdp) -> HttpsCancellation {
    let (signal_tx, signal_rx) = channel::bounded(1);
    let (observed_tx, observed_rx) = channel::bounded(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    let script = match phase {
        Phase::TlsHandshake => OriginScript::StallHandshake { hello_seen: signal_tx, observed: observed_tx },
        Phase::ResponseHeaders => OriginScript::StallResponse { request_seen: signal_tx, observed: observed_tx },
        Phase::ResponseBody => OriginScript::StallBody {
            partial: b"HTTP/1.1 200 OK\r\nContent-Length: 64\r\n\r\npartial-body".to_vec(),
            request_seen: signal_tx,
            release: release_rx,
            observed: observed_tx,
        },
    };
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(script)));
    let address = relay.address();
    let counter = relay.counter().clone();
    let retained = RetainedConnections::default();
    let egress = egress(relay.address(), counter.clone(), &retained);
    let tls = fixture_tls();
    let negotiated = Cell::new(None);
    let (cancel_trigger, deadline) = Deadline::controlled();
    let executor = smol::LocalExecutor::new();
    let request = make_request(HTTPS_URL);
    let (outcome, active, retained_count) = smol::block_on(executor.run(async {
        let tasks = Rc::new(std::cell::RefCell::new(Vec::new()));
        let handles = tasks.clone();
        let exec = &executor;
        let spawn = move |future: Pin<Box<dyn Future<Output = ()>>>| {
            handles.borrow_mut().push(exec.spawn(future));
        };
        let fetch = async {
            let egress = &egress;
            let retained = &retained;
            let tls = &tls;
            let negotiated = &negotiated;
            cdp.request_will_be_sent(&crate::request_method(&request.wire_bytes()), HTTPS_URL);
            let mut response = match client::send(
                &request,
                |destination| async move {
                    match dial_https(egress, retained, address, tls, &destination, &CHROMIUM_PROTOCOLS, negotiated, &NetLog::disabled()).await {
                        Ok(Dialed::Http1(connected)) => Ok(connected),
                        Ok(Dialed::Http2(_)) => Err(HttpsDialError::ProtocolChanged),
                        Err(error) => Err(error),
                    }
                },
                &spawn,
            )
            .await
            {
                Ok(response) => response,
                Err(error) => {
                    cdp.loading_failed(&fetch_error_text(&FetchError::from(error)), false);
                    return "failed";
                }
            };
            let mime_type = crate::cdp::media_type(&response.headers.normalized_header(b"content-type").unwrap_or_default());
            cdp.response_received(response.headers.response_code(), &mime_type, "http/1.1", false);
            let mut body = Vec::new();
            while let Some(chunk) = response.next_chunk().await {
                match chunk {
                    Ok(chunk) => body.extend_from_slice(&chunk),
                    Err(error) => {
                        cdp.loading_failed(&fetch_error_text(&body_error(error)), false);
                        return "failed";
                    }
                }
            }
            cdp.loading_finished(crate::cdp::encoded_data_length(&response.headers, body.len()));
            "complete"
        };
        let cancel = async {
            let _ = deadline.wait().await;
            "canceled"
        };
        let arm = async {
            let _ = signal_rx.recv().await;
            cancel_trigger.fire(TRIGGER_ELAPSED).expect("the controlled trigger is live");
            let _ = release_tx.try_send(());
        };
        let (outcome, ()) = smol::future::zip(smol::future::or(fetch, cancel), arm).await;
        if outcome == "canceled" {
            cdp.loading_failed(&crate::cdp::error_text(crate::cdp::ERR_ABORTED), true);
        }
        retained.release();
        tasks.borrow_mut().clear();
        let observed = smol::future::or(async { observed_rx.recv().await.is_ok() }, async {
            smol::Timer::after(OBSERVATION_TIMEOUT).await;
            false
        })
        .await;
        assert!(observed, "the relay completed its final read within the bound");
        (outcome, counter.active(), retained.len())
    }));
    let peer_closed = relay.observations().peer_closed.load(Ordering::SeqCst);
    let relay_timed_out = relay.observations().timed_out.load(Ordering::SeqCst);
    let request_seen = relay.observations().request_seen.load(Ordering::SeqCst);
    relay.stop_and_join();
    HttpsCancellation { outcome, active_connections: active, retained_connections: retained_count, peer_closed, relay_timed_out, request_seen }
}

#[derive(Debug)]
pub struct H2Cancellation {
    pub outcome: &'static str,
    pub active_connections: usize,
    pub retained_connections: usize,
    pub peer_closed: bool,
    pub relay_timed_out: bool,
    pub request_seen: bool,
    pub reset: Option<(u32, u32)>,
    pub goaway: Option<(u32, u32)>,
    pub connection_completed: bool,
}

pub fn cancel_h2() -> H2Cancellation {
    let (request_tx, request_rx) = channel::bounded(1);
    let (chunk_tx, chunk_rx) = channel::bounded(1);
    let (observed_tx, observed_rx) = channel::bounded(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    let mut origin = HttpsOrigin::new(OriginScript::H2Stall {
        body: b"partial-body".to_vec(),
        request_seen: request_tx,
        release: release_rx,
        observed: observed_tx,
    });
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let address = relay.address();
    let counter = relay.counter().clone();
    let retained = RetainedConnections::default();
    let egress = egress(relay.address(), counter.clone(), &retained);
    let tls = fixture_tls();
    let negotiated = Cell::new(None);
    let (cancel_trigger, deadline) = Deadline::controlled();
    let executor = smol::LocalExecutor::new();
    let request = make_request(HTTPS_URL);
    let (outcome, active, retained_count, connection_completed) = smol::block_on(executor.run(async {
        let tasks: Rc<std::cell::RefCell<Vec<smol::Task<()>>>> = Rc::new(std::cell::RefCell::new(Vec::new()));
        let handles = tasks.clone();
        let exec = &executor;
        let spawn = move |future: Pin<Box<dyn Future<Output = ()>>>| {
            handles.borrow_mut().push(exec.spawn(future));
        };
        let fetch = async {
            let Ok(Dialed::Http2(stream)) = dial_https(&egress, &retained, address, &tls, &request.destination(), &CHROMIUM_PROTOCOLS, &negotiated, &NetLog::disabled()).await else {
                return "failed";
            };
            let Ok((mut client, connection)) = h2_client::connect(stream).await else {
                return "failed";
            };
            spawn(Box::pin(async move {
                let _ = connection.await;
            }));
            let Ok(mut response) = client.request(h2_request(HTTPS_URL)).await else {
                return "failed";
            };
            let mut first = true;
            while let Some(chunk) = response.next_chunk().await {
                if chunk.is_err() {
                    return "failed";
                }
                if first {
                    first = false;
                    let _ = chunk_tx.try_send(());
                }
            }
            "complete"
        };
        let cancel = async {
            let _ = deadline.wait().await;
            "canceled"
        };
        let arm = async {
            let _ = request_rx.recv().await;
            let _ = chunk_rx.recv().await;
            cancel_trigger.fire(TRIGGER_ELAPSED).expect("the controlled trigger is live");
            let _ = release_tx.try_send(());
        };
        let (outcome, ()) = smol::future::zip(smol::future::or(fetch, cancel), arm).await;
        retained.release();
        let connection = tasks.borrow_mut().pop();
        let connection_completed = match connection {
            Some(task) => smol::future::or(
                async {
                    task.await;
                    true
                },
                async {
                    smol::Timer::after(OBSERVATION_TIMEOUT).await;
                    false
                },
            )
            .await,
            None => false,
        };
        let observed = smol::future::or(async { observed_rx.recv().await.is_ok() }, async {
            smol::Timer::after(OBSERVATION_TIMEOUT).await;
            false
        })
        .await;
        assert!(observed, "the relay completed its final read within the bound");
        (outcome, counter.active(), retained.len(), connection_completed)
    }));
    let peer_closed = relay.observations().peer_closed.load(Ordering::SeqCst);
    let relay_timed_out = relay.observations().timed_out.load(Ordering::SeqCst);
    let request_seen = relay.observations().request_seen.load(Ordering::SeqCst);
    let reset = *relay.observations().h2.reset.lock().expect("reset lock");
    let goaway = *relay.observations().h2.goaway.lock().expect("goaway lock");
    relay.stop_and_join();
    H2Cancellation {
        outcome,
        active_connections: active,
        retained_connections: retained_count,
        peer_closed,
        relay_timed_out,
        request_seen,
        reset,
        goaway,
        connection_completed,
    }
}
