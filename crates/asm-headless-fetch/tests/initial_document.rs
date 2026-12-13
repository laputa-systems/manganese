use std::io::{BufRead, BufReader, Read, Write};
use std::net::SocketAddr;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use asm_headless_fetch::{CorsResourceError, DocumentResourceError, DocumentResourceRequest, DocumentStreamedResourceRequest, EventSourceClose, EventSourceCredentials, EventSourceEvent, EventSourceRequest, EventSourceStream, FetchError, NavigationProfile, NavigationService, ResourceMode, ResourceRedirectMode, ResourceResponse};
use asm_headless_fetch::test_support::{Closing, HTTPS_URL, HttpsOrigin, OriginScript, RelayMode, fixture_tls, spawn_relay};
use asm_headless_fetch::network_role::NetworkRole;
use net_policy::cors::{CorsError, CredentialsMode};
use runtime::Deadline;

struct Probe(Child);

impl Drop for Probe {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(Some(_))) { return; }
        if let Err(error) = self.0.kill() { eprintln!("could not stop CDP probe: {error}"); }
        if let Err(error) = self.0.wait() { eprintln!("could not reap CDP probe: {error}"); }
    }
}

// Owns the watchdog and its renderer as one process group, including unwinding.
struct BlinkProcess {
    child: Child,
    finished: bool,
}

impl BlinkProcess {
    fn spawn(command: &mut Command) -> std::io::Result<Self> {
        command.process_group(0).spawn().map(|child| Self { child, finished: false })
    }

    fn finish(&mut self) -> std::io::Result<(std::process::ExitStatus, Vec<u8>)> {
        let mut output = Vec::new();
        self.child.stdout.take().expect("the witness has stdout").take(1025).read_to_end(&mut output)?;
        if output.len() > 1024 { return Err(std::io::Error::other("Blink witness output exceeds 1024 bytes")); }
        let status = self.child.wait()?;
        self.finished = true;
        Ok((status, output))
    }
}

impl Drop for BlinkProcess {
    fn drop(&mut self) {
        if self.finished { return; }
        let group = i32::try_from(self.child.id()).expect("Linux process IDs fit in i32");
        // SAFETY: spawn created a process group whose ID is the child PID.
        if unsafe { libc::kill(-group, libc::SIGKILL) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) { eprintln!("could not stop Blink process group: {error}"); }
        }
        if let Err(error) = self.child.wait() { eprintln!("could not reap Blink watchdog: {error}"); }
    }
}

#[test]
fn blink_process_cleans_up_after_early_write_failure() {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    asm_headless_fetch::network_role::install_broken_pipe_policy().unwrap();
    let mut command = Command::new("sh");
    command.args(["-c", "exec 0<&-; sleep 60 </dev/null & printf '%s\\n' \"$!\"; wait"])
        .stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut process = BlinkProcess::spawn(&mut command).unwrap();
    let pid = i32::try_from(process.child.id()).unwrap();
    let mut descendant = String::new();
    BufReader::new(process.child.stdout.as_mut().unwrap()).read_line(&mut descendant).unwrap();
    let descendant: i32 = descendant.trim().parse().unwrap();
    // SAFETY: pidfd_open takes a process ID and zero flags; the returned descriptor is newly owned.
    let descriptor = unsafe { libc::syscall(libc::SYS_pidfd_open, descendant, 0) };
    assert!(descriptor >= 0, "pidfd_open: {}", std::io::Error::last_os_error());
    // SAFETY: pidfd_open succeeded and transferred a unique descriptor.
    let pidfd = unsafe { OwnedFd::from_raw_fd(descriptor as i32) };
    assert_eq!(process.child.stdin.take().unwrap().write_all(b"response").unwrap_err().kind(), std::io::ErrorKind::BrokenPipe);
    drop(process);
    // SAFETY: signal 0 only checks the already-reaped watchdog's existence.
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
    let mut pollfd = libc::pollfd { fd: pidfd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: pollfd points to one initialized poll descriptor for a live pidfd.
    assert_eq!(unsafe { libc::poll(&raw mut pollfd, 1, 2000) }, 1, "renderer descendant did not exit");
    assert_ne!(pollfd.revents & libc::POLLIN, 0);
}

fn create_retained(service: &NavigationService, url: &str, mode: &str) -> (Probe, String, BufReader<ChildStdout>) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/initial_navigation.py");
    let address = format!("http://{}", service.endpoint().local_addr());
    let child = Command::new("python3").arg("-B").arg(script).args([&address, url, mode])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("the appliance CDP client starts");
    let mut probe = Probe(child);
    let mut output = BufReader::new(probe.0.stdout.take().unwrap());
    let mut target = String::new();
    output.read_line(&mut target).expect("the client returned a target");
    assert!(!target.trim().is_empty(), "the client created a target");
    (probe, target.trim().to_owned(), output)
}

fn create(service: &NavigationService, url: &str, mode: &str) -> (Probe, String) {
    let (probe, target, _output) = create_retained(service, url, mode);
    (probe, target)
}

fn page(service: &NavigationService, url: &str) -> (Probe, String) { create(service, url, "attach") }

fn finish(probe: &mut Probe, command: &str) {
    writeln!(probe.0.stdin.take().unwrap(), "{command}").unwrap();
    assert!(probe.0.wait().unwrap().success(), "the appliance CDP client completed");
}

fn completion(service: &NavigationService, target: &str) -> asm_headless_fetch::NavigationCompletion {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(result) = service.take_completion(target) { return result; }
        assert!(Instant::now() < deadline, "initial navigation did not complete");
        std::thread::yield_now();
    }
}

fn wait_signal(receiver: &smol::channel::Receiver<()>) -> bool {
    smol::block_on(smol::future::or(async { receiver.recv().await.is_ok() }, async {
        smol::Timer::after(Duration::from_secs(5)).await;
        false
    }))
}

fn resource_request(frame: &str, loader: &str, url: &str, mode: ResourceMode) -> DocumentResourceRequest {
    DocumentResourceRequest { frame_id: frame.into(), loader_id: loader.into(), url: url.into(), method: http::Method::GET,
        headers: http::HeaderMap::new(), body: Vec::new(), credentials: CredentialsMode::SameOrigin, mode, redirect: ResourceRedirectMode::Follow }
}

fn upload_request(frame: &str, loader: &str, url: &str, mode: ResourceMode) -> DocumentStreamedResourceRequest {
    DocumentStreamedResourceRequest { frame_id: frame.into(), loader_id: loader.into(), url: url.into(), method: http::Method::POST,
        headers: http::HeaderMap::new(), credentials: CredentialsMode::SameOrigin, mode, redirect: ResourceRedirectMode::Follow }
}

fn early_upload_response() -> Vec<u8> {
    let headers = b"\x88\x00\x0econtent-length\x015";
    let mut frames = vec![0, 0, headers.len() as u8, 1, 4, 0, 0, 0, 1];
    frames.extend_from_slice(headers);
    frames.extend_from_slice(&[0, 0, 5, 0, 1, 0, 0, 0, 1]);
    frames.extend_from_slice(b"early");
    frames
}

#[test]
fn streamed_resource_debug_redacts_url_and_headers() {
    let mut request = upload_request("frame", "loader", "https://private.test/secret", ResourceMode::SameOrigin);
    request.headers.insert(http::header::AUTHORIZATION, http::HeaderValue::from_static("private-token"));
    let debug = format!("{request:?}");
    assert!(debug.contains("header_count: 1"));
    assert!(!debug.contains("private.test") && !debug.contains("private-token"));
}

fn event_stream(service: &NavigationService, frame: &str, loader: &str, url: &str) -> EventSourceStream {
    service.open_event_source(EventSourceRequest { frame_id: frame.into(), loader_id: loader.into(), url: url.into(),
        credentials: EventSourceCredentials::SameOrigin }).unwrap()
}

fn next_event(stream: &EventSourceStream) -> Option<EventSourceEvent> {
    smol::block_on(smol::future::or(stream.next(), async {
        smol::Timer::after(Duration::from_secs(5)).await;
        panic!("event delivery did not advance");
    }))
}

