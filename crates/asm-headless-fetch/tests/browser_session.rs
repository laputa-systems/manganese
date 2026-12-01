use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use asm_headless_fetch::{Closing, HttpsOrigin, NavigationService, OriginScript, RelayMode, fixture_tls, spawn_relay};

#[test]
fn the_appliance_client_navigates_http_and_https_through_flattened_sessions() {
    let mut h2 = HttpsOrigin::new(OriginScript::H2Respond { body: b"secure".to_vec(), closing: Closing::CloseNotify });
    h2.alpn = vec![b"h2".to_vec()];
    let cases = [
        ("http://forms.test/workload", "201", "http/1.1", RelayMode::Capture {
            response: b"HTTP/1.1 201 Created\r\nContent-Type: text/html\r\nContent-Length: 5\r\n\r\nplain".to_vec(),
        }, b"plain".as_slice()),
        ("https://verified.https.test/witness", "200", "h2", RelayMode::Https(h2), b"secure".as_slice()),
    ];
    let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_navigation.py");
    for (url, status, protocol, mode, body) in cases {
        let mut relay = spawn_relay(mode);
        let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(),
            Arc::clone(relay.counter()), fixture_tls).expect("the navigation service starts");
        let endpoint = format!("http://{}", service.endpoint().local_addr());
        let output = Command::new("python3").arg("-B").arg(&probe).args([&endpoint, url, status, protocol])
            .output().expect("the appliance CDP client runs");
        assert!(output.status.success(), "{url}: {}", String::from_utf8_lossy(&output.stderr));
        let frame = std::str::from_utf8(&output.stdout).expect("the client returned a frame id").trim();
        let before = Instant::now();
        let response = loop {
            if let Some(done) = service.take_completion(frame) { break done.outcome.expect("a completed document"); }
            assert!(before.elapsed() < Duration::from_secs(5), "{url}: missing completion");
            std::thread::yield_now();
        };
        assert_eq!(response.body, body, "{url}");
        drop(service);
        relay.stop_and_join();
        assert_eq!(relay.counter().active(), 0);
    }
}
