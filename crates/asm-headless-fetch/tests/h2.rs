use std::cell::RefCell;
use std::cmp::min;
use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use futures_io::{AsyncRead, AsyncWrite};
use h2_client::{ErrorKind, Profile};
use http::Request;

const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
const SETTINGS: u8 = 0x4;
const HEADERS: u8 = 0x1;
const DATA: u8 = 0x0;
const RESET: u8 = 0x3;
const WINDOW_UPDATE: u8 = 0x8;
const GOAWAY: u8 = 0x7;
const ACK: u8 = 0x1;
const END_STREAM: u8 = 0x1;
const END_HEADERS: u8 = 0x4;
const MAX_FRAME: usize = 16_384;
const CHROMIUM_SETTINGS: [(u16, u32); 4] = [(1, 65_536), (2, 0), (4, 6_291_456), (6, 262_144)];
const CONNECTION_WINDOW_UPDATE: u32 = 15_663_105;

#[derive(Default)]
struct PipeState {
    bytes: VecDeque<u8>,
    closed: bool,
    reader: Option<Waker>,
}

struct PipeReader(Rc<RefCell<PipeState>>);

struct PipeWriter(Rc<RefCell<PipeState>>);

struct Duplex {
    reader: PipeReader,
    writer: PipeWriter,
}

fn duplex() -> (Duplex, Duplex) {
    let to_peer = Rc::new(RefCell::new(PipeState::default()));
    let to_client = Rc::new(RefCell::new(PipeState::default()));
    (
        Duplex { reader: PipeReader(to_client.clone()), writer: PipeWriter(to_peer.clone()) },
        Duplex { reader: PipeReader(to_peer), writer: PipeWriter(to_client) },
    )
}

impl AsyncRead for PipeReader {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
        let mut state = self.0.borrow_mut();
        if state.bytes.is_empty() {
            if state.closed {
                return Poll::Ready(Ok(0));
            }
            state.reader = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let count = buf.len().min(state.bytes.len());
        for slot in &mut buf[..count] {
            *slot = state.bytes.pop_front().expect("a buffered byte");
        }
        Poll::Ready(Ok(count))
    }
}

impl AsyncWrite for PipeWriter {
    fn poll_write(self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let mut state = self.0.borrow_mut();
        state.bytes.extend(buf);
        if let Some(waker) = state.reader.take() {
            waker.wake();
        }
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut state = self.0.borrow_mut();
        state.closed = true;
        if let Some(waker) = state.reader.take() {
            waker.wake();
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncRead for Duplex {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().reader).poll_read(cx, buf)
    }
}

impl AsyncWrite for Duplex {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().writer).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().writer).poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().writer).poll_close(cx)
    }
}

async fn read_exact(io: &mut Duplex, size: usize) -> Vec<u8> {
    read_exact_opt(io, size).await.expect("the peer reads a frame")
}

async fn read_exact_opt(io: &mut Duplex, size: usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; size];
    let mut filled = 0;
    while filled < size {
        let count = smol::future::poll_fn(|cx| Pin::new(&mut *io).poll_read(cx, &mut out[filled..])).await.expect("a pipe read");
        if count == 0 {
            assert_eq!(filled, 0, "the client closed mid-frame");
            return None;
        }
        filled += count;
    }
    Some(out)
}

async fn write_all(io: &mut Duplex, bytes: &[u8]) {
    let mut written = 0;
    while written < bytes.len() {
        let count = smol::future::poll_fn(|cx| Pin::new(&mut *io).poll_write(cx, &bytes[written..])).await.expect("a pipe write");
        assert_ne!(count, 0, "the peer writes bytes");
        written += count;
    }
}

#[derive(Debug)]
struct Frame {
    kind: u8,
    flags: u8,
    stream: u32,
    payload: Vec<u8>,
}

impl Frame {
    fn code(&self) -> u32 {
        assert!(self.payload.len() >= 4);
        let at = if self.kind == GOAWAY { 4 } else { 0 };
        u32::from_be_bytes([self.payload[at], self.payload[at + 1], self.payload[at + 2], self.payload[at + 3]])
    }