fn event_source_service(relay: &asm_headless_fetch::test_support::Relay, process: bool) -> NavigationService {
    let address = SocketAddr::from(([127, 0, 0, 1], 0));
    if process {
        let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
        command.args(["--network-role", &relay.address().to_string()]);
        NavigationService::start_with_network_role(address, NetworkRole::spawn(command).unwrap()).unwrap()
    } else {
        NavigationService::start(address, relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap()
    }
}

#[test]
fn document_buffered_upload_matches_the_frozen_h2_form_body() {
    let body = include_bytes!("../data/wire/browser-h2-post.body");
    for process in [false, true] {
        let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let mut upload = HttpsOrigin::new(OriginScript::H2ReadUpload(b"posted".to_vec()));
        upload.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, RelayMode::Https(upload)]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://verified.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let mut request = resource_request(&frame, &document.loader_id, HTTPS_URL, ResourceMode::SameOrigin);
        request.method = http::Method::POST;
        request.body = body.to_vec();
        request.headers.insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("application/x-www-form-urlencoded"));
        let response = smol::block_on(service.fetch_document_resource(request, Deadline::after(Duration::from_secs(10)).unwrap())).unwrap();
        assert!(matches!(response, ResourceResponse::Readable(response) if response.body == b"posted"));
        let observed = &relay.observations().h2;
        assert_eq!(*observed.request_bodies.lock().unwrap(), [body.to_vec()], "process transport: {process}");
        {
            let headers = observed.headers.lock().unwrap();
            let headers = headers.as_ref().expect("the origin observed the upload headers");
            let fields = h2::decode_headers(&headers.payload, headers.flags).unwrap();
            assert!(fields.iter().any(|(name, value)| name == ":method" && value == "POST"));
            assert!(fields.iter().any(|(name, value)| name == "content-length" && value == &body.len().to_string()));
            assert!(fields.iter().any(|(name, value)| name == "content-type" && value == "application/x-www-form-urlencoded"));
        }
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn document_streamed_upload_matches_the_frozen_h2_request() {
    let body = include_bytes!("../data/wire/browser-h2-stream-upload.body");
    for process in [false, true] {
        let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let mut upload = HttpsOrigin::new(OriginScript::H2ReadUpload(b"streamed".to_vec()));
        upload.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, RelayMode::Https(upload)]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://verified.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let mut request = upload_request(&frame, &document.loader_id, HTTPS_URL, ResourceMode::SameOrigin);
        request.headers.insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("application/octet-stream"));
        let response = smol::block_on(service.fetch_document_resource_streamed(request,
            smol::io::Cursor::new(body.as_slice()), Deadline::after(Duration::from_secs(10)).unwrap())).unwrap();
        assert!(matches!(response, ResourceResponse::Readable(response) if response.body == b"streamed"));
        assert_eq!(*relay.observations().h2.request_bodies.lock().unwrap(), [body.to_vec()]);
        {
            let headers = relay.observations().h2.headers.lock().unwrap();
            let headers = headers.as_ref().expect("the origin observed upload HEADERS");
            assert_eq!(headers.flags & 1, 0);
            let fields = h2::decode_headers(&headers.payload, headers.flags).unwrap();
            assert!(fields.iter().any(|(name, value)| name == ":method" && value == "POST"));
            assert!(fields.iter().any(|(name, value)| name == "content-type" && value == "application/octet-stream"));
            assert!(fields.iter().all(|(name, _)| name != "content-length"));
        }
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

struct UnreadUpload;
impl futures_io::AsyncRead for UnreadUpload {
    fn poll_read(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>, _: &mut [u8]) -> std::task::Poll<std::io::Result<usize>> {
        panic!("upload reader was polled before admission");
    }
}

#[test]
fn document_streamed_upload_does_not_read_without_h2() {
    for process in [false, true] {
        let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let origin = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec(), closing: Closing::CloseNotify,
        }));
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, origin]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://verified.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let request = upload_request(&frame, &document.loader_id, HTTPS_URL, ResourceMode::SameOrigin);
        let response = smol::block_on(service.fetch_document_resource_streamed(request, UnreadUpload, Deadline::after(Duration::from_secs(10)).unwrap()));
        assert!(response.is_err(), "HTTP/1.1 must reject a lengthless Fetch body");
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn document_streamed_upload_requires_preflight_before_reading() {
    for process in [false, true] {
        let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let preflight = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, preflight]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://verified.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let mut request = upload_request(&frame, &document.loader_id, "https://verified.https.test:444/upload", ResourceMode::Cors);
        request.headers.insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("text/plain"));
        let result = smol::block_on(service.fetch_document_resource_streamed(request, UnreadUpload, Deadline::after(Duration::from_secs(10)).unwrap()));
        assert!(matches!(result, Err(DocumentResourceError::Fetch(CorsResourceError::Preflight(_)))));
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn document_streamed_upload_sends_body_after_successful_preflight() {
    for process in [false, true] {
        let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let preflight = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: POST\r\nConnection: close\r\n\r\n".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let mut upload = HttpsOrigin::new(OriginScript::H2ReadUpload(b"accepted".to_vec()));
        upload.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, preflight, RelayMode::Https(upload)]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://verified.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let request = upload_request(&frame, &document.loader_id, "https://verified.https.test:444/upload", ResourceMode::Cors);
        let response = smol::block_on(service.fetch_document_resource_streamed(request,
            smol::io::Cursor::new(b"body".as_slice()), Deadline::after(Duration::from_secs(10)).unwrap())).unwrap();
        assert!(matches!(response, ResourceResponse::Readable(response) if response.body == b"accepted"));
        assert_eq!(*relay.observations().h2.request_bodies.lock().unwrap(), [b"body".to_vec()]);
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn document_streamed_upload_redirects_do_not_replay_the_reader() {
    for process in [false, true] {
        for status in [301, 302, 303, 307, 308] {
            let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
                response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
                closing: Closing::CloseNotify,
            }));
            let mut block = b"\x00\x07:status\x03".to_vec();
            block.extend_from_slice(status.to_string().as_bytes());
            block.extend_from_slice(b"\x00\x08location\x05/next");
            let mut frame = vec![0, 0, block.len() as u8, 1, 5, 0, 0, 0, 1];
            frame.extend_from_slice(&block);
            let mut redirect = HttpsOrigin::new(OriginScript::H2WireResponse(frame));
            redirect.alpn = vec![b"h2".to_vec()];
            let destination = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
                response: b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nafter".to_vec(),
                closing: Closing::CloseNotify,
            }));
            let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, RelayMode::Https(redirect), destination]));
            let service = event_source_service(&relay, process);
            let (mut probe, frame) = page(&service, "https://verified.https.test/document");
            let document = completion(&service, &frame);
            assert!(document.outcome.is_ok());
            let request = upload_request(&frame, &document.loader_id, HTTPS_URL, ResourceMode::SameOrigin);
            let result = smol::block_on(service.fetch_document_resource_streamed(request,
                smol::io::Cursor::new(b"one-shot".as_slice()), Deadline::after(Duration::from_secs(10)).unwrap()));
            if status == 303 {
                assert!(matches!(result, Ok(ResourceResponse::Readable(response)) if response.body == b"after"));
            } else {
                assert!(matches!(result, Err(DocumentResourceError::Fetch(CorsResourceError::Network(
                    FetchError::StreamedUpload(asm_headless_fetch::StreamingUploadFailure::Redirect))))));
            }
            finish(&mut probe, "close");
            drop(service);
            relay.stop_and_join();
        }
    }
}

#[test]
fn document_streamed_upload_cancels_a_stalled_reader() {
    struct Stalled(Option<std::sync::mpsc::SyncSender<()>>);
    impl futures_io::AsyncRead for Stalled {
        fn poll_read(mut self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>, _: &mut [u8]) -> std::task::Poll<std::io::Result<usize>> {
            if let Some(ready) = self.0.take() { ready.send(()).unwrap(); }
            std::task::Poll::Pending
        }
    }
    for process in [false, true] {
        let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let mut origin = HttpsOrigin::new(OriginScript::H2ReadUpload(b"unused".to_vec()));
        origin.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, RelayMode::Https(origin)]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://verified.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let request = upload_request(&frame, &document.loader_id, HTTPS_URL, ResourceMode::SameOrigin);
        let (ready, polled) = std::sync::mpsc::sync_channel(1);
        let (trigger, deadline) = Deadline::controlled();
        std::thread::scope(|scope| {
            let trigger = scope.spawn(move || {
                polled.recv_timeout(Duration::from_secs(5)).unwrap();
                trigger.fire(Duration::ZERO).unwrap();
            });
            let result = smol::block_on(service.fetch_document_resource_streamed(request, Stalled(Some(ready)), deadline));
            trigger.join().unwrap();
            assert!(matches!(result, Err(DocumentResourceError::Fetch(CorsResourceError::Network(FetchError::Cancelled)))));
        });
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn document_streamed_upload_source_failure_does_not_stop_other_requests() {
    struct Failed;
    impl futures_io::AsyncRead for Failed {
        fn poll_read(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>, _: &mut [u8]) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Ready(Err(std::io::Error::other("source failed")))
        }
    }
    for process in [false, true] {
        let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let mut upload = HttpsOrigin::new(OriginScript::H2ReadUpload(b"unused".to_vec()));
        upload.alpn = vec![b"h2".to_vec()];
        let next = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nafter".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, RelayMode::Https(upload), next]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://verified.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let request = upload_request(&frame, &document.loader_id, HTTPS_URL, ResourceMode::SameOrigin);
        let result = smol::block_on(service.fetch_document_resource_streamed(request, Failed, Deadline::after(Duration::from_secs(10)).unwrap()));
        let expected = if process { Some(-2) } else { None };
        assert!(matches!(result, Err(DocumentResourceError::Fetch(CorsResourceError::Network(ref error))) if error.net_error() == expected), "{result:?}");
        let request = resource_request(&frame, &document.loader_id, HTTPS_URL, ResourceMode::SameOrigin);
        let result = smol::block_on(service.fetch_document_resource(request, Deadline::after(Duration::from_secs(10)).unwrap()));
        assert!(matches!(result, Ok(ResourceResponse::Readable(response)) if response.body == b"after"));
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn stalled_streamed_upload_does_not_block_a_sibling_request() {
    struct Stalled(Option<smol::channel::Sender<()>>);
    impl futures_io::AsyncRead for Stalled {
        fn poll_read(mut self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>, _: &mut [u8]) -> std::task::Poll<std::io::Result<usize>> {
            if let Some(ready) = self.0.take() { ready.try_send(()).unwrap(); }
            std::task::Poll::Pending
        }
    }
    for process in [false, true] {
        let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let mut upload = HttpsOrigin::new(OriginScript::H2ReadUpload(b"unused".to_vec()));
        upload.alpn = vec![b"h2".to_vec()];
        let sibling = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, RelayMode::Https(upload), sibling]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://verified.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let request = upload_request(&frame, &document.loader_id, HTTPS_URL, ResourceMode::SameOrigin);
        let sibling = resource_request(&frame, &document.loader_id, HTTPS_URL, ResourceMode::SameOrigin);
        let (ready, observed) = smol::channel::bounded(1);
        smol::block_on(async {
            let upload = service.fetch_document_resource_streamed(request, Stalled(Some(ready)), Deadline::after(Duration::from_secs(10)).unwrap());
            let mut upload = Box::pin(upload);
            smol::future::or(async { observed.recv().await.unwrap() }, async {
                panic!("upload ended before its reader stalled: {:?}", upload.as_mut().await.err());
            }).await;
            let response = smol::future::or(service.fetch_document_resource(sibling, Deadline::after(Duration::from_secs(10)).unwrap()), async {
                panic!("stalled upload ended while its sibling was running: {:?}", upload.as_mut().await.err());
            }).await.unwrap();
            assert!(matches!(response, ResourceResponse::Readable(response) if response.body == b"ok"));
        });
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn closed_peer_ends_a_stalled_streamed_upload() {
    struct Stalled;
    impl futures_io::AsyncRead for Stalled {
        fn poll_read(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>, _: &mut [u8]) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Pending
        }
    }
    for process in [false, true] {
        let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let mut origin = HttpsOrigin::new(OriginScript::H2WireClose(early_upload_response()));
        origin.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, RelayMode::Https(origin)]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://verified.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let request = upload_request(&frame, &document.loader_id, HTTPS_URL, ResourceMode::SameOrigin);
        let result = smol::block_on(service.fetch_document_resource_streamed(request, Stalled, Deadline::after(Duration::from_secs(3)).unwrap()));
        assert!(matches!(result, Err(DocumentResourceError::Fetch(CorsResourceError::Network(ref error))) if error.net_error() == Some(-100)), "{result:?}");
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn early_response_transport_close_matches_frozen_browser() {
    struct First {
        gate: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>,
        sent: bool,
    }
    impl futures_io::AsyncRead for First {
        fn poll_read(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, buffer: &mut [u8]) -> std::task::Poll<std::io::Result<usize>> {
            if self.sent { return std::task::Poll::Pending; }
            if self.gate.as_mut().poll(cx).is_pending() { return std::task::Poll::Pending; }
            let count = buffer.len().min(5);
            buffer[..count].copy_from_slice(&b"first"[..count]);
            self.sent = true;
            std::task::Poll::Ready(Ok(count))
        }
    }
    for process in [false, true] {
      for (drain, expected) in [(false, -101), (true, -100)] {
        let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let (ready, release) = smol::channel::bounded(1);
        let (unread, observed) = smol::channel::bounded(1);
        let mut origin = HttpsOrigin::new(OriginScript::H2WireTimedClose { frames: early_upload_response(), ready, unread, drain });
        origin.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, RelayMode::Https(origin)]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://verified.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let request = upload_request(&frame, &document.loader_id, HTTPS_URL, ResourceMode::SameOrigin);
        let source = First { gate: Box::pin(async move { let _ = release.recv().await; }), sent: false };
        let result = smol::block_on(service.fetch_document_resource_streamed(request, source, Deadline::after(Duration::from_secs(6)).unwrap()));
        let (unread, upload) = observed.try_recv().unwrap();
        assert!(unread > 0, "peer must have unread encrypted transport bytes");
        assert_eq!(upload, b"first", "peer must observe the initial H2 DATA payload");
        assert!(matches!(result, Err(DocumentResourceError::Fetch(CorsResourceError::Network(ref error))) if error.net_error() == Some(expected)), "drain={drain}: {result:?}");
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
      }
    }
}

#[test]
fn h2_resets_keep_their_codes_for_a_stalled_upload() {
    struct Stalled;
    impl futures_io::AsyncRead for Stalled {
        fn poll_read(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>, _: &mut [u8]) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Pending
        }
    }
    for process in [false, true] {
        for (script, expected) in [(OriginScript::H2TerminateUpload { code: Some(8) }, -337),
                                   (OriginScript::H2TerminateUpload { code: Some(7) }, -351),
                                   (OriginScript::H2TerminateUpload { code: None }, -100)] {
            let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
                response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
                closing: Closing::CloseNotify,
            }));
            let mut origin = HttpsOrigin::new(script);
            origin.alpn = vec![b"h2".to_vec()];
            let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, RelayMode::Https(origin)]));
            let service = event_source_service(&relay, process);
            let (mut probe, frame) = page(&service, "https://verified.https.test/document");
            let document = completion(&service, &frame);
            assert!(document.outcome.is_ok());
            let request = upload_request(&frame, &document.loader_id, HTTPS_URL, ResourceMode::SameOrigin);
            let result = smol::block_on(service.fetch_document_resource_streamed(request, Stalled, Deadline::after(Duration::from_secs(3)).unwrap()));
            assert!(matches!(result, Err(DocumentResourceError::Fetch(CorsResourceError::Network(ref error))) if error.net_error() == Some(expected)), "{result:?}");
            finish(&mut probe, "close");
            drop(service);
            relay.stop_and_join();
        }
    }
}

