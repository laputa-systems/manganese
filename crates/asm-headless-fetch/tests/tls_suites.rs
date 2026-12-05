use std::sync::atomic::Ordering;

use asm_headless_fetch::{FetchError, HttpsDialError, HttpsFetch};
use asm_headless_fetch::test_support::{Closing, Credential, HttpsOrigin, OriginScript, Relay, RelayMode, Versions, fixture_tls, https_fetch, rsa_fixture_tls, spawn_relay};
use http1::client::SendError;
use rustls::error::{AlertDescription, PeerMisbehaved};
use tls_client::{BrowserTls, NetError, TlsFailure};

const ERR_SSL_PROTOCOL_ERROR: i32 = -107;

// (wire code, TLS version, credential) for the advertised suites an owned Rustls origin terminates. The origin has no
// static-RSA key exchange, so 009c, 009d, 002f and 0035 run only in the OpenSSL reference lane.
const SUPPORTED: [(u16, &str, Credential); 11] = [
    (0x1301, "tls1.3", Credential::Rsa),
    (0x1302, "tls1.3", Credential::Rsa),
    (0x1303, "tls1.3", Credential::Rsa),
    (0xc02b, "tls1.2", Credential::Ec),
    (0xc02f, "tls1.2", Credential::Rsa),
    (0xc02c, "tls1.2", Credential::Ec),
    (0xc030, "tls1.2", Credential::Rsa),
    (0xcca9, "tls1.2", Credential::Ec),
    (0xcca8, "tls1.2", Credential::Rsa),
    (0xc013, "tls1.2", Credential::Rsa),
    (0xc014, "tls1.2", Credential::Rsa),
];

fn response(body: &[u8]) -> Vec<u8> {
    let mut response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
    response.extend_from_slice(body);
    response
}

fn fetch(origin: HttpsOrigin, tls: &BrowserTls) -> (HttpsFetch, Relay) {
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let fetched = https_fetch(&relay, tls);
    relay.stop_and_join();
    (fetched, relay)
}

fn server_hello_selecting(suite: u16) -> Vec<u8> {
    let mut hello = vec![0x03, 0x03];
    hello.extend_from_slice(&[0x11; 32]);
    hello.push(0x00);
    hello.extend_from_slice(&suite.to_be_bytes());
    hello.push(0x00);
    hello.extend_from_slice(&[0x00, 0x05, 0xff, 0x01, 0x00, 0x01, 0x00]);
    let mut message = vec![0x02, 0x00, 0x00, hello.len() as u8];
    message.extend_from_slice(&hello);
    let mut answer = vec![0x16, 0x03, 0x03, 0x00, message.len() as u8];
    answer.extend_from_slice(&message);
    answer
}

#[test]
fn every_supported_suite_completes_and_carries_application_data() {
    for (suite, version, credential) in SUPPORTED {
        let body = b"suite-body".to_vec();
        let tls = if credential == Credential::Ec { fixture_tls() } else { rsa_fixture_tls() };
        let mut origin = HttpsOrigin::new(OriginScript::Respond { response: response(&body), closing: Closing::CloseNotify });
        origin.forced_suite = Some(suite);
        origin.credential = credential;
        if version == "tls1.2" {
            origin.versions = Versions::Tls12Only;
        }
        let (fetched, relay) = fetch(origin, &tls);
        let negotiated = *relay.observations().tls.negotiated_suite.lock().expect("suite lock");
        let server_name = relay.observations().tls.server_name.lock().expect("server name lock").clone();
        let body_received = fetched.outcome.unwrap_or_else(|error| panic!("{suite:04x} ({version}) must complete: {error:?}"));
        assert_eq!(body_received, body, "{suite:04x} carries application data");
        assert_eq!(negotiated, Some(suite), "{suite:04x} is the negotiated suite");
        assert_eq!(server_name.as_deref(), Some("verified.https.test"), "{suite:04x}");
        println!("{suite:04x} {version} completes, application data flows");
    }
}

#[test]
fn a_suite_outside_the_browser_profile_is_refused_at_selection() {
    let suite = 0xc009;
    let (fetched, relay) = fetch(HttpsOrigin::new(OriginScript::Answer(server_hello_selecting(suite))), &fixture_tls());
    match &fetched.outcome {
        Err(FetchError::Http1(SendError::Connect(HttpsDialError::Tls(TlsFailure::Handshake { net_error, source })))) => {
            assert_eq!(*net_error, NetError::SslProtocolError);
            assert!(matches!(source, rustls::Error::PeerMisbehaved(PeerMisbehaved::SelectedUnofferedCipherSuite)), "{source:?}");
        }
        other => panic!("{suite:04x} must be refused, got {other:?}"),
    }
    assert_eq!(fetched.outcome.as_ref().err().and_then(FetchError::net_error), Some(ERR_SSL_PROTOCOL_ERROR));
    let observations = relay.observations();
    assert_eq!(*observations.tls.client_alert.lock().expect("alert lock"), Some(AlertDescription::IllegalParameter));
    assert!(!observations.request_seen.load(Ordering::SeqCst));
    assert_eq!(relay.counter().active(), 0);
}
