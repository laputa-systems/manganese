//! The cookie assembly witness: an accepted HTTP/1 response fills a candidate jar, the jar
//! selects the next request's `Cookie` header, the profile reopens through `profile-cookies`, and
//! the frozen browser reads the same cookies back.

use std::cell::RefCell;
use std::fs;
use std::future::Future;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use futures_io::{AsyncRead, AsyncWrite};
use h12tiny_core::runtime::AsyncIoTimer;
use http1::client::{self, Connected};
use http1::request::{CacheLoad, RequestInfo, UploadBody};
use http1::request_url::RequestUrl;
use http1::response_reader::ConnectionVerdict;
use http1::stream_parser::SocketLiveness;
use profile_cookies::{
    CanonicalCookie, CookieCrypto, Priority, SameSite, SessionCookies, SourceScheme, StoreConfig,
};
use smol::Task;
use socks_egress::{ConnectError, Destination, RelayDialer, SocksConnector, TcpRelay, Tunnel};

pub const ORIGIN: &str = "http://profile.test/";
pub const SECURE_ORIGIN: &str = "https://profile.test/";
pub const SESSION: &str = "manganese_session";
pub const PATH_COOKIE: &str = "manganese_path";
pub const DOMAIN: &str = "manganese_domain";
pub const SECURE: &str = "manganese_secure";
pub const PARTITIONED: &str = "manganese_partitioned";
pub const EXPIRED: &str = "manganese_expired";
pub const PARTITION_SITE: &str = "https://top.test";

const CONNECT_SUCCEEDED: [u8; 10] = [5, 0, 0, 1, 0, 0, 0, 0, 0, 0];

pub fn response_headers() -> Vec<u8> {
    let mut response = b"HTTP/1.1 200 OK\r\n".to_vec();
    for line in [
        format!("{SESSION}=alpha; Path=/; HttpOnly; SameSite=Lax"),
        format!("{PATH_COOKIE}=beta; Path=/app; SameSite=Strict; Max-Age=86400"),
        format!("{DOMAIN}=gamma; Domain=profile.test; Path=/; SameSite=Lax; Max-Age=86400"),
        format!("{SECURE}=delta; Path=/; Secure; SameSite=Lax; Max-Age=86400"),
    ] {
        response.extend_from_slice(b"Set-Cookie: ");
        response.extend_from_slice(line.as_bytes());
        response.extend_from_slice(b"\r\n");
    }
    response.extend_from_slice(b"Content-Length: 0\r\nConnection: close\r\n\r\n");
    response
}

pub struct Relay {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Vec<Vec<u8>>>>,
}

impl Relay {
    pub fn start() -> Self {
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).expect("the relay binds loopback");
        listener.set_nonblocking(true).expect("a nonblocking relay listener");
        let address = listener.local_addr().expect("the relay has an address");
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = thread::spawn(move || {
            let scripts = [response_headers(), b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()];
            let mut requests = Vec::new();
            for script in scripts {
                let mut stream = accept_until(&listener, &flag);
                requests.push(serve(&mut stream, &script));
            }
            requests
        });
        Self { address, stop, thread: Some(thread) }
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn finish(mut self) -> Vec<Vec<u8>> {
        self.thread.take().expect("the relay is joined once").join().expect("the relay thread finishes")
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn accept_until(listener: &TcpListener, stop: &AtomicBool) -> TcpStream {
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).expect("a blocking tunnel");
                stream.set_read_timeout(Some(Duration::from_secs(30))).expect("a bounded relay read");
                return stream;
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(!stop.load(Ordering::SeqCst), "the test stopped before the client connected");
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("the relay accepts: {error}"),
        }
    }
}

fn read_exactly(stream: &mut TcpStream, size: usize) -> Vec<u8> {
    let mut bytes = vec![0; size];
    stream.read_exact(&mut bytes).expect("the relay reads the client's SOCKS bytes");
    bytes
}

fn serve(stream: &mut TcpStream, response: &[u8]) -> Vec<u8> {
    let greeting = read_exactly(stream, 3);
    assert_eq!(greeting, [5, 1, 0], "the client offers one no-authentication method");
    stream.write_all(&[5, 0]).expect("the relay selects no authentication");
    let mut connect = read_exactly(stream, 5);
    let rest = usize::from(connect[4]) + 2;
    connect.extend(read_exactly(stream, rest));
    assert_eq!(&connect[..4], &[5, 1, 0, 3], "the client sends a domain-name CONNECT");
    let host = String::from_utf8_lossy(&connect[5..5 + usize::from(connect[4])]).into_owned();
    assert_eq!(host, "profile.test", "the CONNECT names the candidate origin");
    stream.write_all(&CONNECT_SUCCEEDED).expect("the relay accepts the CONNECT");
    let mut request = Vec::new();
    let mut chunk = [0u8; 4096];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).expect("the relay reads the tunneled request");
        assert_ne!(read, 0, "the client closed the tunnel before finishing its request");
        request.extend_from_slice(&chunk[..read]);
        assert!(request.len() < 1 << 20, "the request head is bounded");
    }
    stream.write_all(response).expect("the relay answers through the tunnel");
    request
}

pub struct Fetched {
    pub status: i32,
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    pub body: Vec<u8>,
}

#[derive(Clone, Copy)]
pub struct TestLiveness;

impl SocketLiveness for TestLiveness {
    fn has_undelivered_data(&self) -> bool {
        false
    }

    fn is_peer_open(&self) -> bool {
        false
    }
}