#[test]
fn early_response_waits_for_the_streamed_upload_to_finish() {
    struct Held(std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>);
    impl futures_io::AsyncRead for Held {
        fn poll_read(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, _: &mut [u8]) -> std::task::Poll<std::io::Result<usize>> {
            self.0.as_mut().poll(cx).map(|()| Ok(0))
        }
    }
    for process in [false, true] {
        let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let (sent, response_sent) = smol::channel::bounded(1);
        let mut origin = HttpsOrigin::new(OriginScript::H2WireHeld { frames: early_upload_response(), sent });
        origin.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, RelayMode::Https(origin)]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://verified.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let request = upload_request(&frame, &document.loader_id, HTTPS_URL, ResourceMode::SameOrigin);
        let (release, released) = smol::channel::bounded::<()>(1);
        smol::block_on(async {
            let source = Held(Box::pin(async move { let _ = released.recv().await; }));
            let mut request = Box::pin(service.fetch_document_resource_streamed(request, source, Deadline::after(Duration::from_secs(10)).unwrap()));
            smol::future::or(async { response_sent.recv().await.unwrap() }, async {
                panic!("upload ended before the early response: {:?}", request.as_mut().await.err());
            }).await;
            assert!(smol::future::poll_once(request.as_mut()).await.is_none());
            release.send(()).await.unwrap();
            let response = request.await.unwrap();
            assert!(matches!(response, ResourceResponse::Readable(response) if response.status == 200 && response.body == b"early"));
        });
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn event_source_streams_before_eof_and_reconnects_to_the_final_url() {
    for process in [false, true] {
        let (head_sent, head) = smol::channel::bounded(1);
        let (release, held) = std::sync::mpsc::sync_channel(1);
        let (stop_seen, stopped) = smol::channel::bounded(1);
        let (finish_response, hold_response) = std::sync::mpsc::sync_channel(1);
        let initial = RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() };
        let redirect = RelayMode::Capture { response: b"HTTP/1.1 302 Found\r\nLocation: https://verified.https.test/events\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() };
        let first = concat!("HTTP/1.1 200 OK\r\nContent-Type: Text/Event-Stream; charset=\"UTF-8\"\r\n",
            "Access-Control-Allow-Origin: http://forms.test\r\nConnection: close\r\n\r\n",
            "retry: 0\r\nid: resume:ü\r\nevent: note\r\ndata: first\r\n\r\n");
        let stream = RelayMode::Https(HttpsOrigin::new(OriginScript::DeferredBody {
            partial: first.as_bytes().to_vec(), rest: b"data: ignored before EOF".to_vec(), head_sent, release: held,
        }));
        let stop = RelayMode::Https(HttpsOrigin::new(OriginScript::DeferredResponse {
            response: b"HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: http://forms.test\r\nConnection: close\r\n\r\n".to_vec(),
            request_seen: stop_seen, release: hold_response,
        }));
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![initial, redirect, stream, stop]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "http://forms.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let stream = event_stream(&service, &frame, &document.loader_id, "/redirect");
        assert!(wait_signal(&head));
        assert!(matches!(next_event(&stream), Some(EventSourceEvent::Open)));
        assert!(matches!(next_event(&stream), Some(EventSourceEvent::Message { origin, event_type, last_event_id, data })
            if origin == "https://verified.https.test" && event_type == "note" && last_event_id == "resume:ü" && data == "first"));
        let first = relay.observations().request.lock().unwrap().clone();
        assert!(first.starts_with("GET /events HTTP/1.1\r\n"));
        assert!(!first.contains("Last-Event-ID"));
        release.send(()).unwrap();
        assert!(matches!(next_event(&stream), Some(EventSourceEvent::Reconnecting)));
        assert!(wait_signal(&stopped));
        let reconnect = relay.observations().request.lock().unwrap().clone();
        assert!(reconnect.starts_with("GET /events HTTP/1.1\r\n"));
        for (name, value) in [("Origin", "http://forms.test"), ("Accept", "text/event-stream"),
            ("Last-Event-ID", "resume:ü"), ("Cache-Control", "no-cache"), ("Pragma", "no-cache")] {
            assert!(reconnect.lines().filter_map(|line| line.split_once(':'))
                .any(|(field, actual)| field.eq_ignore_ascii_case(name) && actual.trim() == value), "missing {name}: {reconnect}");
        }
        finish_response.send(()).unwrap();
        assert!(matches!(next_event(&stream), Some(EventSourceEvent::Closed(EventSourceClose::HttpStatus(204)))));
        assert!(next_event(&stream).is_none());
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn event_source_rechecks_cors_and_releases_an_open_stream_on_page_close() {
    for process in [false, true] {
        let (release, held) = std::sync::mpsc::sync_channel(1);
        let (request_seen, seen) = smol::channel::bounded(1);
        let (observed, closed) = smol::channel::bounded(1);
        let initial = HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        });
        let blocked = HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: private\n\n".to_vec(),
            closing: Closing::CloseNotify,
        });
        let stalled = HttpsOrigin::new(OriginScript::StallBody {
            partial: b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: public\n\n".to_vec(),
            request_seen, release: held, observed,
        });
        let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![initial, blocked, stalled]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://verified.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let rejected = event_stream(&service, &frame, &document.loader_id, "https://verified.https.test:444/events");
        assert!(matches!(next_event(&rejected), Some(EventSourceEvent::Closed(EventSourceClose::Fetch(CorsResourceError::Access(_))))));
        assert!(next_event(&rejected).is_none());
        let stream = event_stream(&service, &frame, &document.loader_id, "/events");
        assert!(wait_signal(&seen));
        assert!(matches!(next_event(&stream), Some(EventSourceEvent::Open)));
        assert!(matches!(next_event(&stream), Some(EventSourceEvent::Message { data, .. }) if data == "public"));
        finish(&mut probe, "close");
        release.send(()).unwrap();
        assert!(next_event(&stream).is_none());
        assert!(wait_signal(&closed));
        assert!(relay.observations().peer_closed.load(std::sync::atomic::Ordering::SeqCst));
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn event_source_delivers_h2_data_without_end_stream_and_resets_on_drop() {
    for process in [false, true] {
        let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let mime = b"text/event-stream";
        let mut headers = vec![0x88, 0x0f, 16, mime.len() as u8];
        headers.extend_from_slice(mime);
        let mut frames = vec![0, 0, headers.len() as u8, 1, 4, 0, 0, 0, 1];
        frames.extend_from_slice(&headers);
        let data = b"data: h2 live\n\n";
        frames.extend_from_slice(&[0, 0, data.len() as u8, 0, 0, 0, 0, 0, 1]);
        frames.extend_from_slice(data);
        let mut origin = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
        origin.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, RelayMode::Https(origin)]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://h2.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let stream = event_stream(&service, &frame, &document.loader_id, "/events");
        assert!(matches!(next_event(&stream), Some(EventSourceEvent::Open)));
        assert!(matches!(next_event(&stream), Some(EventSourceEvent::Message { data, .. }) if data == "h2 live"));
        drop(stream);
        let deadline = Instant::now() + Duration::from_secs(5);
        let observations = relay.observations();
        loop {
            if let Some(reset) = *observations.h2.reset.lock().unwrap() {
                assert_eq!(reset, (1, 8));
                break;
            }
            assert!(Instant::now() < deadline, "the H2 origin did not observe cancellation");
            std::thread::sleep(Duration::from_millis(5));
        }
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn event_source_closes_an_oversized_record_while_the_origin_is_open() {
    for process in [false, true] {
        let (request_seen, seen) = smol::channel::bounded(1);
        let (observed, closed) = smol::channel::bounded(1);
        let (release, held) = std::sync::mpsc::sync_channel(1);
        let initial = HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        });
        let mut response = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 4194304\r\nConnection: close\r\n\r\ndata: ".to_vec();
        response.resize(response.len() + 2 * 1024 * 1024, b'x');
        let held_open = HttpsOrigin::new(OriginScript::StallBody { partial: response, request_seen, release: held, observed });
        let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![initial, held_open]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://verified.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let stream = event_stream(&service, &frame, &document.loader_id, "/events");
        assert!(wait_signal(&seen));
        assert!(matches!(next_event(&stream), Some(EventSourceEvent::Open)));
        assert!(matches!(next_event(&stream), Some(EventSourceEvent::Closed(EventSourceClose::RecordTooLarge))));
        assert!(next_event(&stream).is_none());
        release.send(()).unwrap();
        assert!(wait_signal(&closed));
        assert!(relay.observations().peer_closed.load(std::sync::atomic::Ordering::SeqCst));
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

fn decode_hex(hex: &str) -> Vec<u8> {
    let (pairs, remainder) = hex.as_bytes().as_chunks::<2>();
    assert!(remainder.is_empty());
    pairs.iter().map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()).collect()
}

#[test]
fn event_source_decodes_native_compressed_events_before_eof() {
    let rows = include_str!("../../../oracle/harness/event-source/compressed-fixtures.tsv");
    for row in rows.lines() {
        let parts: Vec<_> = row.split_ascii_whitespace().collect();
        let [coding, first, tail] = parts[..] else { panic!("invalid encoded event fixture: {row}"); };
        let first = decode_hex(first);
        let tail = decode_hex(tail);
        for process in [false, true] {
            let (head_sent, head) = smol::channel::bounded(1);
            let (release, held) = std::sync::mpsc::sync_channel(1);
            let (reconnect_seen, reconnected) = smol::channel::bounded(1);
            let (complete, completion_allowed) = std::sync::mpsc::sync_channel(1);
            let initial = HttpsOrigin::new(OriginScript::Respond {
                response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
                closing: Closing::CloseNotify,
            });
            let content_encoding = coding.strip_suffix("-raw").unwrap_or(coding);
            let mut partial = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Encoding: {content_encoding}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                first.len() + tail.len()).into_bytes();
            partial.extend_from_slice(&first);
            let held_stream = HttpsOrigin::new(OriginScript::DeferredBody { partial, rest: tail.clone(), head_sent, release: held });
            let stop = HttpsOrigin::new(OriginScript::DeferredResponse {
                response: b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_vec(),
                request_seen: reconnect_seen, release: completion_allowed,
            });
            let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![initial, held_stream, stop]));
            let service = event_source_service(&relay, process);
            let (mut probe, frame) = page(&service, "https://verified.https.test/document");
            let document = completion(&service, &frame);
            assert!(document.outcome.is_ok());
            let stream = event_stream(&service, &frame, &document.loader_id, "/events");
            assert!(wait_signal(&head), "{coding}, child {process}");
            assert!(matches!(next_event(&stream), Some(EventSourceEvent::Open)), "{coding}, child {process}");
            assert!(matches!(next_event(&stream), Some(EventSourceEvent::Message { data, last_event_id, .. })
                if data == "first" && last_event_id == "token"), "{coding}, child {process}");
            release.send(()).unwrap();
            assert!(matches!(next_event(&stream), Some(EventSourceEvent::Message { data, last_event_id, .. })
                if data == "second" && last_event_id == "token"), "{coding}, child {process}");
            assert!(matches!(next_event(&stream), Some(EventSourceEvent::Reconnecting)));
            assert!(wait_signal(&reconnected));
            let request = relay.observations().request.lock().unwrap().to_ascii_lowercase();
            assert!(request.contains("\r\nlast-event-id: token\r\n"), "{coding}, child {process}");
            assert!(request.contains("\r\naccept-encoding: gzip, deflate, br, zstd\r\n"), "{coding}, child {process}");
            complete.send(()).unwrap();
            assert!(matches!(next_event(&stream), Some(EventSourceEvent::Closed(EventSourceClose::HttpStatus(204)))));
            assert!(next_event(&stream).is_none());
            finish(&mut probe, "close");
            drop(service);
            relay.stop_and_join();
        }
    }
}

