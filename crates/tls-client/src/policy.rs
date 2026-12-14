use std::borrow::Cow;
use std::sync::Arc;

use rustls::client::{ClientHelloProfile, Resumption};
use rustls::crypto::hpke::{HpkeAead, HpkeKdf, HpkeSymmetricCipherSuite};
use rustls::crypto::kx::{NamedGroup, SupportedKxGroup};
use rustls::crypto::{CipherSuite, CryptoProvider, SignatureScheme};
use rustls::ClientConfig;
use rustls_graviola::{kx, suites};

use crate::decompress::BROTLI;
use crate::verifier::HandshakeVerifier;

pub(crate) const CIPHER_SUITES: [CipherSuite; 15] = [
    CipherSuite::TLS13_AES_128_GCM_SHA256,
    CipherSuite::TLS13_AES_256_GCM_SHA384,
    CipherSuite::TLS13_CHACHA20_POLY1305_SHA256,
    CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256,
    CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256,
    CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384,
    CipherSuite::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384,
    CipherSuite::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256,
    CipherSuite::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256,
    CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA,
    CipherSuite::TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA,
    CipherSuite::TLS_RSA_WITH_AES_128_GCM_SHA256,
    CipherSuite::TLS_RSA_WITH_AES_256_GCM_SHA384,
    CipherSuite::TLS_RSA_WITH_AES_128_CBC_SHA,
    CipherSuite::TLS_RSA_WITH_AES_256_CBC_SHA,
];

pub(crate) const VERIFY_SCHEMES: [SignatureScheme; 11] = [
    SignatureScheme::ML_DSA_44,
    SignatureScheme::ML_DSA_65,
    SignatureScheme::ML_DSA_87,
    SignatureScheme::ECDSA_NISTP256_SHA256,
    SignatureScheme::RSA_PSS_SHA256,
    SignatureScheme::RSA_PKCS1_SHA256,
    SignatureScheme::ECDSA_NISTP384_SHA384,
    SignatureScheme::RSA_PSS_SHA384,
    SignatureScheme::RSA_PKCS1_SHA384,
    SignatureScheme::RSA_PSS_SHA512,
    SignatureScheme::RSA_PKCS1_SHA512,
];

const KEY_SHARE_GROUPS: [NamedGroup; 2] = [NamedGroup::X25519MLKEM768, NamedGroup::X25519];

pub(crate) static SUPPORTED_GROUPS: [&dyn SupportedKxGroup; 4] = [kx::X25519MLKEM768, &kx::X25519, &kx::P256, &kx::P384];

fn provider() -> CryptoProvider {
    let mut provider = rustls_graviola::default_provider();
    provider.kx_groups = Cow::Borrowed(&SUPPORTED_GROUPS);
    provider.tls12_cipher_suites.to_mut().extend([
        suites::TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA,
        suites::TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA,
        suites::TLS_RSA_WITH_AES_128_CBC_SHA,
        suites::TLS_RSA_WITH_AES_256_CBC_SHA,
    ]);
    provider
}

fn profile() -> ClientHelloProfile {
    let mut profile = ClientHelloProfile::new(CIPHER_SUITES.to_vec());
    profile.key_share_groups = KEY_SHARE_GROUPS.to_vec();
    profile.grease = true;
    profile.grease_signature_algorithms = true;
    profile.permute_extensions = true;
    profile.ech_grease = Some(HpkeSymmetricCipherSuite { kdf_id: HpkeKdf::HKDF_SHA256, aead_id: HpkeAead::AES_128_GCM });
    profile
}

pub(crate) fn client_config() -> ClientConfig {
    let mut config = ClientConfig::builder(Arc::new(provider()))
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(HandshakeVerifier::default()))
        .with_no_client_auth()
        .expect("the browser profile is a valid client configuration");
    config.resumption = Resumption::default();
    config.cert_decompressors = vec![&BROTLI];
    config.client_hello_profile = Some(profile());
    config
}
