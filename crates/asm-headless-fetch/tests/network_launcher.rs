#[path = "support/download.rs"]
mod download;

#[path = "support/cancellation.rs"]
mod cancellation;

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use asm_headless_fetch::network_role::NetworkRole;
use asm_headless_fetch::test_support::{ROOT, RelayMode, spawn_relay_on};

fn launcher() -> PathBuf {
    std::env::var_os("MANGANESE_LAUNCHER").map(PathBuf::from)
        .expect("set MANGANESE_LAUNCHER to the adapted document_service executable").canonicalize().unwrap()
}

fn worker(executable: &Path) -> NetworkRole {
    let mut command = Command::new(executable);
    command.arg("--network-role");
    let worker = NetworkRole::spawn_with_trust_anchor(command, ROOT).unwrap();
    assert_eq!(std::fs::read_link(format!("/proc/{}/exe", worker.pid())).unwrap(), executable);
    worker
}

#[test]
#[ignore = "requires the identified M4 launcher build"]
fn ordinary_launcher_serves_its_factory_and_shuts_down() {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 1080)).expect("the qualification namespace owns the appliance relay port");
    let mut relay = spawn_relay_on(listener, RelayMode::Complete(b"launcher response".to_vec()));
    let worker = worker(&launcher());
    let (head, body) = smol::block_on(async {
        let load = worker.start_native_document(-1, "http://document.test/launcher").await?;
        load.receive(|_| {}).await
    }).unwrap();
    assert_eq!(head.headers.response_code(), 200);
    assert_eq!(body, b"launcher response");
    relay.stop_and_join();
}

#[test]
#[ignore = "requires the identified M4 launcher build"]
fn ordinary_launcher_delivers_external_worker_signals() {
    let executable = launcher();
    for signal in [libc::SIGTERM, libc::SIGBUS, libc::SIGSEGV, libc::SIGSYS] {
        let worker = worker(&executable);
        // SAFETY: the owned child has not been reaped, so its PID cannot be reused.
        assert_eq!(unsafe { libc::kill(worker.pid() as libc::pid_t, signal) }, 0);
        assert_eq!(worker.close().unwrap().signal(), Some(signal));
    }
}

#[test]
#[ignore = "requires the identified M4 launcher build"]
fn ordinary_launcher_cancels_a_document_and_serves_the_next() {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 1080)).unwrap();
    cancellation::check_cancellation_and_reuse(listener, |_| worker(&launcher()));
}

#[test]
#[ignore = "requires the identified M4 launcher build"]
fn ordinary_launcher_delivers_and_cancels_streamed_attachments() {
    let mut trace = None;
    download::run_document_download_probe("launcher", 1080, download::DownloadProbeProfile::InMemory, |address, _, downloads, _| {
        let browser = asm_headless_fetch::NavigationService::start_with_network_role_and_download_directory(
            address, worker(&launcher()), downloads).unwrap();
        trace = browser.enable_network_diagnostics();
        browser
    });
    let events = trace.unwrap().take();
    assert_eq!(events.dropped, 0);
    for id in 1..=3 {
        let request = diagnostics::OwnedField { name: "request".into(), value: diagnostics::OwnedValue::Unsigned(id) };
        let reads = events.records.iter().filter(|record| record.name == "browser.native_body_read"
            && record.fields.as_slice() == std::slice::from_ref(&request)).count();
        assert_eq!(reads, 1, "attachment request {id} should read its body from the native pipe");
    }
}
