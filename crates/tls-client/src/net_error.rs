use std::fmt;

use rustls::error::{AlertDescription, Error, PeerIncompatible, PeerMisbehaved};

/// The Chromium net errors a TLS handshake or record layer can end with,
/// apart from certificate verification errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NetError {
    ConnectionClosed = -100,
    SslProtocolError = -107,
    SslVersionOrCipherMismatch = -113,
    BadSslClientAuthCert = -117,
    SslDecompressionFailureAlert = -125,
    SslBadRecordMacAlert = -126,
    SslDecryptErrorAlert = -153,
    SslUnrecognizedNameAlert = -159,
    Tls13DowngradeDetected = -180,
}

impl NetError {
    pub fn code(self) -> i32 {
        self as i32
    }

    pub fn name(self) -> &'static str {
        match self {
            NetError::ConnectionClosed => "ERR_CONNECTION_CLOSED",
            NetError::SslProtocolError => "ERR_SSL_PROTOCOL_ERROR",
            NetError::SslVersionOrCipherMismatch => "ERR_SSL_VERSION_OR_CIPHER_MISMATCH",
            NetError::BadSslClientAuthCert => "ERR_BAD_SSL_CLIENT_AUTH_CERT",
            NetError::SslDecompressionFailureAlert => "ERR_SSL_DECOMPRESSION_FAILURE_ALERT",
            NetError::SslBadRecordMacAlert => "ERR_SSL_BAD_RECORD_MAC_ALERT",
            NetError::SslDecryptErrorAlert => "ERR_SSL_DECRYPT_ERROR_ALERT",
            NetError::SslUnrecognizedNameAlert => "ERR_SSL_UNRECOGNIZED_NAME_ALERT",
            NetError::Tls13DowngradeDetected => "ERR_TLS13_DOWNGRADE_DETECTED",
        }
    }

    /// Chromium's `MapOpenSSLErrorSSL` for the BoringSSL reason behind `error`.
    ///
    /// `awaiting_server_hello` is BoringSSL's `ssl_hs_read_server_hello` wait
    /// state, in which a handshake_failure alert is a rejected ClientHello.
    pub(crate) fn from_tls(error: &Error, awaiting_server_hello: bool) -> Self {
        match error {
            Error::AlertReceived(alert) => match *alert {
                AlertDescription::HandshakeFailure if awaiting_server_hello => NetError::SslVersionOrCipherMismatch,
                AlertDescription::ProtocolVersion | AlertDescription::InsufficientSecurity => NetError::SslVersionOrCipherMismatch,
                AlertDescription::BadCertificate
                | AlertDescription::UnsupportedCertificate
                | AlertDescription::CertificateRevoked
                | AlertDescription::CertificateExpired
                | AlertDescription::CertificateUnknown
                | AlertDescription::CertificateRequired
                | AlertDescription::UnknownCa => NetError::BadSslClientAuthCert,
                AlertDescription::DecompressionFailure => NetError::SslDecompressionFailureAlert,
                AlertDescription::BadRecordMac => NetError::SslBadRecordMacAlert,
                AlertDescription::DecryptError => NetError::SslDecryptErrorAlert,
                AlertDescription::UnrecognizedName => NetError::SslUnrecognizedNameAlert,
                _ => NetError::SslProtocolError,
            },
            Error::PeerIncompatible(PeerIncompatible::ServerDoesNotSupportTls12Or13 | PeerIncompatible::ServerTlsVersionIsDisabledByOurConfig) => {
                NetError::SslVersionOrCipherMismatch
            }
            Error::PeerMisbehaved(PeerMisbehaved::AttemptedDowngradeToTls12WhenTls13IsSupported) => NetError::Tls13DowngradeDetected,
            _ => NetError::SslProtocolError,
        }
    }
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}
