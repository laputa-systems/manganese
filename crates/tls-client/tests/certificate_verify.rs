//! `BrowserTls` against a Rustls origin that controls the server's handshake signature.

mod support {
    pub mod handshake_origin;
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
use rustls::{Connection, ServerConfig, ServerSide, Tcp, VecInput};
use support::handshake_origin::{CertificateVerify, ForgedSignature, OriginKey, OriginVersion, server_config};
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
    fn new(config: Arc<ServerConfig>) -> Self {
        let connection = Connection::new(config).expect("an origin connection");
        Self { connection, input: VecInput::default(), to_client: Vec::new(), failure: Arc::default() }
    }

    fn ml_dsa(set: &ParameterSet, certificate_verify: CertificateVerify) -> Self {
        let key = OriginKey::from_pkcs8(set.key, certificate_verify);
        Self::new(server_config(CertificateDer::from(set.leaf), key, OriginVersion::Tls13))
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

fn browser(roots: &[&[u8]]) -> BrowserTls {
    let trust = roots
        .iter()
        .map(|root| TrustEntry { kind: TrustKind::AnchorWithEnforcedConstraints, der: root.to_vec(), dns_names: Vec::new(), cidrs: Vec::new() })
        .collect();
    BrowserTls::new(CertificatePolicy::new(trust))
}

#[test]
fn an_origin_signing_with_ml_dsa_is_authenticated() {
    for set in parameter_sets() {
        let stream = run(browser(&[set.root]).connect(Origin::ml_dsa(&set, CertificateVerify::Signed), "verified.https.test", &[]))
            .unwrap_or_else(|failure| panic!("{:?}: {failure}", set.scheme));
        let session = stream.session_info().expect("a verified session");
        assert_eq!(session.peer_signature_algorithm, Some(u16::from(set.scheme)));
    }
}

#[test]
fn a_corrupted_ml_dsa_handshake_signature_fails_the_handshake() {
    for set in parameter_sets() {
        let origin = Origin::ml_dsa(&set, CertificateVerify::Corrupted);
        let origin_failure = origin.failure.clone();
        match run(browser(&[set.root]).connect(origin, "verified.https.test", &[])) {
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

macro_rules! leaf {
    ($name:literal) => {
        include_bytes!(concat!("data/leaf-keys/", $name, ".der")).as_slice()
    };
}

const LEAF_KEY_ROOT: &[u8] = leaf!("root");
const UNUSABLE_LEAF_ROOT: &[u8] = leaf!("unusable-root");

/// The alert and failure of a handshake in which the origin labels junk with `scheme`.
fn forged(leaf: &'static [u8], scheme: SignatureScheme, version: OriginVersion) -> (AlertDescription, TlsFailure) {
    let origin = Origin::new(server_config(CertificateDer::from(leaf), ForgedSignature(scheme), version));
    let origin_failure = origin.failure.clone();
    let Err(failure) = run(browser(&[LEAF_KEY_ROOT, UNUSABLE_LEAF_ROOT, parameter_sets()[0].root]).connect(origin, "verified.https.test", &[])) else {
        panic!("{scheme:?} under {version:?} must fail the handshake");
    };
    let received = origin_failure.lock().expect("failure lock").clone();
    let Some(Error::AlertReceived(alert)) = received else {
        panic!("{scheme:?} under {version:?}: the origin saw {received:?}, the browser {failure}");
    };
    (alert, failure)
}

#[test]
fn only_a_bad_signature_under_a_scheme_the_leaf_key_can_use_is_a_decrypt_error() {
    const DECRYPT: AlertDescription = AlertDescription::DecryptError;
    const ILLEGAL: AlertDescription = AlertDescription::IllegalParameter;
    use OriginVersion::{Tls12, Tls13};
    use SignatureScheme as S;

    let ml_dsa_44 = parameter_sets()[0].leaf;
    let cases = [
        (leaf!("rsa2048"), S::RSA_PSS_SHA256, Tls13, DECRYPT),
        (leaf!("rsa2048"), S::ECDSA_NISTP256_SHA256, Tls13, ILLEGAL),
        (leaf!("rsa2048"), S::ML_DSA_44, Tls13, ILLEGAL),
        (leaf!("rsa2048"), S::RSA_PKCS1_SHA256, Tls12, DECRYPT),
        (leaf!("rsa2048"), S::ECDSA_NISTP256_SHA256, Tls12, ILLEGAL),
        (leaf!("rsa1024"), S::RSA_PSS_SHA256, Tls13, DECRYPT),
        (leaf!("rsa1024"), S::RSA_PSS_SHA512, Tls13, ILLEGAL),
        (leaf!("rsa1024"), S::RSA_PSS_SHA512, Tls12, ILLEGAL),
        (leaf!("p256"), S::ECDSA_NISTP256_SHA256, Tls13, DECRYPT),
        (leaf!("p256"), S::ECDSA_NISTP384_SHA384, Tls13, ILLEGAL),
        (leaf!("p256"), S::ECDSA_NISTP384_SHA384, Tls12, DECRYPT),
        (leaf!("p256"), S::RSA_PSS_SHA256, Tls13, ILLEGAL),
        (leaf!("p256"), S::RSA_PSS_SHA256, Tls12, ILLEGAL),
        (leaf!("p256"), S::ED25519, Tls13, ILLEGAL),
        (leaf!("p384"), S::ECDSA_NISTP384_SHA384, Tls13, DECRYPT),
        (leaf!("p521"), S::ECDSA_NISTP256_SHA256, Tls13, ILLEGAL),
        (leaf!("p521"), S::ECDSA_NISTP256_SHA256, Tls12, ILLEGAL),
        (ml_dsa_44, S::ML_DSA_65, Tls13, ILLEGAL),
        (ml_dsa_44, S::ECDSA_NISTP256_SHA256, Tls13, ILLEGAL),
        (leaf!("ed25519"), S::RSA_PSS_SHA256, Tls12, ILLEGAL),
    ];
    for (index, (leaf, scheme, version, expected)) in cases.into_iter().enumerate() {
        let (alert, failure) = forged(leaf, scheme, version);
        assert_eq!(alert, expected, "case {index}: {scheme:?} under {version:?}");
        assert_eq!(failure.net_error(), Some(NetError::SslProtocolError.code()), "case {index}: {failure}");
    }
}

#[test]
fn an_ed25519_leaf_fails_certificate_verification() {
    for (scheme, version) in [(SignatureScheme::ECDSA_NISTP256_SHA256, OriginVersion::Tls13),
        (SignatureScheme::ECDSA_NISTP256_SHA256, OriginVersion::Tls12)] {
        let (alert, failure) = forged(leaf!("ed25519"), scheme, version);
        assert!(matches!(failure, TlsFailure::Certificate(_)), "{version:?}: {failure}");
        assert_eq!(alert, AlertDescription::CertificateUnknown, "{version:?}");
    }
}

#[test]
fn an_unparseable_leaf_key_sends_decode_error() {
    use OriginVersion::{Tls12, Tls13};
    use SignatureScheme as S;

    for leaf in [leaf!("p224"), leaf!("rsa511"), leaf!("x25519")] {
        for (scheme, version) in [
            (S::ECDSA_NISTP256_SHA256, Tls13),
            (S::RSA_PSS_SHA256, Tls13),
            (S::ECDSA_NISTP256_SHA256, Tls12),
            (S::RSA_PKCS1_SHA256, Tls12),
        ] {
            let (alert, failure) = forged(leaf, scheme, version);
            assert_eq!(alert, AlertDescription::DecodeError, "{scheme:?} under {version:?}");
            assert_eq!(failure.net_error(), Some(NetError::SslProtocolError.code()), "{scheme:?} under {version:?}: {failure}");
        }
    }
}

#[test]
fn a_512_bit_rsa_leaf_fails_as_weak_key_or_illegal_parameter() {
    use OriginVersion::{Tls12, Tls13};
    use SignatureScheme as S;

    for (scheme, version) in [(S::RSA_PSS_SHA256, Tls13), (S::ECDSA_NISTP256_SHA256, Tls13), (S::RSA_PKCS1_SHA256, Tls12)] {
        let (alert, failure) = forged(leaf!("rsa512"), scheme, version);
        assert_eq!(alert, AlertDescription::CertificateUnknown, "{scheme:?} under {version:?}");
        assert_eq!(failure.net_error(), Some(cert_verify::ERR_CERT_WEAK_KEY), "{scheme:?} under {version:?}: {failure}");
    }
    let (alert, failure) = forged(leaf!("rsa512"), S::ECDSA_NISTP256_SHA256, Tls12);
    assert_eq!(alert, AlertDescription::IllegalParameter);
    assert_eq!(failure.net_error(), Some(NetError::SslProtocolError.code()));
}

#[test]
fn a_leaf_with_a_readable_key_and_malformed_extension_fails_as_cert_invalid() {
    for version in [OriginVersion::Tls13, OriginVersion::Tls12] {
        let (alert, failure) = forged(leaf!("bad-basic-constraints"), SignatureScheme::ECDSA_NISTP256_SHA256, version);
        assert_eq!(alert, AlertDescription::CertificateUnknown, "{version:?}");
        assert_eq!(failure.net_error(), Some(cert_verify::ERR_CERT_INVALID), "{version:?}: {failure}");
    }
}

#[test]
fn verification_time_controls_ct_log_list_timeliness() {
    let set = parameter_set!(ML_DSA_44, "44");
    for (unix_seconds, expected) in [
        (1_796_860_800, tls_client::CtCompliance::NotEnoughScts),
        (1_797_255_588, tls_client::CtCompliance::BuildNotTimely),
    ] {
        let trust = vec![TrustEntry { kind: TrustKind::Anchor, der: set.root.to_vec(), dns_names: Vec::new(), cidrs: Vec::new() }];
        let client = BrowserTls::new(CertificatePolicy::new(trust).with_verification_time(unix_seconds));
        let stream = run(client.connect(Origin::ml_dsa(&set, CertificateVerify::Signed), "verified.https.test", &[])).unwrap();
        assert_eq!(stream.certificate_transparency(), Some(expected), "timestamp {unix_seconds}");
    }
}
