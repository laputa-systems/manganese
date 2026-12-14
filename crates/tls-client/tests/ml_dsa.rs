//! `BrowserTls` against a Rustls origin that signs its `CertificateVerify` with ML-DSA.

mod support {
    pub mod ml_dsa_origin;
}

use std::future::Future;
use std::io;
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use futures_io::{AsyncRead, AsyncWrite};
use rustls::crypto::SignatureScheme;
use rustls::error::{AlertDescription, CertificateError, Error};
use rustls::pki_types::CertificateDer;
use rustls::{Connection, ServerSide, Tcp, VecInput};
use support::ml_dsa_origin::{CertificateVerify, OriginKey, server_config};
use tls_client::{BrowserTls, CertificatePolicy, NetError, TlsFailure, TrustEntry, TrustKind};

struct ParameterSet {
    scheme: SignatureScheme,
    root: &'static [u8],
    leaf: &'static [u8],
    key: &'static [u8],
}

macro_rules! parameter_set {
    ($scheme:ident, $level:literal) => {
        ParameterSet {
            scheme: SignatureScheme::$scheme,
            root: include_bytes!(concat!("../../cert-verify/tests/data/ml-dsa/root-", $level, ".der")),
            leaf: include_bytes!(concat!("../../cert-verify/tests/data/ml-dsa/leaf-", $level, ".der")),
            key: include_bytes!(concat!("../../cert-verify/tests/data/ml-dsa/leaf-", $level, ".key")),
        }
    };
}

fn parameter_sets() -> [ParameterSet; 3] {
    [parameter_set!(ML_DSA_44, "44"), parameter_set!(ML_DSA_65, "65"), parameter_set!(ML_DSA_87, "87")]
}

struct Origin {
    connection: Connection<ServerSide, Tcp>,
    input: VecInput,
    to_client: Vec<u8>,
    failure: Arc<Mutex<Option<Error>>>,
}

impl Origin {
    fn new(set: &ParameterSet, certificate_verify: CertificateVerify) -> Self {
        let key = OriginKey::from_pkcs8(set.key, certificate_verify);
        let connection = Connection::new(server_config(CertificateDer::from(set.leaf), key)).expect("an origin connection");
        Self { connection, input: VecInput::default(), to_client: Vec::new(), failure: Arc::default() }
    }
}

impl AsyncRead for Origin {
    fn poll_read(mut self: Pin<&mut Self>, _: &mut Context<'_>, buffer: &mut [u8]) -> Poll<io::Result<usize>> {
        let count = buffer.len().min(self.to_client.len());
        buffer[..count].copy_from_slice(&self.to_client[..count]);
        self.to_client.drain(..count);
        Poll::Ready(Ok(count))
    }
}

impl AsyncWrite for Origin {
    fn poll_write(mut self: Pin<&mut Self>, _: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        let mut rest = bytes;
        while !rest.is_empty() {
            this.input.read(&mut rest)?;
        }
        let mut plaintext = Vec::new();
        if let Err(error) = this.connection.read_tls(&mut this.input, &mut this.to_client).handle_all(&mut plaintext) {
            *this.failure.lock().expect("failure lock") = Some(error);
        }
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

fn run<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
    }
}

fn browser(root: &[u8]) -> BrowserTls {
    let trust = TrustEntry { kind: TrustKind::AnchorWithEnforcedConstraints, der: root.to_vec(), dns_names: Vec::new(), cidrs: Vec::new() };
    BrowserTls::new(CertificatePolicy::new(vec![trust]))
}

#[test]
fn an_origin_signing_with_ml_dsa_is_authenticated() {
    for set in parameter_sets() {
        let stream = run(browser(set.root).connect(Origin::new(&set, CertificateVerify::Signed), "verified.https.test", &[]))
            .unwrap_or_else(|failure| panic!("{:?}: {failure}", set.scheme));
        let session = stream.session_info().expect("a verified session");
        assert_eq!(session.peer_signature_algorithm, Some(u16::from(set.scheme)));
    }
}

#[test]
fn a_corrupted_ml_dsa_handshake_signature_fails_the_handshake() {
    for set in parameter_sets() {
        let origin = Origin::new(&set, CertificateVerify::Corrupted);
        let origin_failure = origin.failure.clone();
        match run(browser(set.root).connect(origin, "verified.https.test", &[])) {
            Err(TlsFailure::Handshake { net_error, source }) => {
                assert_eq!(net_error, NetError::SslProtocolError, "{:?}", set.scheme);
                assert!(matches!(source, Error::InvalidCertificate(CertificateError::BadSignature)), "{:?}: {source:?}", set.scheme);
            }
            other => panic!("{:?} must fail the handshake, got {:?}", set.scheme, other.map(|_| "a connection")),
        }
        let alert = origin_failure.lock().expect("failure lock").clone();
        assert!(matches!(alert, Some(Error::AlertReceived(AlertDescription::DecryptError))), "{:?}: {alert:?}", set.scheme);
    }
}
