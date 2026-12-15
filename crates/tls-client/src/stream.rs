use std::fmt;
use std::future::poll_fn;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use futures_io::{AsyncRead, AsyncWrite};
use rustls::client::ClientHandshake;
use rustls::crypto::CipherSuite;
use rustls::crypto::cipher::OutboundPlain;
use rustls::enums::ApplicationProtocol;
use rustls::{ClientSide, Connection, NeedsInput, Tcp, TlsInputBuffer, VecInput};

use crate::net_error::NetError;
use crate::verifier::{CertificateFailure, CertificatePolicy, check_leaf_certificate, rejection, wrong_key};

const READ_SIZE: usize = 4096;
const WRITE_BUFFER_LIMIT: usize = 64 * 1024;
const HANDSHAKE_TYPE_SERVER_HELLO: u8 = 2;
const CONTENT_TYPE_HANDSHAKE: u8 = 22;
const CONTENT_TYPE_ALERT: u8 = 21;
const CONTENT_TYPE_CHANGE_CIPHER_SPEC: u8 = 20;
const HELLO_RETRY_REQUEST_RANDOM: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91, 0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e,
    0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];

/// The application protocols Chromium's network stack offers in ALPN.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NextProto {
    Http2,
    Http11,
}

impl NextProto {
    pub(crate) fn alpn(self) -> ApplicationProtocol<'static> {
        match self {
            NextProto::Http2 => ApplicationProtocol::Http2,
            NextProto::Http11 => ApplicationProtocol::Http11,
        }
    }

    fn from_alpn(protocol: &ApplicationProtocol<'_>) -> Option<Self> {
        match protocol.as_ref() {
            b"h2" => Some(NextProto::Http2),
            b"http/1.1" => Some(NextProto::Http11),
            _ => None,
        }
    }
}

/// Why a TLS handshake did not produce a connection.
#[derive(Debug)]
pub enum TlsFailure {
    /// Reading or writing the transport failed.
    Transport(io::Error),
    /// The transport ended before the handshake completed.
    Closed,
    /// The handshake failed with a TLS-level net error.
    Handshake { net_error: NetError, source: rustls::Error },
    /// The server's certificate chain did not verify for the host.
    Certificate(CertificateFailure),
}

impl TlsFailure {
    fn handshake(source: rustls::Error, awaiting_server_hello: bool) -> Self {
        TlsFailure::Handshake { net_error: NetError::from_tls(&source, awaiting_server_hello), source }
    }

    /// The Chromium net error, or `None` for a transport error, which the
    /// transport's own error mapping turns into one.
    pub fn net_error(&self) -> Option<i32> {
        match self {
            TlsFailure::Transport(_) => None,
            TlsFailure::Closed => Some(NetError::ConnectionClosed.code()),
            TlsFailure::Handshake { net_error, .. } => Some(net_error.code()),
            TlsFailure::Certificate(failure) => Some(failure.net_error),
        }
    }
}

impl fmt::Display for TlsFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TlsFailure::Transport(error) => write!(f, "the TLS transport failed: {error}"),
            TlsFailure::Closed => f.write_str("the transport closed during the TLS handshake"),
            TlsFailure::Handshake { net_error, source } => write!(f, "the TLS handshake failed with {net_error}: {source}"),
            TlsFailure::Certificate(failure) => failure.fmt(f),
        }
    }
}

impl std::error::Error for TlsFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TlsFailure::Transport(error) => Some(error),
            TlsFailure::Closed => None,
            TlsFailure::Handshake { source, .. } => Some(source),
            TlsFailure::Certificate(failure) => Some(failure),
        }
    }
}

#[derive(Default)]
struct ServerHelloWatch {
    record: Vec<u8>,
    handshake: Vec<u8>,
    seen: bool,
    suite: Option<CipherSuite>,
}

impl ServerHelloWatch {
    fn observe(&mut self, bytes: &[u8]) {
        if self.seen {
            return;
        }
        self.record.extend_from_slice(bytes);
        while self.record.len() >= 5 && !self.seen {
            let size = 5 + usize::from(u16::from_be_bytes([self.record[3], self.record[4]]));
            if self.record.len() < size {
                return;
            }
            match self.record[0] {
                CONTENT_TYPE_HANDSHAKE => {
                    self.handshake.extend_from_slice(&self.record[5..size]);
                    self.scan_handshake();
                }
                CONTENT_TYPE_ALERT | CONTENT_TYPE_CHANGE_CIPHER_SPEC => {}
                _ => self.seen = true,
            }
            self.record.drain(..size);
        }
    }