    fn increment(&self) -> u32 {
        assert!(self.payload.len() >= 4);
        u32::from_be_bytes([self.payload[0], self.payload[1], self.payload[2], self.payload[3]]) & 0x7fff_ffff
    }
}

struct Peer {
    io: Duplex,
}

impl Peer {
    fn new(io: Duplex) -> Self {
        Peer { io }
    }

    async fn read_frame(&mut self) -> Frame {
        self.read_frame_opt().await.expect("the client sends a frame")
    }

    async fn read_frame_opt(&mut self) -> Option<Frame> {
        let head = read_exact_opt(&mut self.io, 9).await?;
        let size = usize::from(head[0]) << 16 | usize::from(head[1]) << 8 | usize::from(head[2]);
        let payload = read_exact(&mut self.io, size).await;
        Some(Frame { kind: head[3], flags: head[4], stream: u32::from_be_bytes([head[5], head[6], head[7], head[8]]), payload })
    }

    async fn send(&mut self, kind: u8, flags: u8, stream: u32, payload: &[u8]) {
        let mut frame = Vec::with_capacity(9 + payload.len());
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes()[1..]);
        frame.push(kind);
        frame.push(flags);
        frame.extend_from_slice(&stream.to_be_bytes());
        frame.extend_from_slice(payload);
        write_all(&mut self.io, &frame).await;
    }

    async fn send_settings(&mut self) {
        self.send(SETTINGS, 0, 0, &[]).await;
        self.send(SETTINGS, ACK, 0, &[]).await;
    }

    async fn expect_preface(&mut self) -> Vec<(u16, u32)> {
        assert_eq!(read_exact(&mut self.io, PREFACE.len()).await, PREFACE, "the client preface");
        let settings = self.read_frame().await;
        assert_eq!(settings.kind, SETTINGS);
        assert_eq!(settings.flags & ACK, 0);
        assert_eq!(settings.stream, 0);
        settings.payload.chunks(6).map(|entry| {
            (u16::from_be_bytes([entry[0], entry[1]]), u32::from_be_bytes([entry[2], entry[3], entry[4], entry[5]]))
        }).collect()
    }

    async fn expect_headers(&mut self) -> u32 {
        loop {
            let frame = self.read_frame().await;
            if frame.kind == HEADERS {
                assert_eq!(frame.flags & END_HEADERS, END_HEADERS);
                return frame.stream;
            }
        }
    }

    async fn send_response(&mut self, stream: u32, body: &[u8]) {
        let mut headers = Vec::new();
        hpack_status_ok(&mut headers);
        hpack_literal(&mut headers, Some(31), b"content-type", b"text/plain");
        self.send(HEADERS, END_HEADERS, stream, &headers).await;
        self.send(DATA, END_STREAM, stream, body).await;
    }

    async fn drain_until_close(&mut self) -> Vec<Frame> {
        let mut frames = Vec::new();
        while let Some(mut frame) = self.read_frame_opt().await {
            if frame.kind == DATA {
                frame.payload.clear();
            }
            frames.push(frame);
        }
        frames
    }
}

fn hpack_integer(out: &mut Vec<u8>, value: usize, prefix_bits: u8, prefix: u8) {
    let limit = (1usize << prefix_bits) - 1;
    if value < limit {
        out.push(prefix | value as u8);
        return;
    }
    out.push(prefix | limit as u8);
    let mut remaining = value - limit;
    while remaining >= 128 {
        out.push((remaining as u8 & 0x7f) | 0x80);
        remaining >>= 7;
    }
    out.push(remaining as u8);
}

fn hpack_string(out: &mut Vec<u8>, value: &[u8]) {
    hpack_integer(out, value.len(), 7, 0);
    out.extend_from_slice(value);
}

fn hpack_literal(out: &mut Vec<u8>, name_index: Option<usize>, name: &[u8], value: &[u8]) {
    match name_index {
        Some(index) => hpack_integer(out, index, 4, 0),
        None => {
            out.push(0);
            hpack_string(out, name);
        }
    }
    hpack_string(out, value);
}

