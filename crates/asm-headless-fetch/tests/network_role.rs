use std::net::SocketAddr;
use std::process::Command;
use std::time::Duration;

use asm_headless_fetch::network_role::{NetworkRole, RequestError};
use asm_headless_fetch::{Closing, HttpsOrigin, OriginScript, RelayMode, spawn_relay};
use runtime::Deadline;

fn spawn(relay: SocketAddr) -> NetworkRole {
    let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
    command.arg("--network-role").arg(relay.to_string());
    let role = NetworkRole::spawn(command).unwrap();
    assert_ne!(role.pid(), std::process::id());
    role
}

#[test]
fn an_execed_network_role_sends_http_and_verified_tls_through_socks() {
    let origin = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nSet-Cookie: a=1\r\nSet-Cookie: b=2\r\nContent-Length: 6\r\nConnection: close\r\n\r\nsecure".to_vec(),
        closing: Closing::CloseNotify,
    });
    let mut h2 = HttpsOrigin::new(OriginScript::H2Respond { body: b"multiplexed".to_vec(), closing: Closing::CloseNotify });
    h2.alpn = vec![b"h2".to_vec()];
    let large: Vec<u8> = (0..140_000).map(|offset| (offset % 251) as u8).collect();
    for (mode, url, expected, target) in [
        (RelayMode::Complete(large.clone()), "http://forms.test/process", large.as_slice(), "forms.test:80"),
        (RelayMode::Https(origin), "https://verified.https.test/process", b"secure".as_slice(), "verified.https.test:443"),
        (RelayMode::Https(h2), "https://verified.https.test/process-h2", b"multiplexed".as_slice(), "verified.https.test:443"),
    ] {
        let mut relay = spawn_relay(mode);
        let mut worker = spawn(relay.address());
        let response = smol::block_on(worker.fetch(url, Deadline::after(Duration::from_secs(5)).unwrap())).unwrap();
        assert_eq!(response.body, expected);
        assert_eq!(response.status, 200);
        assert_eq!(*relay.observations().connect_target.lock().unwrap(), target);
        if expected == b"secure" {
            let cookies: Vec<_> = response.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"set-cookie"))
                .map(|(_, value)| value.as_slice()).collect();
            assert_eq!(cookies, [b"a=1", b"b=2"]);
        }
        assert!(worker.close().unwrap().success());
        relay.stop_and_join();
        assert_eq!(relay.counter().active(), 0);
    }
}

#[test]
fn the_network_role_propagates_certificate_rejection() {
    let origin = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let mut worker = spawn(relay.address());
    let result = smol::block_on(worker.fetch("https://wrong-host.test/certificate", Deadline::after(Duration::from_secs(5)).unwrap()));
    assert!(matches!(result, Err(RequestError::Network(-200))), "{result:?}");
    assert!(worker.close().unwrap().success());
    relay.stop_and_join();
}

#[test]
fn a_cancellation_reaches_the_tls_socket_and_the_process_can_fetch_again() {
    let (hello_seen, hello) = smol::channel::bounded(1);
    let (observed, closed) = smol::channel::bounded(1);
    let stalled = HttpsOrigin::new(OriginScript::StallHandshake { hello_seen, observed });
    let answer = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![stalled, answer]));
    let mut worker = spawn(relay.address());
    let (trigger, deadline) = Deadline::controlled();
    smol::block_on(async {
        let exercise = async {
            let fetch = worker.fetch("https://verified.https.test/stalled", deadline);
            let cancel = async { hello.recv().await.unwrap(); trigger.fire(Duration::ZERO).unwrap(); };
            let (result, ()) = smol::future::zip(fetch, cancel).await;
            assert!(matches!(result, Err(RequestError::Cancelled)));
            closed.recv().await.unwrap();
        };
        smol::future::or(exercise, async { smol::Timer::after(Duration::from_secs(8)).await; panic!("role did not close the stalled TLS connection") }).await;
        let response = worker.fetch("https://verified.https.test/again", Deadline::after(Duration::from_secs(5)).unwrap()).await.unwrap();
        assert_eq!(response.body, b"ok");
    });
    assert!(worker.close().unwrap().success());
    relay.stop_and_join();
}