#[test]
fn event_source_preserves_events_for_truncated_deflate_and_unknown_encoding() {
    // Hydrogen delivers the decoded deflate prefix at EOF and treats an unknown
    // Content-Encoding as identity. Both responses contain the same literal SSE.
    let literal = b"id: literal-id\nretry: 0\ndata: byte-preserved\n\n";
    let truncated_deflate = decode_hex("789ccb4cb152c8c92c492d4accd1cd4ce12a4a2d29aab45230e04a492c49b45248aa2c49d52d284a2d4e2d2a4b4de1e20200");
    for (coding, body) in [("deflate", truncated_deflate.as_slice()), ("x-future-codec", literal.as_slice())] {
        for process in [false, true] {
            let initial = HttpsOrigin::new(OriginScript::Respond {
                response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
                closing: Closing::CloseNotify,
            });
            let mut response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Encoding: {coding}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
            response.extend_from_slice(body);
            let stream = HttpsOrigin::new(OriginScript::Respond { response, closing: Closing::CloseNotify });
            let (reconnect_seen, reconnected) = smol::channel::bounded(1);
            let (complete, completion_allowed) = std::sync::mpsc::sync_channel(1);
            let stop = HttpsOrigin::new(OriginScript::DeferredResponse {
                response: b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_vec(),
                request_seen: reconnect_seen,
                release: completion_allowed,
            });
            let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![initial, stream, stop]));
            let service = event_source_service(&relay, process);
            let (mut probe, frame) = page(&service, "https://verified.https.test/document");
            let document = completion(&service, &frame);
            assert!(document.outcome.is_ok());
            let events = event_stream(&service, &frame, &document.loader_id, "/events");
            assert!(matches!(next_event(&events), Some(EventSourceEvent::Open)), "{coding}, child {process}");
            assert!(matches!(next_event(&events), Some(EventSourceEvent::Message { data, last_event_id, .. })
                if data == "byte-preserved" && last_event_id == "literal-id"), "{coding}, child {process}");
            assert!(matches!(next_event(&events), Some(EventSourceEvent::Reconnecting)), "{coding}, child {process}");
            assert!(wait_signal(&reconnected), "{coding}, child {process}");
            complete.send(()).unwrap();
            assert!(matches!(next_event(&events), Some(EventSourceEvent::Closed(EventSourceClose::HttpStatus(204)))), "{coding}, child {process}");
            finish(&mut probe, "close");
            drop(service);
            relay.stop_and_join();
        }
    }
}