fn hpack_status_ok(out: &mut Vec<u8>) {
    hpack_integer(out, 8, 7, 0x80);
}

fn get(path: &str) -> Request<()> {
    Request::builder().method("GET").version(http::Version::HTTP_2).uri(format!("https://origin.test{path}")).body(()).expect("a request")
}

#[test]
fn the_session_opens_with_the_measured_chromium_profile() {
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(async {
        let (client_io, peer_io) = duplex();
        let (client, connection) = h2_client::connect(client_io).await.expect("the session opens");
        let driver = executor.spawn(async move { connection.await });
        let mut peer = Peer::new(peer_io);
        assert_eq!(peer.expect_preface().await, CHROMIUM_SETTINGS.to_vec(), "the initial SETTINGS entries and order");
        let window = peer.read_frame().await;
        assert_eq!(window.kind, WINDOW_UPDATE);
        assert_eq!(window.stream, 0);
        assert_eq!(window.increment(), CONNECTION_WINDOW_UPDATE, "the connection window update");
        peer.send_settings().await;
        let ack = peer.read_frame().await;
        assert_eq!((ack.kind, ack.flags & ACK, ack.stream), (SETTINGS, ACK, 0), "the peer's SETTINGS are acknowledged");
        drop(client);
        driver.await.expect("the idle session shuts down cleanly");
    }));
}

#[test]
fn headers_and_a_body_spanning_data_frames_are_delivered() {
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(async {
        let (client_io, peer_io) = duplex();
        let (mut client, connection) = h2_client::connect(client_io).await.expect("the session opens");
        let driver = executor.spawn(async move { connection.await });
        let mut peer = Peer::new(peer_io);
        peer.expect_preface().await;
        peer.send_settings().await;
        let request = async {
            let mut response = client.request(get("/body")).await.expect("the response head");
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers().get("content-type").expect("a content type"), "text/plain");
            let mut body = Vec::new();
            while let Some(chunk) = response.next_chunk().await {
                body.extend_from_slice(&chunk.expect("a body chunk"));
            }
            assert!(response.trailers().is_none());
            body
        };
        let origin = async {
            let stream = peer.expect_headers().await;
            assert_eq!(stream, 1);
            let mut headers = Vec::new();
            hpack_status_ok(&mut headers);
            hpack_literal(&mut headers, Some(31), b"content-type", b"text/plain");
            peer.send(HEADERS, END_HEADERS, stream, &headers).await;
            peer.send(DATA, 0, stream, b"delivered-").await;
            peer.send(DATA, 0, stream, b"in-two-").await;
            peer.send(DATA, END_STREAM, stream, b"frames").await;
        };
        let (body, ()) = smol::future::zip(request, origin).await;
        assert_eq!(body, b"delivered-in-two-frames");
        drop(client);
        let (result, frames) = smol::future::zip(driver, peer.drain_until_close()).await;
        result.expect("the session closes cleanly");
        assert!(frames.iter().all(|frame| frame.kind != RESET), "the completed stream is not reset");
    }));
}