async fn dial<D>(egress: &SocksConnector<D>, destination: Destination) -> Result<Connected<Tunnel<D::Stream>>, ConnectError>
where
    D: RelayDialer,
    D::Stream: AsyncRead + AsyncWrite + Unpin + 'static,
{
    let stream = egress.connect(&destination).await?;
    Ok(Connected { stream, liveness: Arc::new(TestLiveness), verdict: Arc::new(ConnectionVerdict::default()) })
}

/// One GET through the accepted HTTP/1 client and SOCKS egress, with `cookie_line` as its `Cookie` header.
pub fn fetch(relay: SocketAddr, url: &str, cookie_line: &str) -> Fetched {
    let executor = smol::LocalExecutor::new();
    let info = RequestInfo {
        url: RequestUrl::parse(url).expect("a canonical request URL"),
        method: b"GET".to_vec(),
        cache_load: CacheLoad::Normal,
        upload: UploadBody::None,
        caller_headers: Vec::new(),
        referrer: None,
        user_agent: b"manganese-cookie-witness/1".to_vec(),
        accept_language: Vec::new(),
        cookie_line: cookie_line.as_bytes().to_vec(),
    };
    let request = http1::client::PreparedRequest::new(&info).expect("the request builds");
    let egress = SocksConnector::new(relay, TcpRelay, Arc::new(AsyncIoTimer));
    smol::block_on(executor.run(async {
        let tasks: Rc<RefCell<Vec<Task<()>>>> = Rc::new(RefCell::new(Vec::new()));
        let handles = tasks.clone();
        let exec = &executor;
        let spawn = move |future: Pin<Box<dyn Future<Output = ()>>>| {
            let task = exec.spawn(future);
            handles.borrow_mut().push(task);
        };
        let mut response = client::send(&request, |destination| dial(&egress, destination), &spawn)
            .await
            .expect("the accepted client completes the request");
        let status = response.headers.response_code();
        let headers = response.headers.header_lines().iter().map(|(name, value)| (name.to_vec(), value.to_vec())).collect();
        let mut body = Vec::new();
        while let Some(chunk) = response.next_chunk().await {
            body.extend_from_slice(&chunk.expect("the response body arrives"));
        }
        tasks.borrow_mut().clear();
        Fetched { status, headers, body }
    }))
}

pub fn set_cookie_lines(fetched: &Fetched) -> Vec<Vec<u8>> {
    fetched.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"set-cookie")).map(|(_, value)| value.clone()).collect()
}

pub fn store_config() -> StoreConfig {
    StoreConfig {
        session_cookies: SessionCookies::Restore,
        crypto: Some(CookieCrypto::posix()),
        registrable_domain: manganese_url::private_domain_and_registry,
    }
}

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("a repository root")
}

pub fn scratch(name: &str) -> PathBuf {
    let directory = repo_root().join(".work/tmp/asm-cookies").join(name);
    if directory.exists() {
        fs::remove_dir_all(&directory).expect("the scratch directory is removable");
    }
    fs::create_dir_all(&directory).expect("a scratch directory");
    directory
}

pub fn cookie_line(cookie: &CanonicalCookie) -> String {
    let expires = if cookie.is_persistent() { cookie.expiry.unix_micros().to_string() } else { "session".to_string() };
    let same_site = match cookie.same_site {
        SameSite::Unspecified => "Unspecified",
        SameSite::NoRestriction => "None",
        SameSite::Lax => "Lax",
        SameSite::Strict => "Strict",
    };
    let priority = match cookie.priority {
        Priority::Low => "Low",
        Priority::Medium => "Medium",
        Priority::High => "High",
    };
    let scheme = match cookie.source_scheme {
        SourceScheme::Unset => "Unset",
        SourceScheme::NonSecure => "NonSecure",
        SourceScheme::Secure => "Secure",
    };
    let partition = match &cookie.partition_key {
        Some(key) => format!("{},{}", key.top_level_site, u8::from(key.has_cross_site_ancestor)),
        None => "none".to_string(),
    };
    format!(
        "name={} value={} domain={} path={} expires={expires} secure={} httponly={} samesite={same_site} priority={priority} scheme={scheme} port={} partition={partition}",
        cookie.name,
        cookie.value,
        cookie.domain,
        cookie.path,
        u8::from(cookie.secure),
        u8::from(cookie.http_only),
        cookie.source_port,
    )
}

pub fn document_pairs(value: &str) -> Vec<String> {
    let mut pairs: Vec<String> = value.split("; ").filter(|pair| !pair.is_empty()).map(str::to_string).collect();
    pairs.sort();
    pairs
}

pub struct BrowserObserved {
    pub cookies: Vec<String>,
    pub document: String,
}

pub fn frozen_browser_cookies(profile: &Path) -> BrowserObserved {
    let script = repo_root().join("oracle/harness/profile-handoff/session.py");
    let output = Command::new("timeout")
        .arg("300")
        .arg("python3")
        .arg("-B")
        .arg(script)
        .arg("cookie-read")
        .arg(profile)
        .output()
        .expect("the browser driver starts");
    assert!(
        output.status.success(),
        "the frozen browser reads the candidate profile: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let cookies = stdout.lines().filter_map(|line| line.strip_prefix("cookie ")).map(str::to_string).collect();
    let document = stdout.lines().find_map(|line| line.strip_prefix("document ")).expect("a document.cookie line").to_string();
    BrowserObserved { cookies, document }
}
