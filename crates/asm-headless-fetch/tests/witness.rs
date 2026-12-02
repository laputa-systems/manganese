use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use asm_headless_fetch::{ConnectionCounter, fetch_through};
use asm_headless_fetch::test_support::{CancellationWiring, Relay, RelayMode, cancel_during_handshake, endpoint, fetch, http_get, run_cancellation, spawn_relay};
use http1::client::SendError;
use socks_egress::NetError;

const SOCKS_DOMAIN_ADDRESS: u8 = 3;

fn idle_origin() -> TcpListener {
    let origin = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).expect("the origin binds loopback");
    origin.set_nonblocking(true).expect("a nonblocking origin");
    origin
}

fn assert_origin_untouched(origin: &TcpListener) {
    match origin.accept() {
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
        Ok((_, peer)) => panic!("the fetch dialed its destination directly from {peer}"),
        Err(error) => panic!("the origin listener failed: {error}"),
    }
}

#[test]
fn endpoint_starts_and_stays_reachable() {
    let service = endpoint();
    let address = service.local_addr();
    for round in 0..3 {
        let response = http_get(address, "/json/version");
        assert!(response.starts_with(b"HTTP/1.1 200 OK\r\n"), "round {round}");
        let text = String::from_utf8_lossy(&response);
        assert!(text.contains("\"Browser\": \"Chrome/156.0.8078.79\""), "round {round}");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(http_get(address, "/json/list").starts_with(b"HTTP/1.1 200 OK\r\n"));
}

#[test]
fn http_fetch_traverses_the_local_socks5_relay() {
    let body = b"delivered-through-socks5".to_vec();
    let mut relay = spawn_relay(RelayMode::Complete(body.clone()));
    let observed = fetch(&relay);
    assert_eq!(observed, body);
    let details = relay.observations();
    assert!(details.handshake.load(Ordering::SeqCst), "the SOCKS5 handshake completed");
    assert_eq!(*details.connect_target.lock().expect("target lock"), "manganese.invalid:8123");
    assert_eq!(*details.connect_address_type.lock().expect("address type lock"), Some(SOCKS_DOMAIN_ADDRESS));
    let request = details.request.lock().expect("request lock").clone();
    assert!(request.starts_with("GET /witness HTTP/1.1\r\n"), "the accepted client wrote the request");
    assert!(request.to_ascii_lowercase().contains("host: manganese.invalid:8123\r\n"));
    relay.stop_and_join();
}

#[test]
fn controlled_deadline_cancellation_reaches_the_fetch_and_cleans_up() {
    let observation = run_cancellation(CancellationWiring { propagate: true, cleanup: true });
    assert_eq!(observation.outcome, "canceled");
    assert!(observation.request_seen, "the fetch was in flight at the relay");
    assert!(observation.body_len > 0 && observation.body_len < 64, "only a partial body arrived");
    assert_eq!(observation.retained_connections, 0, "no connection handle is retained");
    assert!(observation.peer_closed, "the relay saw the client close the connection");
    assert!(!observation.relay_timed_out, "the relay did not wait out a leaked socket");
}

#[test]
fn endpoint_and_relay_shut_down_cleanly() {
    let body = b"clean-shutdown".to_vec();
    let mut relay: Relay = spawn_relay(RelayMode::Complete(body.clone()));
    let service = endpoint();
    let address = service.local_addr();
    assert_eq!(fetch(&relay), body);
    assert!(relay.observations().server_closed.load(Ordering::SeqCst));

    drop(service);
    let refused = TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err();
    assert!(refused, "the endpoint listener is gone after shutdown");

    relay.stop_and_join();
    assert!(!relay.has_live_child(), "the relay stub left no child thread");
    assert_eq!(relay.counter().active(), 0, "no fetch socket is left open");
    assert!(
        std::net::TcpStream::connect(relay.address()).is_err(),
        "the relay listener is gone after shutdown"
    );
}

#[test]
fn negative_control_missing_cancellation_propagation_is_detected() {
    let observation = run_cancellation(CancellationWiring { propagate: false, cleanup: true });
    assert_eq!(observation.outcome, "watchdog", "without the deadline race the fetch never cancels");
    assert!(observation.request_seen, "the broken wiring still reached the relay");
}

#[test]
fn negative_control_missing_cleanup_leaves_the_peer_open() {
    let observation = run_cancellation(CancellationWiring { propagate: true, cleanup: false });
    assert_eq!(observation.outcome, "canceled", "the deadline still reaches the fetch");
    assert!(observation.retained_connections > 0, "an unreleased connection handle is a leaked socket");
}

#[test]
fn loopback_fetches_use_the_relay_and_never_the_origin_socket() {
    let origin = idle_origin();
    let port = origin.local_addr().expect("the origin has an address").port();
    let body = b"loopback-through-socks5".to_vec();
    let mut relay = spawn_relay(RelayMode::Complete(body.clone()));
    let observed = fetch_through(relay.address(), relay.counter().clone(), &format!("http://127.0.0.1:{port}/loopback"))
        .expect("the loopback fetch completes through the relay");
    assert_eq!(observed, body);
    let details = relay.observations();
    assert_eq!(*details.connect_target.lock().expect("target lock"), format!("127.0.0.1:{port}"));
    assert_eq!(*details.connect_address_type.lock().expect("address type lock"), Some(SOCKS_DOMAIN_ADDRESS));
    assert_origin_untouched(&origin);
    relay.stop_and_join();
}

#[test]
fn a_refusing_relay_fails_the_fetch_without_a_direct_fallback() {
    let origin = idle_origin();
    let port = origin.local_addr().expect("the origin has an address").port();
    let refusing = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).expect("a port to free");
    let relay = refusing.local_addr().expect("the freed port");
    drop(refusing);
    let counter = Arc::new(ConnectionCounter::default());
    match fetch_through(relay, counter.clone(), &format!("http://127.0.0.1:{port}/")) {
        Err(SendError::Connect(error)) => assert_eq!(error.net_error(), NetError::ProxyConnectionFailed),
        other => panic!("the fetch must fail at the relay, got {:?}", other.map(|body| body.len())),
    }
    assert_eq!(counter.active(), 0, "no relay socket was opened");
    assert_origin_untouched(&origin);
}

#[test]
fn controlled_deadline_cancellation_during_the_socks_handshake_closes_the_relay_socket() {
    let observation = cancel_during_handshake();
    assert_eq!(observation.outcome, "canceled");
    assert_eq!(observation.retained_connections, 0, "no connection handle is retained");
    assert_eq!(observation.active_connections, 0, "the canceled handshake dropped its relay stream");
    assert!(observation.peer_closed, "the relay saw the client close during the handshake");
    assert!(!observation.relay_timed_out, "the relay did not wait out a leaked socket");
}