#[test]
fn an_upload_obeys_peer_stream_and_connection_windows() {
    const STREAM_WINDOW: usize = 4_096;
    const CONNECTION_WINDOW: usize = 65_535;

    let body = include_bytes!("../data/wire/browser-h2-post.body").repeat(3_072);
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(async {
        let (client_io, peer_io) = duplex();
        let (client, connection) = h2_client::connect(client_io).await.expect("the session opens");
        let driver = executor.spawn(async move { connection.await });
        let mut peer = Peer::new(peer_io);
        peer.expect_preface().await;
        let mut settings = 4u16.to_be_bytes().to_vec();
        settings.extend_from_slice(&(STREAM_WINDOW as u32).to_be_bytes());
        peer.send(SETTINGS, 0, 0, &settings).await;
        while {
            let frame = peer.read_frame().await;
            frame.kind != SETTINGS || frame.flags & ACK == 0
        } {}

        let request = async {
            let request = Request::post("https://origin.test/upload")
                .version(http::Version::HTTP_2)
                .header("content-length", body.len())
                .body(body.clone().into()).expect("a valid upload");
            let mut response = client.request_with_body(request, h2_client::RequestPriority::Highest)
                .await.expect("the response follows the upload");
            assert_eq!(response.status(), 200);
            while let Some(chunk) = response.next_chunk().await {
                assert!(chunk.expect("the peer ends the response").is_empty());
            }
        };
        let origin = async {
            let head = peer.read_frame().await;
            assert_eq!((head.kind, head.stream, head.flags & END_STREAM), (HEADERS, 1, 0));
            let headers = h2::decode_headers(&head.payload, head.flags).expect("the request headers decode");
            assert!(headers.iter().any(|(name, value)| name == ":method" && value == "POST"));
            assert!(headers.iter().any(|(name, value)| name == "content-length" && value == &body.len().to_string()));
            let first = peer.read_frame().await;
            assert_eq!((first.kind, first.stream, first.flags), (DATA, 1, 0));
            assert_eq!(first.payload, body[..STREAM_WINDOW]);
            assert!(smol::future::poll_once(peer.read_frame_opt()).await.is_none(), "the stream window is exhausted");

            peer.send(WINDOW_UPDATE, 0, 1, &((body.len() - STREAM_WINDOW) as u32).to_be_bytes()).await;
            let mut received = first.payload;
            while received.len() < CONNECTION_WINDOW {
                let frame = peer.read_frame().await;
                assert_eq!((frame.kind, frame.stream, frame.flags), (DATA, 1, 0));
                assert!(frame.payload.len() <= MAX_FRAME);
                received.extend_from_slice(&frame.payload);
            }
            assert_eq!(received.len(), CONNECTION_WINDOW);
            assert!(smol::future::poll_once(peer.read_frame_opt()).await.is_none(), "the connection window is exhausted");

            peer.send(WINDOW_UPDATE, 0, 0, &((body.len() - CONNECTION_WINDOW) as u32).to_be_bytes()).await;
            loop {
                let frame = peer.read_frame().await;
                assert_eq!((frame.kind, frame.stream), (DATA, 1));
                assert!(frame.payload.len() <= MAX_FRAME);
                received.extend_from_slice(&frame.payload);
                if frame.flags & END_STREAM != 0 {
                    break;
                }
            }
            assert_eq!(received, body);
            peer.send_response(1, b"").await;
        };
        let exchange = smol::future::zip(request, origin);
        smol::future::or(async { exchange.await; }, async {
            smol::Timer::after(std::time::Duration::from_secs(5)).await;
            panic!("the controlled upload did not complete");
        }).await;
        drop(client);
        let (result, _) = smol::future::zip(driver, peer.drain_until_close()).await;
        result.expect("the session closes cleanly");
    }));
}

