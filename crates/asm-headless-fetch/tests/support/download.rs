use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use asm_headless_fetch::NavigationService;
use asm_headless_fetch::test_support::{Relay, RelayMode, spawn_relay_on};

pub(super) enum DownloadProbeProfile { InMemory, VerifyHistory }

pub(super) fn run_document_download_probe(
    name: &str,
    relay_port: u16,
    profile_mode: DownloadProbeProfile,
    start: impl FnOnce(SocketAddr, &Relay, PathBuf, PathBuf) -> NavigationService,
) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("document-downloads-{name}-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let downloads = root.join("downloads");
    let profile = root.join("profile");
    std::fs::create_dir(&downloads).unwrap();
    let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_download.py");
    let mut peer = Command::new("python3").arg("-B").arg(&probe).arg(&downloads)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut origin = String::new();
    BufReader::new(peer.stdout.take().unwrap()).read_line(&mut origin).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", relay_port)).unwrap();
    let mut relay = spawn_relay_on(listener, RelayMode::Forward(origin.trim().parse().unwrap()));
    let service = start(SocketAddr::from(([127, 0, 0, 1], 0)), &relay, downloads, profile.clone());
    writeln!(peer.stdin.take().unwrap(), "http://{}", service.endpoint().local_addr()).unwrap();
    assert!(peer.wait().unwrap().success(), "the appliance client should observe the downloaded files and their terminal events");
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
    if matches!(profile_mode, DownloadProbeProfile::VerifyHistory) {
        let history = Command::new("python3").arg("-B").arg(probe).arg("--history-only").arg(profile).output().unwrap();
        assert!(history.status.success(), "{}", String::from_utf8_lossy(&history.stderr));
    }
    std::fs::remove_dir_all(root).unwrap();
}