    fn scan_handshake(&mut self) {
        while self.handshake.len() >= 4 {
            let size = 4 + (usize::from(self.handshake[1]) << 16 | usize::from(self.handshake[2]) << 8 | usize::from(self.handshake[3]));
            if self.handshake.len() < size {
                return;
            }
            let retry = self.handshake.get(6..38) == Some(&HELLO_RETRY_REQUEST_RANDOM[..]);
            if self.handshake[0] == HANDSHAKE_TYPE_SERVER_HELLO && !retry {
                self.seen = true;
                self.suite = self.handshake.get(38).and_then(|&session_id| {
                    let start = 39 + usize::from(session_id);
                    let suite = self.handshake.get(start..start + 2)?;
                    Some(CipherSuite::from(u16::from_be_bytes([suite[0], suite[1]])))
                });
                return;
            }
            self.handshake.drain(..size);
        }
    }
}

async fn write_all<T: AsyncWrite + Unpin>(io: &mut T, data: &mut Vec<u8>) -> io::Result<()> {
    let mut written = 0;
    while written < data.len() {
        match poll_fn(|cx| Pin::new(&mut *io).poll_write(cx, &data[written..])).await? {
            0 => return Err(io::ErrorKind::WriteZero.into()),
            count => written += count,
        }
    }
    data.clear();
    poll_fn(|cx| Pin::new(&mut *io).poll_flush(cx)).await
}

fn feed(input: &mut VecInput, mut bytes: &[u8]) -> io::Result<()> {
    if bytes.is_empty() {
        input.read(&mut bytes)?;
        return Ok(());
    }
    while !bytes.is_empty() {
        input.read(&mut bytes)?;
    }
    Ok(())
}

pub(crate) async fn handshake<T: AsyncRead + AsyncWrite + Unpin>(
    mut io: T,
    start: NeedsInput<ClientSide>,
    mut tls: Vec<u8>,
    host: &str,
    certificates: &CertificatePolicy,
) -> Result<TlsStream<T>, TlsFailure> {
    let mut input = VecInput::default();
    let mut watch = ServerHelloWatch::default();
    let mut scratch = vec![0u8; READ_SIZE];
    let mut state = ClientHandshake::NeedsInput(start);
    let mut verification = None;
    loop {
        write_all(&mut io, &mut tls).await.map_err(TlsFailure::Transport)?;
        state = match state {
            ClientHandshake::NeedsInput(needs) => match needs.process(&mut input, &mut tls) {
                Err(error) => {
                    let _flushed_alert = write_all(&mut io, &mut tls).await;
                    return Err(TlsFailure::handshake(error, !watch.seen));
                }
                Ok(ClientHandshake::NeedsInput(needs)) => {
                    if input.has_seen_eof() {
                        return Err(TlsFailure::Closed);
                    }
                    let count = poll_fn(|cx| Pin::new(&mut io).poll_read(cx, &mut scratch)).await.map_err(TlsFailure::Transport)?;
                    watch.observe(&scratch[..count]);
                    feed(&mut input, &scratch[..count]).map_err(TlsFailure::Transport)?;
                    ClientHandshake::NeedsInput(needs)
                }
                Ok(next) => next,
            },
            ClientHandshake::VerifyServerIdentity(verify) => {
                let verified = match verify.presented_identity() {
                    Ok(identity) => match watch.suite {
                        Some(suite) => check_leaf_certificate(suite, &identity).map(|()| certificates.verify(host, &identity)),
                        None => Err(wrong_key()),
                    },
                    Err(error) => return Err(TlsFailure::handshake(error, false)),
                };
                let verified = match verified {
                    Ok(verified) => verified,
                    Err(error) => {
                        let _alert = verify.continue_with(Err(error.clone()), &mut tls);
                        let _flushed_alert = write_all(&mut io, &mut tls).await;
                        return Err(TlsFailure::handshake(error, false));
                    }
                };
                match verified {
                    Ok((identity, outcome)) => {
                        verification = Some(outcome);
                        match verify.continue_with(Ok(identity), &mut tls) {
                            Ok(next) => next,
                            Err(error) => {
                                let _flushed_alert = write_all(&mut io, &mut tls).await;
                                return Err(TlsFailure::handshake(error, false));
                            }
                        }
                    },
                    Err(failure) => {
                        let _alert = verify.continue_with(Err(rejection(&failure)), &mut tls);
                        let _flushed_alert = write_all(&mut io, &mut tls).await;
                        return Err(TlsFailure::Certificate(failure));
                    }
                }
            }
            ClientHandshake::Complete(conn) => {
                let resumed = matches!(conn.handshake_kind(), Some(rustls::HandshakeKind::Resumed | rustls::HandshakeKind::ResumedWithHelloRetryRequest));
                let mut has_certificate_evidence = verification.is_some();
                if resumed && verification.is_none() {
                    let authenticated = conn.peer_identity().ok_or(TlsFailure::Certificate(CertificateFailure {
                        net_error: cert_verify::ERR_SSL_SERVER_CERT_BAD_FORMAT, status: 0,
                    }))?;
                    let (name, _) = crate::server_name(host);
                    let mut identity = rustls::client::danger::ServerIdentity::new(authenticated.identity(), &name, rustls::pki_types::UnixTime::now());
                    if let Some(evidence) = authenticated.certificate_evidence() {
                        identity.ocsp_response = evidence.ocsp_response();
                        identity.signed_certificate_timestamps = evidence.signed_certificate_timestamps();
                        has_certificate_evidence = true;
                    }
                    let (_, outcome) = certificates.verify(host, &identity).map_err(TlsFailure::Certificate)?;
                    verification = Some(outcome);
                }
                let certificate_transparency = verification.as_ref().filter(|_| has_certificate_evidence).map(|outcome| outcome.ct);
                return Ok(TlsStream::new(io, conn, input, verification, certificate_transparency));
            }
            _ => unreachable!("rustls added a client handshake state this driver does not handle"),
        };
    }
}