#[test]
fn a_streaming_upload_waits_for_capacity_and_finishes_on_data() {
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(async {
        let (client_io, peer_io) = duplex();
        let (client, connection) = h2_client::connect(client_io).await.expect("the session opens");
        let driver = executor.spawn(async move { connection.await });
        let mut peer = Peer::new(peer_io);
        peer.expect_preface().await;
        peer.send(SETTINGS, 0, 0, &[0, 4, 0, 0, 0, 0]).await;
        while {
            let frame = peer.read_frame().await;
            frame.kind != SETTINGS || frame.flags & ACK == 0
        } {}

        let first = b"first streamed bytes\n";
        let second = b"second streamed bytes";
        let (advanced, more_input) = smol::channel::bounded::<()>(1);
        let request = async {
            let request = Request::post("https://origin.test/upload").version(http::Version::HTTP_2).body(()).unwrap();
            let (pending, mut upload) = client.start_streaming_request(request, h2_client::RequestPriority::DEFAULT)
                .await.expect("the request stream opens");
            upload.send(first.as_slice().into()).await.expect("the first chunk is sent");
            more_input.recv().await.expect("the next source bytes become available");
            upload.send(second.as_slice().into()).await.expect("the second chunk is sent");
            upload.finish().expect("the request DATA ends");
            let mut response = pending.response().await.expect("the peer responds");
            assert_eq!(response.status(), 200);
            while let Some(chunk) = response.next_chunk().await {
                assert!(chunk.expect("the response ends").is_empty());
            }
        };
        let origin = async {
            let head = peer.read_frame().await;
            assert_eq!((head.kind, head.stream, head.flags & END_STREAM), (HEADERS, 1, 0));
            let headers = h2::decode_headers(&head.payload, head.flags).expect("the HEADERS block decodes");
            assert!(headers.iter().any(|(name, value)| name == ":method" && value == "POST"));
            assert!(headers.iter().all(|(name, _)| name != "content-length"));
            assert!(smol::future::poll_once(peer.read_frame_opt()).await.is_none());

            peer.send(WINDOW_UPDATE, 0, 1, &(first.len() as u32).to_be_bytes()).await;
            let frame = peer.read_frame().await;
            assert_eq!((frame.kind, frame.stream, frame.flags), (DATA, 1, 0));
            assert_eq!(frame.payload, first);
            assert!(smol::future::poll_once(peer.read_frame_opt()).await.is_none());

            advanced.send(()).await.expect("advance the producer");
            peer.send(WINDOW_UPDATE, 0, 1, &(second.len() as u32).to_be_bytes()).await;
            let frame = peer.read_frame().await;
            assert_eq!((frame.kind, frame.stream, frame.flags), (DATA, 1, 0));
            assert_eq!(frame.payload, second);
            let end = peer.read_frame().await;
            assert_eq!((end.kind, end.stream, end.flags), (DATA, 1, END_STREAM));
            assert!(end.payload.is_empty());
            peer.send_response(1, b"").await;
        };
        smol::future::or(async { smol::future::zip(request, origin).await; }, async {
            smol::Timer::after(std::time::Duration::from_secs(5)).await;
            panic!("the controlled streaming upload did not complete");
        }).await;
        drop(client);
        let (result, _) = smol::future::zip(driver, peer.drain_until_close()).await;
        result.expect("the session closes cleanly");
    }));
}

#[test]
fn trailers_after_the_body_are_surfaced() {
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(async {
        let (client_io, peer_io) = duplex();
        let (mut client, connection) = h2_client::connect(client_io).await.expect("the session opens");
        let driver = executor.spawn(async move { connection.await });
        let mut peer = Peer::new(peer_io);
        peer.expect_preface().await;
        peer.send_settings().await;
        let request = async {
            let mut response = client.request(get("/trailers")).await.expect("the response head");
            let mut body = Vec::new();
            while let Some(chunk) = response.next_chunk().await {
                body.extend_from_slice(&chunk.expect("a body chunk"));
            }
            let trailers = response.trailers().expect("trailers follow the body");
            (body, trailers.get("x-checksum").expect("the trailer").to_str().expect("ascii").to_owned())
        };
        let origin = async {
            let stream = peer.expect_headers().await;
            let mut headers = Vec::new();
            hpack_status_ok(&mut headers);
            peer.send(HEADERS, END_HEADERS, stream, &headers).await;
            peer.send(DATA, 0, stream, b"trailer-body").await;
            let mut trailers = Vec::new();
            hpack_literal(&mut trailers, None, b"x-checksum", b"9f2c");
            peer.send(HEADERS, END_HEADERS | END_STREAM, stream, &trailers).await;
        };
        let ((body, checksum), ()) = smol::future::zip(request, origin).await;
        assert_eq!(body, b"trailer-body");
        assert_eq!(checksum, "9f2c");
        drop(client);
        let (result, frames) = smol::future::zip(driver, peer.drain_until_close()).await;
        result.expect("the session closes cleanly");
        assert!(frames.iter().all(|frame| frame.kind != RESET));
    }));
}

