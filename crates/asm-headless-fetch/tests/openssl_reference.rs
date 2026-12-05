use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use asm_headless_fetch::HttpsFetch;
use asm_headless_fetch::test_support::{RelayMode, https_fetch, rsa_fixture_tls, spawn_relay};
use tls_client::BrowserTls;

const OPENSSL_READY_TIMEOUT: Duration = Duration::from_secs(5);

const OPENSSL_CIPHERS: [(u16, &str); 6] = [
    (0x009c, "AES128-GCM-SHA256"), (0x009d, "AES256-GCM-SHA384"),
    (0xc013, "ECDHE-RSA-AES128-SHA"), (0xc014, "ECDHE-RSA-AES256-SHA"),
    (0x002f, "AES128-SHA"), (0x0035, "AES256-SHA"),
];

struct OpenSslPeer {
    child: Child,
    address: SocketAddr,
}

impl Drop for OpenSslPeer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl OpenSslPeer {
    fn start(cipher: &str) -> Self {
        let directory = scratch(cipher);
        std::fs::write(directory.join("witness"), b"suite-body").expect("the peer's response file");
        let address = SocketAddr::from(([127, 0, 0, 1], free_port()));
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
        let child = Command::new("openssl")
            .args([
                "s_server",
                "-accept",
                &address.to_string(),
                "-certform",
                "DER",
                "-cert",
                data.join("rsa-leaf.der").to_str().expect("a UTF-8 certificate path"),
                "-keyform",
                "DER",
                "-key",
                data.join("rsa-leaf.key.der").to_str().expect("a UTF-8 key path"),
                "-tls1_2",
                "-cipher",
                cipher,
                "-WWW",
                "-quiet",
            ])
            .current_dir(&directory)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("openssl s_server starts");
        let peer = Self { child, address };
        peer.wait_until_listening();
        peer
    }

    fn wait_until_listening(&self) {
        let started = Instant::now();
        while TcpStream::connect(self.address).is_err() {
            assert!(started.elapsed() < OPENSSL_READY_TIMEOUT, "openssl s_server listens");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn scratch(cipher: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let directory = root.join(".work/tmp/https-openssl").join(cipher);
    std::fs::create_dir_all(&directory).expect("the peer scratch directory");
    directory
}

fn free_port() -> u16 {
    TcpListener::bind(("127.0.0.1", 0)).expect("a free loopback port").local_addr().expect("a local address").port()
}

fn fetch_from_openssl(cipher: &str, tls: &BrowserTls) -> (HttpsFetch, Option<u16>, OpenSslPeer) {
    let peer = OpenSslPeer::start(cipher);
    let mut relay = spawn_relay(RelayMode::Forward(peer.address));
    let fetched = https_fetch(&relay, tls);
    relay.stop_and_join();
    let negotiated = *relay.observations().tls.negotiated_suite.lock().expect("suite lock");
    (fetched, negotiated, peer)
}

#[test]
#[ignore = "OpenSSL reference lane: run through make openssl-reference"]
fn openssl_terminates_the_cbc_and_static_rsa_suites() {
    let tls = rsa_fixture_tls();
    for (suite, cipher) in OPENSSL_CIPHERS {
        let (fetched, negotiated, peer) = fetch_from_openssl(cipher, &tls);
        let body = fetched.outcome.unwrap_or_else(|error| panic!("{suite:04x} must complete against openssl s_server: {error:?}"));
        assert_eq!(body, b"suite-body", "{suite:04x} carries application data");
        assert_eq!(negotiated, Some(suite), "{suite:04x} is the negotiated suite");
        println!("{suite:04x} completes against openssl s_server, application data flows");
        drop(peer);
    }
}