/// Authenticated certificate and negotiated handshake information for one TLS connection.
#[derive(Debug)]
pub struct SessionInfo {
    pub verified_chain: Vec<Vec<u8>>,
    pub peer_chain: Vec<Vec<u8>>,
    pub public_key_hashes: Vec<[u8; 32]>,
    pub cert_status: u32,
    pub is_issued_by_known_root: bool,
    pub signed_certificate_timestamps: Vec<cert_verify::SignedCertificateTimestamp>,
    pub certificate_transparency: cert_verify::CtCompliance,
    pub version: u16,
    pub cipher_suite: u16,
    pub key_exchange_group: Option<u16>,
    pub peer_signature_algorithm: Option<u16>,
    pub resumed: bool,
    pub alpn: Option<NextProto>,
}

/// An established TLS connection over a futures-io transport.
pub struct TlsStream<T> {
    io: T,
    conn: Connection<ClientSide, Tcp>,
    input: VecInput,
    outgoing: Vec<u8>,
    written: usize,
    plaintext: Vec<u8>,
    consumed: usize,
    scratch: Box<[u8]>,
    peer_closed: bool,
    pub(crate) peer_signature_algorithm: Option<u16>,
    verification: Option<cert_verify::Outcome>,
    certificate_transparency: Option<cert_verify::CtCompliance>,
}

impl<T> TlsStream<T> {
    fn new(io: T, conn: Connection<ClientSide, Tcp>, input: VecInput, verification: Option<cert_verify::Outcome>,
        certificate_transparency: Option<cert_verify::CtCompliance>) -> Self {
        Self {
            io,
            conn,
            input,
            outgoing: Vec::new(),
            written: 0,
            plaintext: Vec::new(),
            consumed: 0,
            scratch: vec![0u8; READ_SIZE].into_boxed_slice(),
            peer_closed: false,
            peer_signature_algorithm: None,
            verification,
            certificate_transparency,
        }
    }

    /// Snapshots both certificate paths and the parameters of the completed handshake.
    pub fn session_info(&self) -> Option<SessionInfo> {
        let verified = self.verification.as_ref()?;
        let rustls::crypto::Identity::X509(peer) = self.conn.peer_identity()?.identity() else { return None; };
        Some(SessionInfo {
            verified_chain: verified.chain.clone(), peer_chain: std::iter::once(&peer.end_entity)
                .chain(&peer.intermediates).map(|cert| cert.to_vec()).collect(),
            public_key_hashes: verified.public_key_hashes.clone(), cert_status: verified.status,
            is_issued_by_known_root: verified.is_issued_by_known_root,
            signed_certificate_timestamps: verified.signed_certificate_timestamps.clone(),
            certificate_transparency: self.certificate_transparency.unwrap_or(cert_verify::CtCompliance::DetailsNotAvailable),
            version: self.tls_version()?, cipher_suite: self.cipher_suite()?,
            key_exchange_group: self.conn.negotiated_key_exchange_group().map(|group| u16::from(group.name())),
            peer_signature_algorithm: self.peer_signature_algorithm, alpn: self.negotiated_protocol(),
            resumed: matches!(self.conn.handshake_kind()?, rustls::HandshakeKind::Resumed | rustls::HandshakeKind::ResumedWithHelloRetryRequest),
        })
    }