#[test]
fn streams_opened_together_complete_in_the_peer_order() {
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(async {
        let (client_io, peer_io) = duplex();
        let (client, connection) = h2_client::connect(client_io).await.expect("the session opens");
        let driver = executor.spawn(async move { connection.await });
        let mut peer = Peer::new(peer_io);
        peer.expect_preface().await;
        peer.send_settings().await;
        let completed = Rc::new(RefCell::new(Vec::new()));
        let (second_done, second_done_rx) = smol::channel::bounded(1);
        let first_client = client.clone();
        let second_client = client.clone();
        let first_order = completed.clone();
        let first = async move {
            let mut client = first_client;
            let mut response = client.request(get("/first")).await.expect("the first response");
            let mut body = Vec::new();
            while let Some(chunk) = response.next_chunk().await {
                body.extend_from_slice(&chunk.expect("a chunk"));
            }
            first_order.borrow_mut().push(String::from_utf8(body).expect("ascii"));
            drop(client);
        };
        let second_order = completed.clone();
        let second = async move {
            let mut client = second_client;
            let mut response = client.request(get("/second")).await.expect("the second response");
            let mut body = Vec::new();
            while let Some(chunk) = response.next_chunk().await {
                body.extend_from_slice(&chunk.expect("a chunk"));
            }
            second_order.borrow_mut().push(String::from_utf8(body).expect("ascii"));
            drop(client);
            let _ = second_done.try_send(());
        };
        let origin = async {
            let first_stream = peer.expect_headers().await;
            let second_stream = peer.expect_headers().await;
            assert_eq!((first_stream, second_stream), (1, 3), "streams open in id order");
            peer.send_response(second_stream, b"body-second").await;
            let _ = second_done_rx.recv().await;
            peer.send_response(first_stream, b"body-first").await;
        };
        drop(client);
        let ((_, _), ()) = smol::future::zip(smol::future::zip(first, second), origin).await;
        assert_eq!(*completed.borrow(), vec!["body-second".to_owned(), "body-first".to_owned()], "completion follows the response order");
        let (result, frames) = smol::future::zip(driver, peer.drain_until_close()).await;
        result.expect("the session closes cleanly");
        assert!(frames.iter().all(|frame| frame.kind != RESET));
    }));
}

async fn send_flow_controlled(peer: &mut Peer, stream: u32, body: &[u8]) -> usize {
    let mut stream_window = i64::from(Profile::INITIAL_WINDOW_SIZE);
    let mut connection_window = i64::from(Profile::CONNECTION_WINDOW_SIZE);
    let mut sent = 0;
    let mut stream_updates = 0;
    while sent < body.len() {
        let size = min(MAX_FRAME, body.len() - sent);
        while stream_window < size as i64 || connection_window < size as i64 {
            let frame = peer.read_frame().await;
            assert_eq!(frame.kind, WINDOW_UPDATE, "the peer waits for a window update");
            let increment = i64::from(frame.increment());
            if frame.stream == 0 {
                connection_window += increment;
            } else {
                assert_eq!(frame.stream, stream);
                stream_window += increment;
                stream_updates += 1;
            }
        }
        let end = sent + size;
        let flags = if end == body.len() { END_STREAM } else { 0 };
        peer.send(DATA, flags, stream, &body[sent..end]).await;
        stream_window -= size as i64;
        connection_window -= size as i64;
        sent = end;
    }
    stream_updates
}

#[test]
fn a_body_beyond_the_stream_window_keeps_arriving_through_window_updates() {
    let body: Vec<u8> = (0..Profile::INITIAL_WINDOW_SIZE as usize + 262_144).map(|index| (index % 251) as u8).collect();
    let expected = body.clone();
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(async {
        let (client_io, peer_io) = duplex();
        let (mut client, connection) = h2_client::connect(client_io).await.expect("the session opens");
        let driver = executor.spawn(async move { connection.await });
        let mut peer = Peer::new(peer_io);
        peer.expect_preface().await;
        peer.send_settings().await;
        let request = async {
            let mut response = client.request(get("/large")).await.expect("the response head");
            let mut received = Vec::new();
            while let Some(chunk) = response.next_chunk().await {
                received.extend_from_slice(&chunk.expect("a chunk"));
            }
            received
        };
        let origin = async {
            let stream = peer.expect_headers().await;
            let mut headers = Vec::new();
            hpack_status_ok(&mut headers);
            peer.send(HEADERS, END_HEADERS, stream, &headers).await;
            send_flow_controlled(&mut peer, stream, &body).await
        };
        let (received, updates) = smol::future::zip(request, origin).await;
        assert_eq!(received.len(), expected.len());
        assert_eq!(received, expected, "the whole body crosses the stream window");
        assert!(updates > 0, "the client returned stream window capacity to the peer");
        drop(client);
        driver.await.expect("the session closes cleanly");
    }));
}

