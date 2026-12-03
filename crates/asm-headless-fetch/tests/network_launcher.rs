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
