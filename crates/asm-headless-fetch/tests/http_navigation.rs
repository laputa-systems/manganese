use std::sync::atomic::Ordering;
use std::time::Duration;

use asm_headless_fetch::{Cdp, FetchError, NetLog, http_navigate_cancellable};
use asm_headless_fetch::test_support::{RelayMode, spawn_relay};
use runtime::Deadline;

const URL: &str = "http://forms.test/workload";

#[test]
fn navigation_returns_response_and_uses_the_socks_proxy() {
    let response = b"HTTP/1.1 201 Created\r\nContent-Length: 4\r\nX-Thing: a\r\nX-Thing: b\r\n\r\npage".to_vec();
    let mut relay = spawn_relay(RelayMode::Capture { response });
    let (_trigger, deadline) = Deadline::controlled();
    let cdp = Cdp::enabled();
    let result = smol::block_on(http_navigate_cancellable(relay.address(), relay.counter().clone(), URL, deadline, &NetLog::disabled(), &cdp));
    relay.stop_and_join();
    let response = result.expect("the response completes");
    assert_eq!(response.status, 201);
    assert_eq!(response.body, b"page");
    let values: Vec<_> = response.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"x-thing")).map(|(_, value)| value.as_slice()).collect();
    assert_eq!(values, [b"a".as_slice(), b"b".as_slice()]);
    assert_eq!(*relay.observations().connect_target.lock().unwrap(), "forms.test:80");
    assert!(relay.observations().request_bytes.lock().unwrap().starts_with(b"GET /workload HTTP/1.1\r\n"));
    assert!(cdp.render().iter().any(|event| event.contains("Network.responseReceived")));
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn dropped_navigation_cancels_the_tunnel_and_cdp() {
    let (sent, seen) = smol::channel::bounded(1);
    let (observed, closed) = smol::channel::bounded(1);
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let mut relay = spawn_relay(RelayMode::Stall { request_seen: sent, release: released, observed });
    let (_trigger, deadline) = Deadline::controlled();
    let cdp = Cdp::enabled();
    let log = NetLog::disabled();
    let reached = smol::block_on(smol::future::or(
        async { let _ = http_navigate_cancellable(relay.address(), relay.counter().clone(), URL, deadline, &log, &cdp).await; false },
        async { smol::future::or(async { seen.recv().await.is_ok() }, async { smol::Timer::after(Duration::from_secs(5)).await; false }).await },
    ));
    let _ = release.try_send(());
    let observed = smol::block_on(smol::future::or(async { closed.recv().await.is_ok() }, async { smol::Timer::after(Duration::from_secs(5)).await; false }));
    relay.stop_and_join();
    assert!(reached && observed && relay.observations().peer_closed.load(Ordering::SeqCst));
    assert_eq!(relay.counter().active(), 0);
    assert!(cdp.render().last().unwrap().contains("\"canceled\":true"));
}

#[test]
fn deadline_cancels_a_pending_response() {
    let (sent, seen) = smol::channel::bounded(1);
    let (observed, closed) = smol::channel::bounded(1);
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let mut relay = spawn_relay(RelayMode::Stall { request_seen: sent, release: released, observed });
    let (trigger, deadline) = Deadline::controlled();
    let cdp = Cdp::enabled();
    std::thread::scope(|scope| {
        let trigger = scope.spawn(move || {
            let reached = smol::block_on(smol::future::or(async { seen.recv().await.is_ok() }, async { smol::Timer::after(Duration::from_secs(5)).await; false }));
            trigger.fire(Duration::ZERO).unwrap();
            let _ = release.try_send(());
            reached
        });
        let result = smol::block_on(http_navigate_cancellable(relay.address(), relay.counter().clone(), URL, deadline, &NetLog::disabled(), &cdp));
        assert!(trigger.join().unwrap());
        assert!(matches!(result, Err(FetchError::Cancelled)));
    });
    let observed = smol::block_on(smol::future::or(async { closed.recv().await.is_ok() }, async { smol::Timer::after(Duration::from_secs(5)).await; false }));
    relay.stop_and_join();
    assert!(observed && relay.observations().peer_closed.load(Ordering::SeqCst));
    assert!(cdp.render().last().unwrap().contains("\"canceled\":true"));
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn dropping_during_socks_handshake_closes_the_connect_job() {
    let (sent, seen) = smol::channel::bounded(1);
    let (observed, closed) = smol::channel::bounded(1);
    let mut relay = spawn_relay(RelayMode::StallHandshake { greeting_seen: sent, observed });
    let (_trigger, deadline) = Deadline::controlled();
    let cdp = Cdp::enabled();
    let log = NetLog::enabled();
    let reached = smol::block_on(smol::future::or(
        async { let _ = http_navigate_cancellable(relay.address(), relay.counter().clone(), URL, deadline, &log, &cdp).await; false },
        async { smol::future::or(async { seen.recv().await.is_ok() }, async { smol::Timer::after(Duration::from_secs(5)).await; false }).await },
    ));
    let observed = smol::block_on(smol::future::or(async { closed.recv().await.is_ok() }, async { smol::Timer::after(Duration::from_secs(5)).await; false }));
    relay.stop_and_join();
    assert!(reached && observed);
    let lines = log.render();
    assert!(lines.iter().any(|line| line == "TCP_CONNECT_JOB_CONNECT|PHASE_END|SOCKS_CONNECT_JOB|1|"));
    assert!(lines.iter().any(|line| line == "SOCKS_CONNECT_JOB_CONNECT|PHASE_END|SOCKS_CONNECT_JOB|1|net_error=-3"));
    assert!(lines.iter().any(|line| line == "CONNECT_JOB|PHASE_END|SOCKS_CONNECT_JOB|1|"));
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn invalid_and_pre_cancelled_navigation_do_not_dial() {
    let mut relay = spawn_relay(RelayMode::Capture { response: Vec::new() });
    let (trigger, deadline) = Deadline::controlled();
    trigger.fire(Duration::ZERO).unwrap();
    let result = smol::block_on(http_navigate_cancellable(relay.address(), relay.counter().clone(), URL, deadline, &NetLog::disabled(), &Cdp::disabled()));
    assert!(matches!(result, Err(FetchError::Cancelled)));
    let (_trigger, deadline) = Deadline::controlled();
    let result = smol::block_on(http_navigate_cancellable(relay.address(), relay.counter().clone(), "https://forms.test/", deadline, &NetLog::disabled(), &Cdp::disabled()));
    assert!(matches!(result, Err(FetchError::InvalidTarget)));
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn public_transport_retains_encoded_bytes_with_or_without_cdp() {
    let encoded = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03\x03\x00\x00\x00\x00\x00\x00\x00\x00\x00";
    for cdp in [Cdp::enabled(), Cdp::disabled()] {
        let mut wire = format!("HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n", encoded.len()).into_bytes();
        wire.extend_from_slice(encoded);
        let mut relay = spawn_relay(RelayMode::Capture { response: wire });
        let (_trigger, deadline) = Deadline::controlled();
        let result = smol::block_on(http_navigate_cancellable(relay.address(), relay.counter().clone(), URL, deadline, &NetLog::disabled(), &cdp));
        relay.stop_and_join();
        assert_eq!(result.unwrap().body, encoded);
    }
}