#[test]
fn a_peer_that_ignores_the_advertised_window_fails_the_connection() {
    let body: Vec<u8> = vec![7u8; Profile::INITIAL_WINDOW_SIZE as usize + 1_048_576];
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(async {
        let (client_io, peer_io) = duplex();
        let (mut client, connection) = h2_client::connect(client_io).await.expect("the session opens");
        let driver = executor.spawn(async move { connection.await });
        let mut peer = Peer::new(peer_io);
        peer.expect_preface().await;
        peer.send_settings().await;
        let request = async {
            let mut response = client.request(get("/burst")).await.expect("the response head");
            while let Some(chunk) = response.next_chunk().await {
                if let Err(error) = chunk {
                    return Some((error.kind(), error.reason()));
                }
            }
            None
        };
        let origin = async {
            let stream = peer.expect_headers().await;
            let mut headers = Vec::new();
            hpack_status_ok(&mut headers);
            peer.send(HEADERS, END_HEADERS, stream, &headers).await;
            let mut sent = 0;
            while sent < body.len() {
                let size = min(MAX_FRAME, body.len() - sent);
                let end = sent + size;
                let flags = if end == body.len() { END_STREAM } else { 0 };
                peer.send(DATA, flags, stream, &body[sent..end]).await;
                sent = end;
            }
        };
        let (failed, ()) = smol::future::zip(request, origin).await;
        assert_eq!(failed, Some((ErrorKind::Protocol, Some(3))), "the burst past the stream window fails with FLOW_CONTROL_ERROR");
        drop(client);
        let (_, frames) = smol::future::zip(driver, peer.drain_until_close()).await;
        assert!(
            frames.iter().any(|frame| frame.kind == RESET && frame.stream == 1 && frame.code() == 3),
            "the peer sees the stream reset with FLOW_CONTROL_ERROR"
        );
        assert!(frames.iter().filter(|frame| frame.kind == GOAWAY).all(|frame| frame.code() == 0), "the session then shuts down cleanly");
    }));
}

#[test]
fn a_peer_reset_is_a_typed_stream_error_and_other_streams_continue() {
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(async {
        let (client_io, peer_io) = duplex();
        let (client, connection) = h2_client::connect(client_io).await.expect("the session opens");
        let driver = executor.spawn(async move { connection.await });
        let mut peer = Peer::new(peer_io);
        peer.expect_preface().await;
        peer.send_settings().await;
        let first_client = client.clone();
        let first = async move {
            let mut client = first_client;
            match client.request(get("/reset")).await {
                Ok(_) => "delivered",
                Err(error) => match error.kind() {
                    ErrorKind::StreamReset if error.reason() == Some(7) => "reset",
                    _ => "unexpected",
                },
            }
        };
        let second_client = client.clone();
        let second = async move {
            let mut client = second_client;
            let mut response = client.request(get("/survivor")).await.expect("the other stream's response");
            let mut body = Vec::new();
            while let Some(chunk) = response.next_chunk().await {
                body.extend_from_slice(&chunk.expect("a chunk"));
            }
            body
        };
        let origin = async {
            let first_stream = peer.expect_headers().await;
            let second_stream = peer.expect_headers().await;
            peer.send(RESET, 0, first_stream, &7u32.to_be_bytes()).await;
            peer.send_response(second_stream, b"still-here").await;
        };
        drop(client);
        let ((first, second), ()) = smol::future::zip(smol::future::zip(first, second), origin).await;
        assert_eq!(first, "reset", "the peer's RST_STREAM is a typed stream reset");
        assert_eq!(second, b"still-here", "the other stream completes");
        let (result, frames) = smol::future::zip(driver, peer.drain_until_close()).await;
        result.expect("the session closes cleanly");
        assert!(frames.iter().filter(|frame| frame.kind == GOAWAY).all(|frame| frame.code() == 0), "a stream reset does not end the connection");
    }));
}

