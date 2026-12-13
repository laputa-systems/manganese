use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::MetadataExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Browser(Child);

struct Scratch(std::path::PathBuf);

impl Scratch {
    fn create() -> std::io::Result<Self> {
        for attempt in 0..100 {
            let path = std::env::temp_dir().join(format!("manganese-loader-reexec-{}-{attempt}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "could not allocate a unique loader test directory"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.local_addr().unwrap().port()
}

fn readiness(port: u16, deadline: Instant, child: &mut Child) -> String {
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("launcher exited before CDP readiness with {status}");
        }
        if Instant::now() >= deadline {
            panic!("CDP endpoint did not become ready");
        }
        if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) {
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            stream.write_all(b"GET /json/version HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").unwrap();
            let mut response = BufReader::new(stream);
            let mut status = String::new();
            response.read_line(&mut status).unwrap();
            assert!(status.starts_with("HTTP/1.1 200"), "{status:?}");
            let mut length = None;
            loop {
                let mut header = String::new();
                response.read_line(&mut header).unwrap();
                if header == "\r\n" { break; }
                if let Some((name, value)) = header.split_once(':') && name.eq_ignore_ascii_case("content-length") {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
            }
            let mut body = vec![0; length.unwrap()];
            response.read_exact(&mut body).unwrap();
            return String::from_utf8(body).unwrap();
        }
        std::thread::yield_now();
    }
}

fn websocket_close(url: &str, port: u16) {
    let address = url.strip_prefix("ws://").unwrap();
    let (host, path) = address.split_once('/').unwrap();
    let mut stream = TcpStream::connect((host, port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    write!(stream, "GET /{path} HTTP/1.1\r\nHost: {host}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: bG9hZGVyLXJlZXhlYy10ZXN0\r\nSec-WebSocket-Version: 13\r\n\r\n").unwrap();
    let mut headers = Vec::new();
    while !headers.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        headers.push(byte[0]);
    }
    assert!(headers.starts_with(b"HTTP/1.1 101"), "{headers:?}");
    let payload = br#"{"id":1,"method":"Browser.close"}"#;
    let mask = [11, 19, 23, 31];
    stream.write_all(&[0x81, 0x80 | payload.len() as u8]).unwrap();
    stream.write_all(&mask).unwrap();
    stream.write_all(&payload.iter().enumerate().map(|(index, byte)| byte ^ mask[index % 4]).collect::<Vec<_>>()).unwrap();
}

#[test]
fn launcher_started_through_musl_loader_reaches_cdp_and_shuts_down() {
    let executable = std::env::var_os("CARGO_BIN_EXE_document-service").unwrap();
    let executable = std::path::PathBuf::from(executable);
    let anchor = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/root.der");
    let scratch = Scratch::create().unwrap();
    let port = free_port();
    let mut browser = Browser(Command::new("/lib/ld-musl-x86_64.so.1")
        .arg(&executable)
        .arg(&anchor)
        .arg(format!("--remote-debugging-port={port}"))
        .arg(format!("--user-data-dir={}", scratch.0.join("profile").display()))
        .arg(format!("--disk-cache-dir={}", scratch.0.join("cache").display()))
        .env_clear()
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn().unwrap());
    let version = readiness(port, Instant::now() + Duration::from_secs(20), &mut browser.0);
    let version: serde_json_lenient::Value = serde_json_lenient::from_str(&version).unwrap();
    let endpoint = version["webSocketDebuggerUrl"].as_str().unwrap();
    let children = std::fs::read_to_string(format!("/proc/{}/task/{}/children", browser.0.id(), browser.0.id())).unwrap();
    let workers = children.split_whitespace().collect::<Vec<_>>();
    let [worker] = workers.as_slice() else {
        panic!("expected one network role child, found {children:?}");
    };
    let product = std::fs::metadata(&executable).unwrap();
    let worker_image = std::fs::metadata(format!("/proc/{worker}/exe")).unwrap();
    assert_eq!((product.dev(), product.ino()), (worker_image.dev(), worker_image.ino()));
    assert!(std::fs::read(format!("/proc/{worker}/environ")).unwrap().is_empty());
    for descriptor in std::fs::read_dir(format!("/proc/{worker}/fd")).unwrap() {
        let descriptor = descriptor.unwrap();
        if let Ok(metadata) = std::fs::metadata(descriptor.path()) {
            assert_ne!((product.dev(), product.ino()), (metadata.dev(), metadata.ino()), "role executable descriptor leaked into the child");
        }
    }
    websocket_close(endpoint, port);
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = browser.0.try_wait().unwrap() {
            assert!(status.success(), "browser exited with {status}");
            break;
        }
        assert!(Instant::now() < deadline, "Browser.close did not stop the launcher");
        std::thread::yield_now();
    }
}
