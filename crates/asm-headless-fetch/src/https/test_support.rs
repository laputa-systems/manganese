use std::io::{Read, Write};
use std::net::TcpStream as StdTcpStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver as SyncReceiver, RecvTimeoutError};
use std::sync::Mutex;
use std::time::Duration;

use rustls::crypto::{Credentials, Identity, SingleCredential};
use rustls::enums::ApplicationProtocol;
use rustls::error::{AlertDescription, Error as TlsError};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{Connection, ServerConfig, ServerSide, Tcp, VecInput};
use smol::channel::{self, Sender as AsyncSender};
use tls_client::{CertificatePolicy, TrustEntry, TrustKind};

use super::*;
use crate::test_support::{OBSERVATION_TIMEOUT, RELAY_POLL_INTERVAL, Relay, RelayMode, RelayObservations, spawn_relay};
use crate::{TRIGGER_ELAPSED, make_request};

pub const HTTPS_URL: &str = "https://verified.https.test/witness";

#[cfg(test)]
#[test]
fn h2_resource_pool_separates_privacy_modes_and_relays() {
    use net_policy::cors::CredentialsMode;
    use net_policy::setting::PrivacySetting;
    use crate::resource_fetch::{HeadAction, ResourcePoolKey};

    let origin = || {
        let mut origin = HttpsOrigin::new(OriginScript::H2Idle(b"resource".to_vec()));
        origin.alpn = vec![b"h2".to_vec()];
        origin
    };
    let first = spawn_relay(RelayMode::HttpsConcurrent(vec![origin(), origin(), origin()]));
    let second = spawn_relay(RelayMode::Https(origin()));
    let rejecting = spawn_relay(RelayMode::RejectConnect);
    let executor = Rc::new(smol::LocalExecutor::new());
    let sessions = DocumentSessions::new(&executor);
    let tls = fixture_tls();
    let info = crate::navigation_request_info(HTTPS_URL);
    let gate = |_, _: &[(&[u8], &[u8])], _: &str, _: &str| HeadAction::Read.into();
    let cdp = Cdp::disabled();
    smol::block_on(executor.run(async {
        for (relay, privacy, expected_stream) in [
            (&first, PrivacySetting::StateAllowed, 1),
            (&first, PrivacySetting::PartitionedStateAllowedOnly, 1),
            (&first, PrivacySetting::StateDisallowed, 1),
            (&second, PrivacySetting::StateAllowed, 1),
            (&first, PrivacySetting::StateAllowed, 3),
        ] {
            let key = ResourcePoolKey::new("https://top.test", CredentialsMode::Include, privacy);
            let response = https_resource(relay.address(), Arc::clone(relay.counter()), HTTPS_URL, &info, &tls, Some((&sessions, &key)), &gate, &cdp)
                .await.expect("the requested relay serves the resource");
            assert_eq!(response.body, b"resource");
            assert_eq!(relay.observations().h2.request_streams.lock().unwrap().last(), Some(&expected_stream));
        }
        let key = ResourcePoolKey::new("https://top.test", CredentialsMode::Include, PrivacySetting::StateAllowed);
        let response = https_resource(rejecting.address(), Arc::clone(rejecting.counter()), HTTPS_URL, &info, &tls,
            Some((&sessions, &key)), &gate, &cdp).await;
        assert!(matches!(response, Err(FetchError::Http1(SendError::Connect(HttpsDialError::Connect(
            ConnectError::Socks(socks_egress::SocksFailure::Rejected(code))
        )))) if code.code() == 2), "{response:?}");
        assert_eq!(*rejecting.observations().connect_target.lock().unwrap(), "verified.https.test:443");
    }));
}