#[test]
fn goaway_refuses_new_streams_and_unprocessed_ones_while_processed_streams_finish() {
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(async {
        let (client_io, peer_io) = duplex();
        let (client, connection) = h2_client::connect(client_io).await.expect("the session opens");
        let driver = executor.spawn(async move { connection.await });
        let mut peer = Peer::new(peer_io);
        peer.expect_preface().await;
        peer.send_settings().await;
        let processed_client = client.clone();
        let processed = async move {
            let mut client = processed_client;
            let mut response = client.request(get("/processed")).await.expect("the processed stream");
            let mut body = Vec::new();
            while let Some(chunk) = response.next_chunk().await {
                body.extend_from_slice(&chunk.expect("a chunk"));
            }
            body
        };
        let unprocessed_client = client.clone();
        let unprocessed = async move {
            let mut client = unprocessed_client;
            match client.request(get("/unprocessed")).await {
                Ok(mut response) => {
                    while let Some(chunk) = response.next_chunk().await {
                        if chunk.is_err() {
                            return "failed";
                        }
                    }
                    "completed"
                }
                Err(error) => match error.kind() {
                    ErrorKind::GoAway | ErrorKind::Closed => "refused",
                    _ => "unexpected",
                },
            }
        };
        let origin = async {
            let processed_stream = peer.expect_headers().await;
            let unprocessed_stream = peer.expect_headers().await;
            let mut goaway = Vec::new();
            goaway.extend_from_slice(&processed_stream.to_be_bytes());
            goaway.extend_from_slice(&0u32.to_be_bytes());
            peer.send(GOAWAY, 0, 0, &goaway).await;
            peer.send_response(processed_stream, b"processed-body").await;
            unprocessed_stream
        };
        let ((processed, unprocessed), unprocessed_stream) = smol::future::zip(smol::future::zip(processed, unprocessed), origin).await;
        assert_eq!(processed, b"processed-body", "the stream at or below the last id finishes");
        assert_eq!(unprocessed, "refused", "the unprocessed stream fails");
        assert_eq!(unprocessed_stream, 3);
        let mut newcomer = client.clone();
        let error = newcomer.request(get("/after-goaway")).await.expect_err("a stream after GOAWAY is refused");
        assert!(matches!(error.kind(), ErrorKind::GoAway | ErrorKind::Closed), "{error:?}");
        drop(newcomer);
        drop(client);
        let (_, frames) = smol::future::zip(driver, peer.drain_until_close()).await;
        assert!(frames.iter().all(|frame| frame.kind != HEADERS), "no new stream opens after GOAWAY");
    }));
}

#[test]
fn dropping_a_response_mid_body_resets_only_that_stream() {
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(async {
        let (client_io, peer_io) = duplex();
        let (mut client, connection) = h2_client::connect(client_io).await.expect("the session opens");
        let driver = executor.spawn(async move { connection.await });
        let mut peer = Peer::new(peer_io);
        peer.expect_preface().await;
        peer.send_settings().await;
        let request = async {
            let mut response = client.request(get("/cancel")).await.expect("the response head");
            let first = response.next_chunk().await.expect("the first chunk").expect("a chunk");
            assert_eq!(&first[..], b"partial");
            drop(response);
        };
        let origin = async {
            let stream = peer.expect_headers().await;
            let mut headers = Vec::new();
            hpack_status_ok(&mut headers);
            peer.send(HEADERS, END_HEADERS, stream, &headers).await;
            peer.send(DATA, 0, stream, b"partial").await;
            let frame = peer.read_frame().await;
            assert_eq!((frame.kind, frame.stream, frame.code()), (RESET, stream, 8), "the dropped response resets its stream with CANCEL");
        };
        smol::future::zip(request, origin).await;
        drop(client);
        driver.await.expect("the session closes cleanly");
    }));
}