#[test]
fn event_source_decodes_compressed_h2_before_end_stream() {
    let row = include_str!("../../../oracle/harness/event-source/compressed-fixtures.tsv").lines().next().unwrap();
    let first = decode_hex(row.split_ascii_whitespace().nth(1).unwrap());
    for process in [false, true] {
        let document = RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        }));
        let mime = b"text/event-stream";
        let mut headers = vec![0x88, 0x0f, 16, mime.len() as u8];
        headers.extend_from_slice(mime);
        headers.extend_from_slice(&[0x0f, 11, 4]);
        headers.extend_from_slice(b"gzip");
        let mut frames = vec![0, 0, headers.len() as u8, 1, 4, 0, 0, 0, 1];
        frames.extend_from_slice(&headers);
        frames.extend_from_slice(&[0, 0, first.len() as u8, 0, 0, 0, 0, 0, 1]);
        frames.extend_from_slice(&first);
        let mut origin = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
        origin.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![document, RelayMode::Https(origin)]));
        let service = event_source_service(&relay, process);
        let (mut probe, frame) = page(&service, "https://h2.https.test/document");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let stream = event_stream(&service, &frame, &document.loader_id, "/events");
        assert!(matches!(next_event(&stream), Some(EventSourceEvent::Open)));
        assert!(matches!(next_event(&stream), Some(EventSourceEvent::Message { data, last_event_id, .. })
            if data == "first" && last_event_id == "token"));
        drop(stream);
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn navigation_completion_carries_the_final_redirect_url_and_response() {
    let redirect = RelayMode::Capture { response: b"HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() };
    let final_page = RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 5\r\nConnection: close\r\n\r\nfinal".to_vec() };
    let mut relay = spawn_relay(RelayMode::Concurrent(vec![redirect, final_page]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let (mut probe, frame) = page(&service, "http://forms.test/start");
    let document = completion(&service, &frame);
    assert_eq!(document.final_url, "http://forms.test/final");
    assert!(!format!("{document:?}").contains("forms.test"));
    let response = document.outcome.unwrap();
    assert_eq!(response.body, b"final");
    assert!(response.headers.iter().any(|(name, value)| name.eq_ignore_ascii_case(b"content-type") && value == b"text/html"));
    finish(&mut probe, "close");
    drop(service);
    relay.stop_and_join();
}

#[test]
#[ignore = "requires the retained Blink reference executable and Hydrogen observations"]
fn completed_navigation_reaches_blink() {
    asm_headless_fetch::network_role::install_broken_pipe_policy().unwrap();
    let executable = std::env::var_os("MANGANESE_BLINK_HOST").expect("Blink reference executable");
    let oracle = std::fs::read_to_string(std::env::var_os("MANGANESE_BLINK_ORACLE").expect("Hydrogen observations")).unwrap();
    let observations: Vec<_> = oracle.lines().collect();
    assert_eq!(observations.len(), 8, "two Hydrogen observations");
    for (index, html) in [include_str!("../../../oracle/harness/blink-embed/pages/first.html"),
                          include_str!("../../../oracle/harness/blink-embed/pages/second.html")].into_iter().enumerate() {
        let expected = observations[index * 4..index * 4 + 4].join("\n");
        let url = observations[index * 4];
        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", html.len(), html);
        let page_mode = RelayMode::Capture { response: response.into_bytes() };
        let (origin_url, mode) = if index == 0 {
            let redirect = RelayMode::Capture { response: b"HTTP/1.1 302 Found\r\nLocation: /first\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() };
            (url.strip_suffix("/first").unwrap().to_owned() + "/redirect", RelayMode::Concurrent(vec![redirect, page_mode]))
        } else { (url.to_owned(), page_mode) };
        let mut relay = spawn_relay(mode);
        let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
        let (mut probe, frame) = page(&service, &origin_url);
        let document = completion(&service, &frame);
        let response = document.outcome.unwrap();
        let mime = response.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case(b"content-type"))
            .map(|(_, value)| std::str::from_utf8(value).unwrap()).expect("response content type");
        let mut command = Command::new("timeout");
        command.args(["-k", "5", "30"]).arg(&executable).env_clear()
            .arg("--navigation").arg(&document.final_url).arg(mime)
            .stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut process = BlinkProcess::spawn(&mut command).expect("the Blink witness starts");
        process.child.stdin.take().unwrap().write_all(&response.body).unwrap();
        let (status, output) = process.finish().unwrap();
        assert!(status.success(), "Blink navigation failed: {status}");
        assert_eq!(output, expected.as_bytes());
        finish(&mut probe, "close");
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
#[ignore = "requires the retained Blink session executable and Hydrogen observations"]
fn consecutive_navigations_reach_one_blink_frame() {
    compare_blink_session(None);
}

#[test]
#[ignore = "requires the retained Blink session executable and scripted Hydrogen capture"]
fn page_exception_and_microtasks_reach_one_blink_frame() {
    compare_blink_session(Some(include_str!("../../../oracle/harness/blink-embed/pages/lifecycle.html")));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires the retained Blink host and an isolated process for descriptor counts"]
fn blink_session_reaps_after_partial_document() {
    let executable = std::env::var_os("MANGANESE_BLINK_HOST").expect("Blink session executable");
    let children = format!("/proc/self/task/{}/children", rustix::thread::gettid().as_raw_nonzero());
    let baseline_children = std::fs::read_to_string(&children).unwrap();
    let descriptor_count = || std::fs::read_dir("/proc/self/fd").unwrap().count();
    let baseline_descriptors = descriptor_count();
    let mut command = Command::new("timeout");
    command.args(["-k", "5", "30"]).arg(executable).arg("--session").env_clear()
        .stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut process = BlinkProcess::spawn(&mut command).unwrap();
    let pid = process.child.id().to_string();
    assert!(std::fs::read_to_string(&children).unwrap().split_whitespace().any(|child| child == pid));
    assert_eq!(descriptor_count(), baseline_descriptors + 2);
    let url = b"http://forms.test/first";
    let mime = b"text/html";
    let body = include_bytes!("../../../oracle/harness/blink-embed/pages/first.html");
    let fields = [url.as_slice(), mime.as_slice(), body.as_slice()];
    let mut input = process.child.stdin.take().unwrap();
    for field in fields { input.write_all(&u32::try_from(field.len()).unwrap().to_le_bytes()).unwrap(); }
    for field in fields { input.write_all(field).unwrap(); }
    let output = process.child.stdout.as_mut().unwrap();
    let mut length = [0; 4];
    output.read_exact(&mut length).unwrap();
    let length = u32::from_le_bytes(length) as usize;
    assert!((1..=1024).contains(&length));
    let mut observed = vec![0; length];
    output.read_exact(&mut observed).unwrap();
    assert!(observed.starts_with(url));
    input.write_all(&[1]).unwrap();
    drop(input);
    let (status, trailing) = process.finish().unwrap();
    assert_eq!(status.code(), Some(1));
    assert!(trailing.is_empty());
    assert_eq!(std::fs::read_to_string(&children).unwrap(), baseline_children);
    assert_eq!(descriptor_count(), baseline_descriptors);
}

fn compare_blink_session(page_script: Option<&str>) {
    asm_headless_fetch::network_role::install_broken_pipe_policy().unwrap();
    let executable = std::env::var_os("MANGANESE_BLINK_HOST").expect("Blink session executable");
    let oracle = std::fs::read_to_string(std::env::var_os("MANGANESE_BLINK_ORACLE").expect("Hydrogen observations")).unwrap();
    let observations: Vec<_> = oracle.lines().collect();
    let fields_per_page = if page_script.is_some() { 5 } else { 4 };
    assert_eq!(observations.len(), 2 * fields_per_page, "two Hydrogen observations");
    let lifecycle = std::env::var_os("MANGANESE_BLINK_LIFECYCLE").map(|path| std::fs::read_to_string(path).unwrap());
    let lifecycle_events: Vec<_> = lifecycle.as_deref().map(str::lines).into_iter().flatten().collect();
    assert!(lifecycle.is_none() || lifecycle_events.len() == 2, "two Hydrogen lifecycle observations");
    let mode = match (page_script, &lifecycle) {
        (Some(_), Some(_)) => {
            for (page, path) in observations.chunks_exact(fields_per_page).zip(["first", "second"]) {
                let text = page[2];
                assert!(text.ends_with(&format!("|parser-task|dom|failure-/{path}|dom-task|load|load-task|recovered")),
                    "missing scripted Hydrogen observations for {path}: {text}");
                assert_eq!(page[4], format!("TypeError: callback-/{path}"));
            }
            "--session-script"
        }
        (Some(_), None) => panic!("scripted comparison requires Hydrogen lifecycle events"),
        (None, Some(_)) => "--session-events",
        (None, None) => "--session",
    };
    let pages = [include_str!("../../../oracle/harness/blink-embed/pages/first.html"),
                 include_str!("../../../oracle/harness/blink-embed/pages/second.html")]
        .map(|html| format!("{html}{}", page_script.unwrap_or_default()));
    let response = |html: &str| RelayMode::Capture { response: format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", html.len(), html).into_bytes() };
    let redirect = RelayMode::Capture { response: b"HTTP/1.1 302 Found\r\nLocation: /first\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() };
    let mut relay = spawn_relay(RelayMode::Concurrent(vec![redirect, response(&pages[0]), response(&pages[1])]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let first_url = observations[0].strip_suffix("/first").unwrap().to_owned() + "/redirect";
    let (mut probe, frame, mut probe_output) = create_retained(&service, &first_url, "attach");
    let mut command = Command::new("timeout");
    command.args(["-k", "5", "60"]).arg(&executable).arg(mode).env_clear()
        .stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut process = BlinkProcess::spawn(&mut command).expect("the Blink session starts");
    let mut previous_loader = None;
    for (index, page) in observations.chunks_exact(fields_per_page).enumerate() {
        if index == 1 {
            let input = probe.0.stdin.as_mut().unwrap();
            writeln!(input, "navigate-to {}", page[0]).unwrap();
            input.flush().unwrap();
            let mut reply = String::new();
            probe_output.read_line(&mut reply).unwrap();
            assert_eq!(reply.trim(), "navigated");
        }
        let document = completion(&service, &frame);
        assert_eq!(document.frame_id, frame);
        if let Some(previous) = previous_loader.as_ref() { assert_ne!(&document.loader_id, previous); }
        previous_loader = Some(document.loader_id);
        let response = document.outcome.unwrap();
        let mime = response.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case(b"content-type"))
            .map(|(_, value)| value.as_slice()).expect("response content type");
        let fields = [document.final_url.as_bytes(), mime, response.body.as_slice()];
        let input = process.child.stdin.as_mut().unwrap();
        for field in fields { input.write_all(&u32::try_from(field.len()).unwrap().to_le_bytes()).unwrap(); }
        for field in fields { input.write_all(field).unwrap(); }
        input.flush().unwrap();
        let output = process.child.stdout.as_mut().unwrap();
        let mut length = [0; 4];
        output.read_exact(&mut length).unwrap();
        let length = u32::from_le_bytes(length) as usize;
        assert!((1..=1024).contains(&length), "invalid Blink result length: {length}");
        let mut result = vec![0; length];
        output.read_exact(&mut result).unwrap();
        let mut expected = page.join("\n");
        if lifecycle.is_some() { expected.push('\n'); expected.push_str(lifecycle_events[index]); }
        assert_eq!(std::str::from_utf8(&result).unwrap(), expected);
    }
    drop(process.child.stdin.take());
    let (status, output) = process.finish().unwrap();
    assert!(status.success(), "Blink session failed: {status}");
    assert!(output.is_empty(), "unexpected trailing Blink output");
    finish(&mut probe, "close");
    drop(service);
    relay.stop_and_join();
}

#[test]
fn document_resource_uses_the_committed_origin_and_jar() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nAccess-Control-Allow-Origin: http://forms.test\r\nAccess-Control-Expose-Headers: X-Visible, Set-Cookie\r\nX-Visible: one\r\nX-Visible: two\r\nX-Hidden: private\r\nSet-Cookie: document=one; Path=/; HttpOnly\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nread";
    let mut relay = spawn_relay(RelayMode::Capture { response: response.to_vec() });
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let (mut probe, frame) = page(&service, "http://forms.test/document");
    let document = completion(&service, &frame);
    assert!(document.outcome.is_ok());
    let fetch = |url: &str, mode| {
        let request = resource_request(&frame, &document.loader_id, url, mode);
        smol::block_on(service.fetch_document_resource(request, Deadline::after(Duration::from_secs(5)).unwrap()))
    };
    let ResourceResponse::Readable(read) = fetch("http://frame.test/cors", ResourceMode::Cors).unwrap() else {
        panic!("the CORS response must be readable");
    };
    assert_eq!(read.body, b"read");
    let values: Vec<_> = read.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"x-visible"))
        .map(|(_, value)| value.as_slice()).collect();
    assert_eq!(values, [b"one", b"two"]);
    assert!(!read.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(b"x-hidden") || name.eq_ignore_ascii_case(b"set-cookie")));
    let cors_wire = relay.observations().request_bytes.lock().unwrap().clone();
    assert!(cors_wire.windows(b"\r\nOrigin: http://forms.test\r\n".len()).any(|part| part == b"\r\nOrigin: http://forms.test\r\n"));
    assert!(!cors_wire.windows(b"\r\nCookie:".len()).any(|part| part == b"\r\nCookie:"));
    assert_eq!(fetch("http://frame.test/opaque", ResourceMode::NoCors).unwrap(), ResourceResponse::Opaque);
    let mut range = resource_request(&frame, &document.loader_id, "http://frame.test/private", ResourceMode::NoCors);
    range.headers.insert(http::header::RANGE, http::HeaderValue::from_static("bytes=1-2"));
    assert!(matches!(smol::block_on(service.fetch_document_resource(range, Deadline::after(Duration::from_secs(5)).unwrap())),
        Err(DocumentResourceError::Fetch(CorsResourceError::InvalidRequest))));
    assert!(matches!(fetch("http://frame.test/deny", ResourceMode::SameOrigin), Err(DocumentResourceError::Fetch(CorsResourceError::CrossOriginDenied))));
    assert!(matches!(fetch("http://forms.test/same", ResourceMode::SameOrigin).unwrap(), ResourceResponse::Readable(_)));
    let same_wire = relay.observations().request_bytes.lock().unwrap().clone();
    assert!(same_wire.windows(b"\r\nCookie: document=one\r\n".len()).any(|part| part == b"\r\nCookie: document=one\r\n"));

    finish(&mut probe, "navigate");
    assert!(completion(&service, &frame).outcome.is_ok());
    assert!(matches!(fetch("http://forms.test/stale", ResourceMode::Cors), Err(DocumentResourceError::DocumentClosed)));
    drop(service);
    relay.stop_and_join();
}

#[test]
fn closing_the_page_cancels_a_pending_document_resource() {
    let (request_seen, seen) = smol::channel::bounded(1);
    let (observed, closed) = smol::channel::bounded(1);
    let initial = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(), closing: Closing::CloseNotify,
    });
    let stalled = HttpsOrigin::new(OriginScript::StallResponse { request_seen, observed });
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![initial, stalled]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let (mut probe, frame) = page(&service, HTTPS_URL);
    let document = completion(&service, &frame);
    assert!(document.outcome.is_ok());
    let request = resource_request(&frame, &document.loader_id, "https://verified.https.test/resource", ResourceMode::Cors);
    let fetch = service.fetch_document_resource(request, Deadline::after(Duration::from_secs(10)).unwrap());
    let close_page = async {
        assert!(wait_signal(&seen));
        finish(&mut probe, "close");
    };
    let (outcome, ()) = smol::block_on(smol::future::zip(fetch, close_page));
    assert!(matches!(outcome, Err(DocumentResourceError::DocumentClosed)));
    assert!(wait_signal(&closed));
    assert_eq!(relay.counter().active(), 0);
    drop(service);
    relay.stop_and_join();
}

#[test]
fn the_network_child_waits_for_cors_before_reading_resource_bodies() {
    let initial = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        closing: Closing::CloseNotify,
    });
    let stalled = |partial: &[u8]| {
        let (release, held) = std::sync::mpsc::sync_channel(1);
        let (request_seen, seen) = smol::channel::bounded(1);
        let (observed, closed) = smol::channel::bounded(1);
        (HttpsOrigin::new(OriginScript::StallBody { partial: partial.to_vec(), request_seen, release: held, observed }),
            release, seen, closed)
    };
    let (preflight, release_preflight, preflight_seen, preflight_closed) = stalled(b"HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: https://verified.https.test\r\nAccess-Control-Allow-Methods: PUT\r\nContent-Length: 8\r\nConnection: close\r\n\r\n");
    let actual = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: https://verified.https.test\r\nAccess-Control-Expose-Headers: X-Visible\r\nX-Visible: yes\r\nX-Hidden: no\r\nContent-Length: 4\r\nConnection: close\r\n\r\nokay".to_vec(),
        closing: Closing::CloseNotify,
    });
    let (blocked, release_blocked, blocked_seen, blocked_closed) = stalled(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n");
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![initial, preflight, actual, blocked]));
    let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
    command.arg("--network-role").arg(relay.address().to_string());
    let role = NetworkRole::spawn(command).unwrap();
    let service = NavigationService::start_with_network_role(SocketAddr::from(([127, 0, 0, 1], 0)), role).unwrap();
    let (mut probe, frame) = page(&service, "https://verified.https.test/process-document");
    let document = completion(&service, &frame);
    assert!(document.outcome.is_ok());

    let mut allowed = resource_request(&frame, &document.loader_id, "https://verified.https.test:444/allowed", ResourceMode::Cors);
    allowed.method = http::Method::PUT;
    allowed.body = b"upload".to_vec();
    let response = smol::block_on(service.fetch_document_resource(allowed, Deadline::after(Duration::from_secs(5)).unwrap())).unwrap();
    let ResourceResponse::Readable(response) = response else { panic!("the permitted CORS response must be readable") };
    assert_eq!(response.body, b"okay");
    assert!(response.headers.iter().any(|(name, value)| name.eq_ignore_ascii_case(b"x-visible") && value == b"yes"));
    assert!(!response.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(b"x-hidden")));
    assert!(wait_signal(&preflight_seen));
    let request = relay.observations().request.lock().unwrap().clone();
    assert!(request.starts_with("PUT /allowed "));
    assert!(request.contains("\r\nOrigin: https://verified.https.test\r\n"));
    release_preflight.send(()).unwrap();
    assert!(wait_signal(&preflight_closed));

    let denied = resource_request(&frame, &document.loader_id, "https://verified.https.test:444/blocked", ResourceMode::Cors);
    let response = smol::block_on(service.fetch_document_resource(denied, Deadline::after(Duration::from_secs(5)).unwrap()));
    assert!(matches!(response, Err(DocumentResourceError::Fetch(CorsResourceError::Access(CorsError::MissingOrigin)))), "{response:?}");
    assert!(wait_signal(&blocked_seen));
    release_blocked.send(()).unwrap();
    assert!(wait_signal(&blocked_closed));
    finish(&mut probe, "close");
    drop(service);
    relay.stop_and_join();
}