pub const ROOT: &[u8] = include_bytes!("../../data/root.der");
pub const SCT_ROOT: &[u8] = include_bytes!("../../data/sct-root.der");
const SCT_LEAF: &[u8] = include_bytes!("../../data/sct-leaf.der");
const LEAF: &[u8] = include_bytes!("../../data/leaf.der");
const EXPIRED: &[u8] = include_bytes!("../../data/expired.der");
const UNTRUSTED: &[u8] = include_bytes!("../../data/untrusted.der");
const LEAF_KEY: &[u8] = include_bytes!("../../data/leaf.key.der");
const RSA_ROOT: &[u8] = include_bytes!("../../data/rsa-root.der");
const RSA_LEAF: &[u8] = include_bytes!("../../data/rsa-leaf.der");
const RSA_LEAF_KEY: &[u8] = include_bytes!("../../data/rsa-leaf.key.der");
const ORIGIN_READ_TIMEOUT: Duration = Duration::from_millis(1000);
const CONTENT_TYPE_HANDSHAKE: u8 = 22;
const H2_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
const H2_FRAME_SETTINGS: u8 = 0x4;
const H2_FRAME_HEADERS: u8 = 0x1;
const H2_FRAME_DATA: u8 = 0x0;
const H2_FRAME_RESET: u8 = 0x3;
const H2_FRAME_GOAWAY: u8 = 0x7;
const H2_FLAG_ACK: u8 = 0x1;
const H2_FLAG_END_STREAM: u8 = 0x1;
const H2_FLAG_END_HEADERS: u8 = 0x4;
const H2_MAX_FRAME_SIZE: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presented {
    Verified,
    Expired,
    Untrusted,
    SignedTimestamp,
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
            Presented::SignedTimestamp => SCT_LEAF,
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
    /// Sends final frames, then closes the transport with the upload still open.
    H2WireClose(Vec<u8>),
    /// Sends an early response, then closes after the source sends data.
    H2WireTimedClose { frames: Vec<u8>, ready: AsyncSender<()>, unread: AsyncSender<(usize, Vec<u8>)>, drain: bool },
    /// Sends final frames while keeping the upload connection open.
    H2WireHeld { frames: Vec<u8>, sent: AsyncSender<()> },
    /// Resets or closes before consuming an open upload.
    H2TerminateUpload { code: Option<u32> },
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
    read_timeout: Duration,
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
            read_timeout: ORIGIN_READ_TIMEOUT,
        }
    }

    /// Sets the socket read timeout for this scripted origin.
    pub fn with_read_timeout(mut self, timeout: Duration) -> Self {
        self.read_timeout = timeout;
        self
    }

    fn config(&self) -> Arc<ServerConfig> {
        let mut provider = rustls_graviola::default_provider();
        if self.versions == Versions::Tls12Only {
            provider.tls13_cipher_suites = Default::default();
        }
        if self.forced_suite.is_some() {
            provider.tls12_cipher_suites.to_mut().extend([
                rustls_graviola::suites::TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA,
                rustls_graviola::suites::TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA,
                rustls_graviola::suites::TLS_RSA_WITH_AES_128_CBC_SHA,
                rustls_graviola::suites::TLS_RSA_WITH_AES_256_CBC_SHA,
            ]);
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

fn half_close_response(stream: &StdTcpStream) -> io::Result<()> {
    match stream.shutdown(std::net::Shutdown::Write) {
        Err(error) if error.kind() == io::ErrorKind::NotConnected => Ok(()),
        result => result,
    }
}

#[cfg(test)]
#[test]
fn a_disconnected_peer_can_already_have_ended_the_response() {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let client = StdTcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (mut origin, _) = listener.accept().unwrap();
    origin.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    rustix::net::sockopt::set_socket_linger(&client, Some(Duration::ZERO)).unwrap();
    drop(client);
    assert_eq!(origin.read(&mut [0]).unwrap_err().kind(), io::ErrorKind::ConnectionReset);
    assert_eq!(origin.shutdown(std::net::Shutdown::Write).unwrap_err().kind(), io::ErrorKind::NotConnected);
    half_close_response(&origin).unwrap();
}

pub(crate) fn serve(stream: &mut StdTcpStream, origin: &HttpsOrigin, observations: &RelayObservations, stop: &AtomicBool) {
    stream.set_read_timeout(Some(origin.read_timeout)).expect("a bounded origin read");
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
            crate::test_support::observe_client_close(stream, observations);
            return;
        }
        OriginScript::StallHandshake { hello_seen, observed } => {
            let _ = hello_seen.try_send(());
            crate::test_support::observe_client_close(stream, observations);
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
        | OriginScript::H2Reset { .. } | OriginScript::H2Eof | OriginScript::H2WireResponse(_) | OriginScript::H2WireClose(_) | OriginScript::H2WireTimedClose { .. } | OriginScript::H2WireHeld { .. } | OriginScript::H2TerminateUpload { .. } | OriginScript::H2ParallelRedirect { .. } | OriginScript::H2ReadUpload(_) | OriginScript::H2Refuse { .. } | OriginScript::H2GoAway { .. } => {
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
            half_close_response(server.stream).expect("the origin half-closes");
            server.observe_client_after_response();
        }
        OriginScript::StallResponse { request_seen, observed } => {
            let _ = request_seen.try_send(());
            crate::test_support::observe_client_close(server.stream, observations);
            let _ = observed.try_send(());
        }
        OriginScript::HoldResponse { request_seen, observed } => {
            server.stream.set_read_timeout(Some(Duration::from_secs(60))).expect("a bounded origin read");
            let _ = request_seen.try_send(());
            crate::test_support::observe_client_close(server.stream, observations);
            let _ = observed.try_send(());
        }
        OriginScript::StallBody { partial, request_seen, release, observed } => {
            server.write(partial).expect("the origin writes a partial response");
            let _ = request_seen.try_send(());
            wait_for_release(release, stop);
            crate::test_support::observe_client_close(server.stream, observations);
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
        | OriginScript::H2Reset { .. } | OriginScript::H2Eof | OriginScript::H2WireResponse(_) | OriginScript::H2WireClose(_) | OriginScript::H2WireTimedClose { .. } | OriginScript::H2WireHeld { .. } | OriginScript::H2TerminateUpload { .. } | OriginScript::H2ParallelRedirect { .. } | OriginScript::H2ReadUpload(_) | OriginScript::H2Refuse { .. } | OriginScript::H2GoAway { .. } => unreachable!("the HTTP/2 origin served the tunnel"),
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
        if let Err(error) = server.write(&wire) {
            match error.kind() {
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset => {
                    observations.peer_closed.store(true, Ordering::SeqCst);
                    return;
                }
                _ => panic!("the origin could not send initial SETTINGS: {error}"),
            }
        }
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
        OriginScript::H2TerminateUpload { code } => {
            if let Some(code) = code { wire.extend_from_slice(&h2_frame(H2_FRAME_RESET, 0, stream, &code.to_be_bytes())); }
            true
        }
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
    if let OriginScript::H2WireClose(frames) = &origin.script {
        wire.extend_from_slice(frames);
        let _ = server.write(&wire);
        let _ = server.stream.shutdown(std::net::Shutdown::Both);
        return;
    }
    if let OriginScript::H2WireTimedClose { frames, ready, unread, drain } = &origin.script {
        wire.extend_from_slice(frames);
        if server.write(&wire).is_err() { return; }
        let _ = ready.try_send(());
        std::thread::sleep(std::time::Duration::from_secs(2));
        server.stream.set_nonblocking(true).unwrap();
        let mut encrypted = [0; 65536];
        let count = server.stream.peek(&mut encrypted).unwrap_or(0);
        let mut copy = &encrypted[..count];
        while !copy.is_empty() { server.input.read(&mut copy).unwrap(); }
        server.process().unwrap();
        server.take_plaintext(&mut buffer);
        let mut upload = Vec::new();
        while buffer.len() >= 9 {
            let size = usize::from(buffer[0]) << 16 | usize::from(buffer[1]) << 8 | usize::from(buffer[2]);
            if buffer.len() < 9 + size { break; }
            let frame_stream = u32::from_be_bytes(buffer[5..9].try_into().unwrap());
            if buffer[3] == H2_FRAME_DATA && frame_stream == stream { upload.extend_from_slice(&buffer[9..9 + size]); }
            buffer.drain(..9 + size);
        }
        if *drain { while server.stream.read(&mut encrypted).is_ok_and(|count| count > 0) {} }
        let _ = unread.try_send((count, upload));
        return;
    }
    if let OriginScript::H2WireHeld { frames, sent } = &origin.script {
        wire.extend_from_slice(frames);
        if server.write(&wire).is_ok() { let _ = sent.try_send(()); }
        server.observe_client_frames(observations, None);
        return;
    }
    let mut headers = Vec::new();
    hpack_status_ok(&mut headers);
    let content_type: &[u8] = if matches!(origin.script, OriginScript::H2Stall { .. }) { b"text/html" } else { b"text/plain" };
    hpack_header(&mut headers, 31, content_type);
    if matches!(origin.script, OriginScript::H2ReadUpload(_)) { hpack_header(&mut headers, 20, b"*"); }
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

/// Unix timestamp (2026-12-10T00:00:00Z) inside the pinned CT log list's
/// 70-day validity window and inside every valid certificate in `crates/asm-headless-fetch/data`.
pub const FIXTURE_VERIFICATION_TIME: i64 = 1_796_860_800;

pub fn fixture_tls() -> BrowserTls {
    BrowserTls::new(
        CertificatePolicy::new(vec![TrustEntry { kind: TrustKind::Anchor, der: ROOT.to_vec(), dns_names: Vec::new(), cidrs: Vec::new() }])
            .with_verification_time(FIXTURE_VERIFICATION_TIME),
    )
}

pub fn rsa_fixture_tls() -> BrowserTls {
    BrowserTls::new(
        CertificatePolicy::new(vec![TrustEntry { kind: TrustKind::Anchor, der: RSA_ROOT.to_vec(), dns_names: Vec::new(), cidrs: Vec::new() }])
            .with_verification_time(FIXTURE_VERIFICATION_TIME),
    )
}

pub fn https_fetch(relay: &Relay, tls: &BrowserTls) -> HttpsFetch {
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
            let mime_type = crate::mime_sniffing::media_type(&response.headers.normalized_header(b"content-type").unwrap_or_default());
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
            let Ok((client, connection)) = h2_client::connect(stream).await else {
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