    /// The protocol the server selected with ALPN, if it selected one Chromium offers.
    pub fn negotiated_protocol(&self) -> Option<NextProto> {
        self.conn.alpn_protocol().and_then(NextProto::from_alpn)
    }

    /// The negotiated TLS protocol version as its wire number.
    pub fn tls_version(&self) -> Option<u16> { self.conn.protocol_version().map(u16::from) }

    /// The negotiated cipher suite as its wire number.
    pub fn cipher_suite(&self) -> Option<u16> { self.conn.negotiated_cipher_suite().map(|suite| u16::from(suite.suite())) }

    /// The certificate path built by the verifier for this connection's authenticated identity.
    pub fn verified_chain(&self) -> Option<&[Vec<u8>]> { self.verification.as_ref().map(|outcome| outcome.chain.as_slice()) }

    /// The verifier's certificate transparency result from the authenticated session's evidence.
    pub fn certificate_transparency(&self) -> Option<cert_verify::CtCompliance> { self.certificate_transparency }

}

impl<T> fmt::Debug for TlsStream<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsStream").field("negotiated_protocol", &self.negotiated_protocol()).field("peer_closed", &self.peer_closed).finish_non_exhaustive()
    }
}

fn tls_error(error: rustls::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

impl<T: AsyncRead + AsyncWrite + Unpin> TlsStream<T> {
    fn poll_flush_outgoing(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.written < self.outgoing.len() {
            match ready!(Pin::new(&mut self.io).poll_write(cx, &self.outgoing[self.written..]))? {
                0 => return Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                count => self.written += count,
            }
        }
        self.outgoing.clear();
        self.written = 0;
        Poll::Ready(Ok(()))
    }
}

impl<T: AsyncRead + AsyncWrite + Unpin> AsyncRead for TlsStream<T> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        loop {
            if this.consumed < this.plaintext.len() {
                let count = buf.len().min(this.plaintext.len() - this.consumed);
                buf[..count].copy_from_slice(&this.plaintext[this.consumed..this.consumed + count]);
                this.consumed += count;
                if this.consumed == this.plaintext.len() {
                    this.plaintext.clear();
                    this.consumed = 0;
                }
                return Poll::Ready(Ok(count));
            }
            if this.peer_closed {
                return Poll::Ready(Ok(0));
            }
            let processed = this.conn.read_tls(&mut this.input, &mut this.outgoing).handle_all(&mut this.plaintext);
            if let Poll::Ready(Err(error)) = this.poll_flush_outgoing(cx) {
                return Poll::Ready(Err(error));
            }
            match processed {
                Ok(state) if state.peer_has_closed() => this.peer_closed = true,
                Ok(_) => {}
                Err(error) => return Poll::Ready(Err(tls_error(error))),
            }
            if !this.plaintext.is_empty() || this.peer_closed {
                continue;
            }
            if this.input.has_seen_eof() {
                this.peer_closed = true;
                continue;
            }
            let count = ready!(Pin::new(&mut this.io).poll_read(cx, &mut this.scratch))?;
            feed(&mut this.input, &this.scratch[..count])?;
        }
    }
}

impl<T: AsyncRead + AsyncWrite + Unpin> AsyncWrite for TlsStream<T> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if this.outgoing.len() - this.written >= WRITE_BUFFER_LIMIT {
            ready!(this.poll_flush_outgoing(cx))?;
        }
        this.conn.write(OutboundPlain::from(buf), &mut this.outgoing).map_err(tls_error)?;
        if let Poll::Ready(Err(error)) = this.poll_flush_outgoing(cx) {
            return Poll::Ready(Err(error));
        }
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.poll_flush_outgoing(cx))?;
        Pin::new(&mut this.io).poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.poll_flush_outgoing(cx))?;
        Pin::new(&mut this.io).poll_close(cx)
    }
}