#[test]
fn h2_resource_connections_respect_the_top_level_site_credentials_and_origin() {
    for process in [false, true] {
        let resources = (0..5).map(|_| {
            let mut origin = HttpsOrigin::new(OriginScript::H2Idle(b"resource".to_vec()));
            origin.alpn = vec![b"h2".to_vec()];
            RelayMode::Https(origin)
        });
        let streams = observe_resource_partitions(process, resources, |observations| *observations.h2.request_streams.lock().unwrap().last().unwrap());
        assert_eq!(streams, [1, 3, 1, 1, 1, 1, 5]);
    }
}

#[test]
fn tls_tickets_are_only_offered_within_the_resource_connection_partition() {
    for process in [false, true] {
        let origins = (0..7).map(|_| RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nresource".to_vec(), closing: Closing::CloseNotify,
        })));
        let offered = observe_resource_partitions(process, origins, |observations| {
            offers_tls13_ticket(&observations.tls.client_hello.lock().unwrap())
        });
        assert_eq!(offered, [false, true, false, false, false, false, true]);
    }
}

fn observe_resource_partitions<T>(process: bool, resources: impl IntoIterator<Item = RelayMode>,
    mut observe: impl FnMut(&asm_headless_fetch::test_support::RelayObservations) -> T) -> Vec<T> {
    let document = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
    let secure_document = || RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
        response: document.to_vec(), closing: Closing::CloseNotify,
    }));
    let origins = [secure_document(), secure_document(), RelayMode::Capture { response: document.to_vec() }].into_iter().chain(resources);
    let mut relay = spawn_relay(RelayMode::Concurrent(origins.collect()));
    let address = SocketAddr::from(([127, 0, 0, 1], 0));
    let service = if process {
        let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
        command.arg("--network-role").arg(relay.address().to_string());
        NavigationService::start_with_network_role(address, NetworkRole::spawn(command).unwrap()).unwrap()
    } else {
        NavigationService::start(address, relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap()
    };
    let documents = ["https://verified.https.test/document", "https://h2.https.test/document", "http://foreign.test/document"];
    let mut pages: Vec<_> = documents.into_iter().map(|url| {
        let (probe, frame) = page(&service, url);
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok(), "{url}: {:?}", document.outcome);
        (probe, frame, document.loader_id)
    }).collect();
    let mut observed = Vec::new();
    for (page, credentials, port) in [
        (0, CredentialsMode::Omit, 444), (1, CredentialsMode::Omit, 444), (2, CredentialsMode::Omit, 444),
        (0, CredentialsMode::SameOrigin, 444), (0, CredentialsMode::Include, 444),
        (0, CredentialsMode::Omit, 445), (0, CredentialsMode::Omit, 444),
    ] {
        let (_, frame, loader) = &pages[page];
        let mut request = resource_request(frame, loader, &format!("https://verified.https.test:{port}/resource"), ResourceMode::NoCors);
        request.credentials = credentials;
        let response = smol::block_on(service.fetch_document_resource(request, Deadline::after(Duration::from_secs(5)).unwrap())).unwrap();
        assert!(matches!(response, ResourceResponse::Opaque), "{response:?}");
        observed.push(observe(relay.observations()));
    }
    for (probe, ..) in &mut pages { finish(probe, "close"); }
    drop(service);
    relay.stop_and_join();
    observed
}

fn offers_tls13_ticket(record: &[u8]) -> bool {
    assert_eq!(record[5], 1, "expect a TLS ClientHello");
    let session = &record[5 + 4 + 2 + 32..];
    let suites = &session[1 + usize::from(session[0])..];
    let compression = &suites[2 + usize::from(u16::from_be_bytes([suites[0], suites[1]]))..];
    let length = &compression[1 + usize::from(compression[0])..];
    let mut extensions = &length[2..2 + usize::from(u16::from_be_bytes([length[0], length[1]]))];
    while !extensions.is_empty() {
        let kind = u16::from_be_bytes([extensions[0], extensions[1]]);
        let length = usize::from(u16::from_be_bytes([extensions[2], extensions[3]]));
        if kind == 41 { return true; }
        extensions = &extensions[4 + length..];
    }
    false
}

#[test]
fn document_resource_redirects_match_the_frozen_fetch_trace() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_resource_redirect.py");
    let mut fixture = Probe(Command::new("python3").arg("-B").arg(script).arg("--candidate").arg(&root)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap());
    let mut address = String::new();
    BufReader::new(fixture.0.stdout.take().unwrap()).read_line(&mut address).unwrap();
    let relay = address.trim().parse().unwrap();
    let counter = Arc::new(asm_headless_fetch::ConnectionCounter::default());
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay, Arc::clone(&counter), fixture_tls).unwrap();
    let (mut probe, frame) = page(&service, "http://forms.test/document?source=1");
    let document = completion(&service, &frame);
    assert!(document.outcome.is_ok());
    let fetch = |path: &str, mode: ResourceMode, redirect: ResourceRedirectMode, method, body: &[u8], authorization: Option<&'static str>| {
        let mut request = resource_request(&frame, &document.loader_id, &format!("http://forms.test/redirect/{path}"), mode);
        request.redirect = redirect;
        request.method = method;
        request.body = body.to_vec();
        if !body.is_empty() { request.headers.insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("text/plain")); }
        if let Some(value) = authorization { request.headers.insert(http::header::AUTHORIZATION, http::HeaderValue::from_static(value)); }
        smol::block_on(service.fetch_document_resource(request, Deadline::after(Duration::from_secs(5)).unwrap()))
    };
    let follow = fetch("follow", ResourceMode::Cors, ResourceRedirectMode::Follow, http::Method::POST, b"discarded", Some("Bearer fixture")).unwrap();
    assert!(matches!(follow, ResourceResponse::Readable(response) if response.status == 200 && response.body == b"resource"));
    assert_eq!(fetch("manual", ResourceMode::Cors, ResourceRedirectMode::Manual, http::Method::GET, b"", None).unwrap(), ResourceResponse::OpaqueRedirect);
    assert!(matches!(fetch("error", ResourceMode::Cors, ResourceRedirectMode::Error, http::Method::GET, b"", None),
        Err(DocumentResourceError::Fetch(CorsResourceError::RedirectDisallowed))));
    assert!(matches!(fetch("same-origin", ResourceMode::SameOrigin, ResourceRedirectMode::Follow, http::Method::GET, b"", None),
        Err(DocumentResourceError::Fetch(CorsResourceError::CrossOriginDenied))));
    assert_eq!(fetch("no-cors", ResourceMode::NoCors, ResourceRedirectMode::Follow, http::Method::GET, b"", None).unwrap(), ResourceResponse::Opaque);
    let preserved = fetch("preserve", ResourceMode::Cors, ResourceRedirectMode::Follow, http::Method::POST, b"kept", None).unwrap();
    assert!(matches!(preserved, ResourceResponse::Readable(response) if response.status == 200 && response.body == b"resource"));
    finish(&mut probe, "detach");
    finish(&mut fixture, "done");
    assert_eq!(counter.active(), 0);
}

