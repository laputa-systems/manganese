use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use asm_headless_fetch::NavigationService;
use asm_headless_fetch::network_role::NetworkRole;
use asm_headless_fetch::test_support::{Closing, HttpsOrigin, OriginScript, RelayMode, spawn_relay_on};

pub(super) struct CdpProbe(pub(super) Child);

impl Drop for CdpProbe {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(Some(_))) { return; }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn held_target(endpoint: &str, url: &str) -> CdpProbe {
    let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/initial_navigation.py");
    let child = Command::new("python3").arg("-B").arg(harness).args([endpoint, url, "attach"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut probe = CdpProbe(child);
    let mut target = String::new();
    BufReader::new(probe.0.stdout.take().unwrap()).read_line(&mut target).unwrap();
    assert!(!target.trim().is_empty());
    probe
}

pub(super) fn close_target(mut probe: CdpProbe) {
    writeln!(probe.0.stdin.take().unwrap(), "close").unwrap();
    assert!(probe.0.wait().unwrap().success());
}

pub(super) fn wait_signal(receiver: smol::channel::Receiver<()>) -> bool {
    smol::block_on(smol::future::or(async { receiver.recv().await.is_ok() },
        async { smol::Timer::after(Duration::from_secs(5)).await; false }))
}

pub(super) fn check_navigation(endpoint: &str, url: &str, protocol: &str) {
    let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_navigation.py");
    let output = Command::new("python3").arg("-B").arg(harness)
        .args([endpoint, url, "200", protocol, url]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

pub(super) fn check_cancellation_and_reuse(listener: TcpListener, start: impl FnOnce(SocketAddr) -> NetworkRole) {
    let (request_seen, seen) = smol::channel::bounded(1);
    let (observed, closed) = smol::channel::bounded(1);
    let first = HttpsOrigin::new(OriginScript::StallResponse { request_seen, observed });
    let second = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nagain".to_vec(),
        closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay_on(listener, RelayMode::HttpsSequence(vec![first, second]));
    let role = start(relay.address());
    let worker_pid = role.pid();
    let service = NavigationService::start_with_network_role(SocketAddr::from(([127, 0, 0, 1], 0)), role).unwrap();
    let trace = service.enable_network_diagnostics().unwrap();
    let endpoint = format!("http://{}", service.endpoint().local_addr());
    let probe = held_target(&endpoint, "https://verified.https.test/stalled");
    assert!(wait_signal(seen));
    close_target(probe);
    assert!(wait_signal(closed));
    check_navigation(&endpoint, "https://verified.https.test/after-close", "http/1.1");
    drop(service);
    relay.stop_and_join();

    let batch = trace.take();
    assert_eq!(batch.dropped, 0);
    let browser_pid = std::process::id();
    assert_request_trace(&batch.records, 1, &[(browser_pid, "browser.request_submitted"),
        (worker_pid, "network.factory_started"), (worker_pid, "network.request_started"), (browser_pid, "browser.cancel_requested"),
        (worker_pid, "network.request_cancelled"), (browser_pid, "browser.request_ended")]);
    assert_request_trace(&batch.records, 2, &[(browser_pid, "browser.request_submitted"),
        (worker_pid, "network.factory_started"), (worker_pid, "network.request_started"), (worker_pid, "network.response_head"),
        (browser_pid, "browser.native_response_head"), (browser_pid, "browser.response_head"),
        (browser_pid, "browser.native_body_read"), (worker_pid, "network.request_finished"),
        (browser_pid, "browser.request_ended")]);
}

fn assert_request_trace(records: &[diagnostics::Record], id: u64, expected: &[(u32, &str)]) {
    let field = diagnostics::OwnedField { name: "request".into(), value: diagnostics::OwnedValue::Unsigned(id) };
    let matches: Vec<_> = records.iter().filter(|record| record.fields.as_slice() == std::slice::from_ref(&field)).collect();
    assert_eq!(matches.iter().map(|record| (record.context.process, record.name.as_str())).collect::<Vec<_>>(), expected);
    let submitted = matches.first().unwrap().context.time_ns;
    let ended = matches.last().unwrap().context.time_ns;
    assert!(matches.iter().all(|record| record.context.thread > 0 && (submitted..=ended).contains(&record.context.time_ns)));
}
