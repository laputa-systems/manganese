//! Chromium's TLS client over the Laputa Rustls engine.
//!
//! [`BrowserTls`] runs the real Rustls handshake with rustls-graviola, laid
//! out as Chrome 156's BoringSSL ClientHello under the frozen network-service
//! policy, and verifies the server's certificate with `cert-verify`'s port of
//! `CertVerifyProcBuiltin` for the connection's host. [`client_hello`] emits
//! the live client's offer. [`frozen_client_hello`] emits the frozen browser's
//! offer for comparison with BoringSSL.

mod decompress;
mod net_error;
mod policy;
mod stream;
mod verifier;

use std::rc::Rc;
use std::sync::Arc;

use futures_io::{AsyncRead, AsyncWrite};
use rustls::client::{Resumption, SniHostName};
use rustls::enums::ApplicationProtocol;
use rustls::pki_types::{DnsName, ServerName};
use rustls::ClientConfig;

#[doc(inline)]
pub use cert_verify::{CtCompliance, SctHashAlgorithm, SctOrigin, SctSignatureAlgorithm, SctStatus, SignedCertificateTimestamp, TrustEntry, TrustKind};
pub use net_error::NetError;
pub use stream::{NextProto, SessionInfo, TlsFailure, TlsStream};
pub use verifier::{CertificateFailure, CertificatePolicy};

const UNREPRESENTABLE_HOST: &str = "invalid";

/// Chromium's TLS client configuration and certificate policy.
pub struct BrowserTls {
    config: Arc<ClientConfig>,
    certificates: Rc<CertificatePolicy>,
}

fn server_name(host: &str) -> (ServerName<'static>, Option<SniHostName>) {
    if let Ok(address) = host.parse::<std::net::IpAddr>() {
        return (ServerName::IpAddress(address.into()), None);
    }
    let name = DnsName::try_from(host.to_owned()).unwrap_or_else(|_| DnsName::try_from(UNREPRESENTABLE_HOST).expect("a valid placeholder name"));
    let sni = SniHostName::try_from(host.as_bytes().to_vec()).ok();
    (ServerName::DnsName(name), sni)
}

impl std::fmt::Debug for BrowserTls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserTls").field("certificates", &self.certificates).finish_non_exhaustive()
    }
}

impl BrowserTls {
    /// A client that trusts the embedded Chrome Root Store and `trust`.
    pub fn new(certificates: CertificatePolicy) -> Self {
        Self { config: Arc::new(policy::client_config(verifier::HandshakeVerifier::default())), certificates: Rc::new(certificates) }
    }

    /// Uses this client's handshake and trust policy with a fresh TLS session cache.
    pub fn with_isolated_sessions(&self) -> Self {
        let mut config = (*self.config).clone();
        config.resumption = Resumption::default();
        Self { config: Arc::new(config), certificates: Rc::clone(&self.certificates) }
    }

    /// Run a TLS handshake for `host` over `transport`, offering `protocols` with ALPN.
    ///
    /// `host` is the URL's canonical host, an IPv6 literal without brackets.
    /// As Chromium does, an IP literal host is sent no `server_name`.
    ///
    /// # Errors
    ///
    /// [`TlsFailure`] carries the transport error, the handshake's net error or
    /// the certificate verification result.
    pub async fn connect<T: AsyncRead + AsyncWrite + Unpin>(&self, transport: T, host: &str, protocols: &[NextProto]) -> Result<TlsStream<T>, TlsFailure> {
        let (name, sni) = server_name(host);
        let verifier = Arc::new(verifier::HandshakeVerifier::default());
        let mut config = (*self.config).clone();
        config.dangerous().set_certificate_verifier(verifier.clone());
        let mut builder = Arc::new(config).connect(name).with_alpn(protocols.iter().map(|protocol| protocol.alpn()).collect());
        if let Some(sni) = sni {
            builder = builder.with_server_name_indication(sni);
        }
        let mut tls = Vec::new();
        let start = builder.start_handshake(&mut tls).map_err(|error| TlsFailure::Handshake { net_error: NetError::SslProtocolError, source: error })?;
        let mut stream = stream::handshake(transport, start, tls, host, &self.certificates).await?;
        stream.peer_signature_algorithm = verifier.signature.get().copied();
        Ok(stream)
    }
}

/// The ClientHello handshake message the engine emits for `host` and the ALPN `protocols`.
///
/// `host` is sent in `server_name` byte for byte, as `SSL_set_tlsext_host_name` does.
///
/// # Errors
///
/// Fails when Rustls rejects the configuration or `host` cannot be sent.
pub fn client_hello(host: &[u8], protocols: &[Vec<u8>]) -> Result<Vec<u8>, rustls::Error> {
    emit_client_hello(host, protocols, verifier::HandshakeVerifier::default())
}

/// Emit a ClientHello for the frozen Chrome 156 comparison with BoringSSL.
/// The signature list includes Chrome's ML-DSA offers. Only the serialized
/// message is returned, since the live verifier cannot verify those schemes.
/// `host` is sent in `server_name` byte for byte.
///
/// # Errors
/// Fails when Rustls rejects the configuration or `host` cannot be sent.
pub fn frozen_client_hello(host: &[u8], protocols: &[Vec<u8>]) -> Result<Vec<u8>, rustls::Error> {
    emit_client_hello(host, protocols, verifier::HandshakeVerifier::for_frozen_client_hello())
}

fn emit_client_hello(host: &[u8], protocols: &[Vec<u8>], verifier: verifier::HandshakeVerifier) -> Result<Vec<u8>, rustls::Error> {
    let config = Arc::new(policy::client_config(verifier));
    let sni = SniHostName::try_from(host.to_vec())?;
    let alpn = protocols.iter().map(|protocol| ApplicationProtocol::from(protocol.clone())).collect();
    let mut tls = Vec::new();
    config
        .connect(ServerName::DnsName(DnsName::try_from(UNREPRESENTABLE_HOST).expect("a valid placeholder name")))
        .with_alpn(alpn)
        .with_server_name_indication(sni)
        .start_handshake(&mut tls)?;
    Ok(handshake_message(&tls))
}

fn handshake_message(records: &[u8]) -> Vec<u8> {
    let mut message = Vec::new();
    let mut rest = records;
    while rest.len() >= 5 {
        let size = usize::from(u16::from_be_bytes([rest[3], rest[4]]));
        message.extend_from_slice(&rest[5..5 + size]);
        rest = &rest[5 + size..];
    }
    message
}