#[test]
fn document_resource_preflight_reuse_matches_frozen_hydrogen() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_cors_frozen.py");
    let mut fixture = Probe(Command::new("python3").arg("-B").arg(script).arg("--candidate").arg(&root).arg("--preflight-cache")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap());
    let mut address = String::new();
    BufReader::new(fixture.0.stdout.take().unwrap()).read_line(&mut address).unwrap();
    let relay = address.trim().parse().unwrap();
    let counter = Arc::new(asm_headless_fetch::ConnectionCounter::default());
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay, Arc::clone(&counter), fixture_tls).unwrap();
    let (mut probe, frame) = page(&service, "http://forms.test/");
    let document = completion(&service, &frame);
    assert!(document.outcome.is_ok());
    for (path, credentials) in [
        ("cache", CredentialsMode::Omit), ("cache", CredentialsMode::Omit),
        ("cache", CredentialsMode::Include), ("cache", CredentialsMode::Include),
        ("no-cache", CredentialsMode::Omit), ("no-cache", CredentialsMode::Omit),
    ] {
        let mut request = resource_request(&frame, &document.loader_id, &format!("http://frame.test/cors/{path}"), ResourceMode::Cors);
        request.method = http::Method::PATCH;
        request.credentials = credentials;
        request.headers.insert("x-allowed", http::HeaderValue::from_static("fixture"));
        let result = smol::block_on(service.fetch_document_resource(request, Deadline::after(Duration::from_secs(5)).unwrap())).unwrap();
        assert!(matches!(result, ResourceResponse::Readable(response) if response.status == 200 && response.body == b"fixture"));
    }
    finish(&mut probe, "detach");
    finish(&mut fixture, "done");
    assert_eq!(counter.active(), 0);
}

#[test]
fn authenticated_hsts_upgrades_resources_and_later_navigations() {
    let tls_response = |headers: &[u8]| {
        let mut response = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 6\r\nCache-Control: no-store\r\nConnection: close\r\n".to_vec();
        response.extend_from_slice(headers);
        response.extend_from_slice(b"\r\nsecure");
        HttpsOrigin::new(OriginScript::Respond { response, closing: Closing::CloseNotify })
    };
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![
        tls_response(b"Strict-Transport-Security: max-age=3600\r\n"),
        tls_response(b""),
        tls_response(b"Strict-Transport-Security: max-age=0\r\n"),
        tls_response(b""),
    ]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let (mut probe, frame) = page(&service, HTTPS_URL);
    let document = completion(&service, &frame);
    assert_eq!(document.outcome.unwrap().body, b"secure");

    let resource = resource_request(&frame, &document.loader_id, "http://verified.https.test/resource", ResourceMode::SameOrigin);
    let result = smol::block_on(service.fetch_document_resource(resource, Deadline::after(Duration::from_secs(5)).unwrap())).unwrap();
    assert!(matches!(result, ResourceResponse::Readable(response) if response.body == b"secure"));
    finish(&mut probe, "detach");

    let (mut probe, frame) = page(&service, "http://verified.https.test/upgrade?kept=1");
    let document = completion(&service, &frame);
    assert_eq!(document.outcome.unwrap().body, b"secure");
    assert_eq!(service.endpoint().committed_document(&frame, &document.loader_id).unwrap().url(), "https://verified.https.test/upgrade?kept=1");
    finish(&mut probe, "detach");

    let (mut probe, frame) = page(&service, "http://verified.https.test/cleared");
    assert!(completion(&service, &frame).outcome.is_err());
    assert_eq!(*relay.observations().connect_target.lock().unwrap(), "verified.https.test:80");
    finish(&mut probe, "detach");
    drop(service);
    relay.stop_and_join();
}

#[test]
fn plaintext_hsts_does_not_change_the_next_connection() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nStrict-Transport-Security: max-age=3600\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nplain";
    let mut relay = spawn_relay(RelayMode::Capture { response: response.to_vec() });
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    for path in ["learn", "next"] {
        let (mut probe, frame) = page(&service, &format!("http://forms.test/{path}"));
        assert_eq!(completion(&service, &frame).outcome.unwrap().body, b"plain");
        assert_eq!(*relay.observations().connect_target.lock().unwrap(), "forms.test:80");
        finish(&mut probe, "detach");
    }
    drop(service);
    relay.stop_and_join();
}

#[test]
fn profile_adblock_toggle_controls_the_connection_for_a_document() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp").join(format!("document-filters-{}", std::process::id()));
    let profile = root.join("profile");
    let seed = root.join("seed");
    std::fs::create_dir_all(profile.join("Default")).unwrap();
    std::fs::create_dir_all(seed.join("assets/filters")).unwrap();
    std::fs::write(seed.join("assets/assets.json"), br#"{"test":{"content":"filters","contentURL":"assets/filters/test.txt"}}"#).unwrap();
    std::fs::write(seed.join("assets/filters/test.txt"), "!#if env_chromium\n||forms.test^$document\n!#endif\n").unwrap();
    std::fs::write(seed.join("resources.json"), b"[]").unwrap();
    check_profile_adblock(&profile, &seed, "/filter");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn adblock_rewrites_only_eligible_methods_at_the_network_boundary() {
    let root = std::env::temp_dir().join(format!("adblock-rewrite-{}", std::process::id()));
    let profile = root.join("profile");
    let seed = root.join("seed");
    std::fs::create_dir_all(profile.join("Default")).unwrap();
    std::fs::create_dir_all(seed.join("assets/filters")).unwrap();
    std::fs::write(seed.join("assets/assets.json"), br#"{"test":{"content":"filters","contentURL":"assets/filters/test.txt"}}"#).unwrap();
    std::fs::write(seed.join("assets/filters/test.txt"), "*$removeparam=tracking").unwrap();
    std::fs::write(seed.join("resources.json"), b"[]").unwrap();
    let mut preferences = profile_preferences::Preferences::load(&profile).unwrap();
    preferences.set_adblock(true).unwrap();
    preferences.save().unwrap();
    let mut relay = spawn_relay(RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() });
    let service = NavigationService::start_with_profile_storage(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(),
        Arc::clone(relay.counter()), fixture_tls, NavigationProfile { directory: profile, disk_cache_root: None,
            adblock_seed: Some(seed), hsts_preloads: None }).unwrap();
    let url = "http://forms.test/document?tracking=1&keep=2";
    let (mut probe, frame) = page(&service, url);
    let document = completion(&service, &frame);
    assert!(document.outcome.is_ok());
    assert_eq!(document.final_url, url);
    assert!(relay.observations().request_bytes.lock().unwrap().starts_with(b"GET /document?keep=2 "));
    for (method, query) in [("GET", "keep=2"), ("HEAD", "keep=2"), ("OPTIONS", "keep=2"),
                            ("POST", "tracking=1&keep=2"), ("PUT", "tracking=1&keep=2"), ("DELETE", "tracking=1&keep=2")] {
        let mut request = resource_request(&frame, &document.loader_id, "http://forms.test/api?tracking=1&keep=2", ResourceMode::SameOrigin);
        request.method = http::Method::from_bytes(method.as_bytes()).unwrap();
        let result = smol::block_on(service.fetch_document_resource(request, Deadline::after(Duration::from_secs(5)).unwrap()));
        assert!(matches!(result, Ok(ResourceResponse::Readable(_))), "{method}: {result:?}");
        assert!(relay.observations().request_bytes.lock().unwrap().starts_with(format!("{method} /api?{query} ").as_bytes()), "{method}");
    }
    finish(&mut probe, "close");
    drop(service);
    relay.stop_and_join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "requires the extracted, verified Hydrogen filter bundle in MANGANESE_ADBLOCK_SEED"]
fn hydrogen_seed_controls_live_document_egress() {
    let seed = std::env::var_os("MANGANESE_ADBLOCK_SEED").expect("set the verified filter bundle directory");
    let profile = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp").join(format!("document-filter-profile-{}", std::process::id()));
    std::fs::create_dir_all(profile.join("Default")).unwrap();
    check_profile_adblock(&profile, Path::new(&seed), "/page/bouncy.php?ad=1");
    std::fs::remove_dir_all(profile).unwrap();
}

#[test]
#[ignore = "requires the extracted, verified Hydrogen filter bundle in MANGANESE_ADBLOCK_SEED"]
fn hydrogen_seed_controls_document_resource_egress_in_no_cors_mode() {
    let seed = std::env::var_os("MANGANESE_ADBLOCK_SEED").expect("set the verified filter bundle directory");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_adblock_frozen.py");
    let mut fixture = Probe(Command::new("python3").arg("-B").arg(script).arg("--candidate").arg(&root)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap());
    let mut endpoint = String::new();
    BufReader::new(fixture.0.stdout.take().unwrap()).read_line(&mut endpoint).unwrap();
    let relay = endpoint.trim().parse().unwrap();
    for enabled in [true, false] {
        let profile = root.join(format!("document-resource-adblock-{}-{enabled}", std::process::id()));
        std::fs::create_dir_all(profile.join("Default")).unwrap();
        let mut preferences = profile_preferences::Preferences::load(&profile).unwrap();
        preferences.set_adblock(enabled).unwrap();
        preferences.save().unwrap();
        let counter = Arc::new(asm_headless_fetch::ConnectionCounter::default());
        let service = NavigationService::start_with_profile_storage(SocketAddr::from(([127, 0, 0, 1], 0)), relay, Arc::clone(&counter),
            fixture_tls, NavigationProfile { directory: profile.clone(), disk_cache_root: None, adblock_seed: Some(seed.clone().into()), hsts_preloads: None }).unwrap();
        let (mut probe, frame) = page(&service, "http://forms.test/");
        let document = completion(&service, &frame);
        assert!(document.outcome.is_ok());
        let request = resource_request(&frame, &document.loader_id, "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js", ResourceMode::NoCors);
        let result = smol::block_on(service.fetch_document_resource(request, Deadline::after(Duration::from_secs(5)).unwrap()));
        if enabled {
            assert!(matches!(result, Err(DocumentResourceError::Fetch(CorsResourceError::Network(FetchError::BlockedByClient)))), "{result:?}");
        } else {
            assert!(matches!(result, Err(DocumentResourceError::Fetch(CorsResourceError::Network(FetchError::Http1(_))))), "the SOCKS fixture refuses the ad connection: {result:?}");
        }
        finish(&mut probe, "detach");
        assert_eq!(counter.active(), 0);
        drop(service);
        std::fs::remove_dir_all(profile).unwrap();
    }
    finish(&mut fixture, "done");
}

fn check_profile_adblock(profile: &Path, seed: &Path, path: &str) {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nplain";
    for enabled in [true, false] {
        let mut preferences = profile_preferences::Preferences::load(profile).unwrap();
        preferences.set_adblock(enabled).unwrap();
        preferences.save().unwrap();
        let mut relay = spawn_relay(RelayMode::Capture { response: response.to_vec() });
        let service = NavigationService::start_with_profile_storage(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(),
            Arc::clone(relay.counter()), fixture_tls, NavigationProfile { directory: profile.into(), disk_cache_root: None, adblock_seed: Some(seed.into()), hsts_preloads: None }).unwrap();
        let (mut probe, target) = page(&service, &format!("http://forms.test{path}"));
        finish(&mut probe, "detach");
        let outcome = completion(&service, &target).outcome;
        let requests = relay.observations().request_bytes.lock().unwrap();
        if enabled {
            assert!(matches!(outcome, Err(FetchError::BlockedByClient)));
            assert!(requests.is_empty(), "a filtered navigation did not reach the relay");
        } else {
            assert_eq!(outcome.unwrap().body, b"plain");
            assert!(requests.starts_with(format!("GET {path} ").as_bytes()));
        }
        drop(requests);
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn appliance_page_with_http_url_loads_without_a_page_navigate_command() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nplain";
    let mut relay = spawn_relay(RelayMode::Capture { response: response.to_vec() });
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let (mut probe, target) = page(&service, "http://forms.test/initial");
    finish(&mut probe, "detach");
    let response = completion(&service, &target).outcome.unwrap();
    assert_eq!(response.body, b"plain");
    assert!(relay.observations().request_bytes.lock().unwrap().starts_with(b"GET /initial "));
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn created_http_target_loads_without_any_attachment() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nplain";
    let mut relay = spawn_relay(RelayMode::Capture { response: response.to_vec() });
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let (mut probe, target) = create(&service, "http://forms.test/unattached", "unattached");
    let result = completion(&service, &target).outcome.unwrap();
    assert_eq!(result.body, b"plain");
    finish(&mut probe, "inspect");
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn appliance_page_session_identifies_the_initially_loaded_document() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nplain";
    let mut relay = spawn_relay(RelayMode::Capture { response: response.to_vec() });
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let (mut probe, target) = page(&service, "http://forms.test/initial");
    assert_eq!(completion(&service, &target).outcome.unwrap().body, b"plain");
    finish(&mut probe, "inspect-session");
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn gzip_document_is_decoded_at_the_navigation_boundary() {
    let gzip = [31,139,8,0,0,0,0,0,0,3,179,81,76,201,79,46,169,44,72,85,200,40,201,205,177,179,41,176,75,73,77,206,79,73,77,81,72,175,202,44,80,0,74,150,230,166,230,149,216,232,23,216,1,0,24,80,50,127,43,0,0,0];
    let mut response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", gzip.len()).into_bytes();
    response.extend_from_slice(&gzip);
    let mut relay = spawn_relay(RelayMode::Capture { response });
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let (mut probe, target) = page(&service, "http://forms.test/gzip");
    let response = completion(&service, &target).outcome.unwrap();
    assert_eq!(response.body, b"<!doctype html><p>decoded gzip document</p>");
    finish(&mut probe, "inspect");
    drop(service);
    relay.stop_and_join();
}

#[test]
fn zstd_document_after_a_skippable_frame_is_delivered() {
    let encoded = b"\x50\x2a\x4d\x18\x03\x00\x00\x00xyz\x28\xb5\x2f\xfd\x04\x58\xb9\x01\x00<!doctype html><title>decoded</title><p>body marker</p>\x99\xac\x5d\x10";
    let mut response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Encoding: zstd\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", encoded.len()).into_bytes();
    response.extend_from_slice(encoded);
    let mut relay = spawn_relay(RelayMode::Capture { response });
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let (mut probe, target) = page(&service, "http://localhost/zstd");
    let response = completion(&service, &target).outcome.unwrap();
    assert_eq!(response.body, b"<!doctype html><title>decoded</title><p>body marker</p>");
    finish(&mut probe, "inspect");
    drop(service);
    relay.stop_and_join();
}

#[test]
fn gzip_document_is_decoded_after_http2_data_frames() {
    let gzip = [31,139,8,0,0,0,0,0,0,3,179,81,76,201,79,46,169,44,72,85,200,40,201,205,177,179,41,176,75,73,77,206,79,73,77,81,72,175,202,44,80,0,74,150,230,166,230,149,216,232,23,216,1,0,24,80,50,127,43,0,0,0];
    let headers = [0x88, 0x0f, 0x0b, 4, b'g', b'z', b'i', b'p'];
    let mut frames = vec![0, 0, headers.len() as u8, 1, 4, 0, 0, 0, 1];
    frames.extend_from_slice(&headers);
    frames.extend_from_slice(&[0, 0, gzip.len() as u8, 0, 1, 0, 0, 0, 1]);
    frames.extend_from_slice(&gzip);
    let mut origin = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let (mut probe, target) = page(&service, "https://verified.https.test/gzip");
    let response = completion(&service, &target).outcome.unwrap();
    assert_eq!(response.body, b"<!doctype html><p>decoded gzip document</p>");
    finish(&mut probe, "inspect");
    drop(service);
    relay.stop_and_join();
}

#[test]
fn appliance_page_returns_before_https_response_and_survives_debugger_disconnect() {
    let (sent, seen) = smol::channel::bounded(1);
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let origin = HttpsOrigin::new(OriginScript::DeferredResponse {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nsecure".to_vec(),
        request_seen: sent, release: released,
    });
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let (mut probe, target) = page(&service, "https://verified.https.test/initial");
    assert!(wait_signal(&seen), "the target began its request before a response");
    assert!(service.take_completion(&target).is_none());
    finish(&mut probe, "detach");
    release.send(()).unwrap();
    assert_eq!(completion(&service, &target).outcome.unwrap().body, b"secure");
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn closing_appliance_created_page_cancels_its_initial_request() {
    let (sent, seen) = smol::channel::bounded(1);
    let (closed, observed) = smol::channel::bounded(1);
    let origin = HttpsOrigin::new(OriginScript::StallResponse { request_seen: sent, observed: closed });
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let (mut probe, target) = page(&service, "https://verified.https.test/stalled");
    assert!(wait_signal(&seen), "the target sent its initial request");
    finish(&mut probe, "close");
    assert!(wait_signal(&observed), "closing the target closed the origin connection");
    assert!(service.take_completion(&target).is_none());
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn later_page_navigation_replaces_the_initial_request() {
    let (sent, seen) = smol::channel::bounded(1);
    let (closed, observed) = smol::channel::bounded(1);
    let initial = HttpsOrigin::new(OriginScript::StallResponse { request_seen: sent, observed: closed });
    let replacement = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\nreplacement".to_vec(),
        closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![initial, replacement]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let (mut probe, target) = page(&service, "https://verified.https.test/initial");
    assert!(wait_signal(&seen), "the initial request reached the origin");
    finish(&mut probe, "navigate");
    assert!(wait_signal(&observed), "the initial request was canceled");
    assert_eq!(completion(&service, &target).outcome.unwrap().body, b"replacement");
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn failed_initial_https_navigation_remains_reachable() {
    let origin = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec(), closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let (mut probe, target) = page(&service, "https://wrong-host.https.test/failure");
    assert!(matches!(completion(&service, &target).outcome, Err(FetchError::Http1(_))));
    finish(&mut probe, "inspect");
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn created_target_waits_for_an_available_navigation_slot() {
    let (sent, seen) = smol::channel::bounded(32);
    let (closed, observed) = smol::channel::bounded(32);
    let mut origins: Vec<_> = (0..32).map(|_| HttpsOrigin::new(OriginScript::HoldResponse {
        request_seen: sent.clone(), observed: closed.clone(),
    })).collect();
    origins.push(HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nready".to_vec(),
        closing: Closing::CloseNotify,
    }));
    origins.push(HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        closing: Closing::CloseNotify,
    }));
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(origins));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let mut held = Vec::new();
    for index in 0..32 {
        let mode = if index == 0 { "attach" } else { "unattached" };
        let (probe, _) = create(&service, &format!("https://verified.https.test/held-{index}"), mode);
        assert!(wait_signal(&seen), "the held navigation reached the origin");
        held.push(probe);
    }
    let (mut closed_waiter, _) = create(&service, "https://verified.https.test/closed-waiter", "unattached");
    finish(&mut closed_waiter, "close");
    let (mut waiting, target) = create(&service, "https://verified.https.test/waiting", "unattached");
    writeln!(held[0].0.stdin.as_mut().unwrap(), "navigate").unwrap();
    assert!(wait_signal(&observed), "replacing the held target releases its connection");
    assert_eq!(completion(&service, &target).outcome.unwrap().body, b"ready");
    assert!(held[0].0.wait().unwrap().success());
    finish(&mut waiting, "close");
    for probe in &mut held[1..] { finish(probe, "close"); }
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn saturated_backlog_rejects_a_replacement_without_stranding_it() {
    let (sent, seen) = smol::channel::bounded(32);
    let (closed, _observed) = smol::channel::bounded(32);
    let origins = (0..32).map(|_| HttpsOrigin::new(OriginScript::HoldResponse {
        request_seen: sent.clone(), observed: closed.clone(),
    })).collect();
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(origins));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let mut held = Vec::new();
    for index in 0..32 {
        let mode = if index == 0 { "attach" } else { "unattached" };
        let (probe, _) = create(&service, &format!("https://verified.https.test/held-{index}"), mode);
        assert!(wait_signal(&seen));
        held.push(probe);
    }
    let (mut superseded, _) = create(&service, "https://verified.https.test/superseded", "attach");
    finish(&mut superseded, "supersede");
    let mut waiting = Vec::new();
    for index in 0..31 {
        let (probe, _) = create(&service, &format!("https://verified.https.test/waiting-{index}"), "unattached");
        waiting.push(probe);
    }
    writeln!(held[0].0.stdin.as_mut().unwrap(), "navigate").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = held[0].0.try_wait().unwrap() { break status; }
        assert!(Instant::now() < deadline, "an admitted replacement did not receive a reply");
        std::thread::yield_now();
    };
    assert!(!status.success());
    let mut error = String::new();
    held[0].0.stderr.take().unwrap().read_to_string(&mut error).unwrap();
    assert!(error.contains("Navigation consumer unavailable"), "{error}");
    for probe in &mut waiting { finish(probe, "close"); }
    for probe in &mut held[1..] { finish(probe, "close"); }
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}
