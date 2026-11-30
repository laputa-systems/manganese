use std::cell::RefCell;
use std::future::Future;
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use futures_io::{AsyncRead, AsyncWrite};
use hyper::rt::{Sleep, Timer};
use socks_egress::{APPLIANCE_RELAY, ConnectError, Destination, NetError, RelayDialer, SocksConnector, Tunnel};

const MAX_SEGMENT: usize = 16384;
const TUNNEL_READ_SIZE: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RelayConnect {
    Accept,
    Refuse,
    Hang,
}

#[derive(Clone, Copy)]
enum WriteStep {
    Accept(usize),
    Hang,
    Reset,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Close,
    Reset,
    Hang,
}

struct Record {
    url: Vec<u8>,
    connect: RelayConnect,
    writes: Vec<WriteStep>,
    segments: Vec<Vec<u8>>,
    end: End,
    tunnel_data: Vec<u8>,
    elapse: Duration,
    cancel: bool,
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, size: usize) -> Option<&'a [u8]> {
        if self.0.len() < size {
            return None;
        }
        let (head, rest) = self.0.split_at(size);
        self.0 = rest;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|bytes| bytes[0])
    }
    fn u16(&mut self) -> Option<usize> {
        self.take(2).map(|bytes| usize::from(u16::from_be_bytes([bytes[0], bytes[1]])))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|bytes| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
    fn short(&mut self) -> Option<Vec<u8>> {
        let size = self.u16()?;
        self.take(size).map(<[u8]>::to_vec)
    }
}

fn decode(input: &[u8]) -> Option<Record> {
    let mut cursor = Cursor(input);
    if cursor.u8()? != 1 {
        return None;
    }
    let url = cursor.short()?;
    let connect = match cursor.u8()? {
        0 => RelayConnect::Accept,
        1 => RelayConnect::Refuse,
        2 => RelayConnect::Hang,
        _ => return None,
    };
    let count = cursor.u16()?;
    let mut writes = Vec::with_capacity(count);
    for _ in 0..count {
        let kind = cursor.u8()?;
        let limit = cursor.u16()?;
        writes.push(match (kind, limit) {
            (0, 0) => return None,
            (0, limit) => WriteStep::Accept(limit),
            (1, 0) => WriteStep::Hang,
            (2, 0) => WriteStep::Reset,
            _ => return None,
        });
    }
    let count = cursor.u16()?;
    let mut segments = Vec::with_capacity(count);
    for _ in 0..count {
        let size = cursor.u32()? as usize;
        let segment = cursor.take(size)?;
        if segment.is_empty() || segment.len() > MAX_SEGMENT {
            return None;
        }
        segments.push(segment.to_vec());
    }
    let end = match cursor.u8()? {
        0 => End::Close,
        1 => End::Reset,
        2 => End::Hang,
        _ => return None,
    };
    let tunnel_data = cursor.short()?;
    let elapse = Duration::from_millis(u64::from(cursor.u32()?));
    let cancel = match cursor.u8()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    if !cursor.0.is_empty() {
        return None;
    }
    Some(Record { url, connect, writes, segments, end, tunnel_data, elapse, cancel })
}

fn http_destination(url: &[u8]) -> Option<Destination> {
    let rest = std::str::from_utf8(url).ok()?.strip_prefix("http://")?;
    let authority = &rest[..rest.find('/')?];
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, host_port)| host_port);
    let (host, port) = match host_port.strip_prefix('[') {
        Some(bracketed) => {
            let (host, after) = bracketed.split_once(']')?;
            (host, after.strip_prefix(':'))
        }
        None => match host_port.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (host_port, None),
        },
    };
    let port = match port {
        Some(port) => port.parse().ok()?,
        None => 80,
    };
    Destination::new(host, port).ok()
}

#[derive(Clone, Copy)]
enum ConnectState {
    Accepted,
    Refused,
    Pending,
}

struct Connection {
    address: SocketAddr,
    state: ConnectState,
    sent: Vec<u8>,
    closed: bool,
}

struct Relay {
    writes: Vec<WriteStep>,
    segments: Vec<Vec<u8>>,
    end: End,
    segment: usize,
    offset: usize,
    write: usize,
}

impl Relay {
    fn read(&mut self, into: &mut [u8]) -> Poll<io::Result<usize>> {
        if let Some(segment) = self.segments.get(self.segment) {
            let size = into.len().min(segment.len() - self.offset);
            into[..size].copy_from_slice(&segment[self.offset..self.offset + size]);
            self.offset += size;
            if self.offset == segment.len() {
                self.segment += 1;
                self.offset = 0;
            }
            return Poll::Ready(Ok(size));
        }
        match self.end {
            End::Close => Poll::Ready(Ok(0)),
            End::Reset => Poll::Ready(Err(io::ErrorKind::ConnectionReset.into())),
            End::Hang => Poll::Pending,
        }
    }

    fn write(&mut self, data: &[u8], sent: &mut Vec<u8>) -> Poll<io::Result<usize>> {
        let accepted = match self.writes.get(self.write) {
            None => data.len(),
            Some(WriteStep::Hang) => return Poll::Pending,
            Some(WriteStep::Reset) => {
                self.write += 1;
                return Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()));
            }
            Some(WriteStep::Accept(limit)) => {
                self.write += 1;
                data.len().min(*limit)
            }
        };
        sent.extend_from_slice(&data[..accepted]);
        Poll::Ready(Ok(accepted))
    }
}

struct ScriptedStream {
    relay: Rc<RefCell<Relay>>,
    connection: Rc<RefCell<Connection>>,
}

impl Drop for ScriptedStream {
    fn drop(&mut self) {
        self.connection.borrow_mut().closed = true;
    }
}

impl AsyncRead for ScriptedStream {
    fn poll_read(self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
        self.relay.borrow_mut().read(buf)
    }
}

impl AsyncWrite for ScriptedStream {
    fn poll_write(self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        self.relay.borrow_mut().write(buf, &mut self.connection.borrow_mut().sent)
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.connection.borrow_mut().closed = true;
        Poll::Ready(Ok(()))
    }
}

struct ScriptedConnect {
    outcome: RelayConnect,
    relay: Rc<RefCell<Relay>>,
    connection: Option<Rc<RefCell<Connection>>>,
}

impl Future for ScriptedConnect {
    type Output = io::Result<ScriptedStream>;

    fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        match this.outcome {
            RelayConnect::Hang => Poll::Pending,
            RelayConnect::Refuse => {
                let connection = this.connection.take().expect("a refused connect completes once");
                let mut connection = connection.borrow_mut();
                connection.state = ConnectState::Refused;
                connection.closed = true;
                Poll::Ready(Err(io::ErrorKind::ConnectionRefused.into()))
            }
            RelayConnect::Accept => {
                let connection = this.connection.take().expect("an accepted connect completes once");
                connection.borrow_mut().state = ConnectState::Accepted;
                Poll::Ready(Ok(ScriptedStream { relay: this.relay.clone(), connection }))
            }
        }
    }
}

impl Drop for ScriptedConnect {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            connection.borrow_mut().closed = true;
        }
    }
}

struct ScriptedDialer {
    outcome: RelayConnect,
    relay: Rc<RefCell<Relay>>,
    connections: Rc<RefCell<Vec<Rc<RefCell<Connection>>>>>,
}

impl RelayDialer for ScriptedDialer {
    type Stream = ScriptedStream;
    type Connect = ScriptedConnect;

    fn connect(&self, relay: SocketAddr) -> ScriptedConnect {
        let connection = Rc::new(RefCell::new(Connection { address: relay, state: ConnectState::Pending, sent: Vec::new(), closed: false }));
        self.connections.borrow_mut().push(connection.clone());
        ScriptedConnect { outcome: self.outcome, relay: self.relay.clone(), connection: Some(connection) }
    }
}

struct Clock {
    now: Duration,
    sleepers: Vec<Waker>,
}

#[derive(Clone)]
struct MockTime {
    base: Instant,
    clock: Arc<Mutex<Clock>>,
}

impl MockTime {
    fn new() -> Self {
        MockTime { base: Instant::now(), clock: Arc::new(Mutex::new(Clock { now: Duration::ZERO, sleepers: Vec::new() })) }
    }

    fn fast_forward(&self, by: Duration) {
        let sleepers = {
            let mut clock = self.clock.lock().expect("the mock clock lock");
            clock.now += by;
            std::mem::take(&mut clock.sleepers)
        };
        for sleeper in sleepers {
            sleeper.wake();
        }
    }
}

struct MockSleep {
    deadline: Duration,
    clock: Arc<Mutex<Clock>>,
}

impl Future for MockSleep {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut clock = self.clock.lock().expect("the mock clock lock");
        if clock.now >= self.deadline {
            return Poll::Ready(());
        }
        clock.sleepers.push(cx.waker().clone());
        Poll::Pending
    }
}

impl Sleep for MockSleep {}

impl Timer for MockTime {
    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Sleep>> {
        let now = self.clock.lock().expect("the mock clock lock").now;
        Box::pin(MockSleep { deadline: now + duration, clock: self.clock.clone() })
    }

    fn sleep_until(&self, deadline: Instant) -> Pin<Box<dyn Sleep>> {
        Box::pin(MockSleep { deadline: deadline.saturating_duration_since(self.base), clock: self.clock.clone() })
    }

    fn now(&self) -> Instant {
        self.base + self.clock.lock().expect("the mock clock lock").now
    }
}

fn line(out: &mut Vec<u8>, parts: &[&[u8]]) {
    for part in parts {
        out.extend_from_slice(part);
    }
    out.push(b'\n');
}

fn io_name(error: &io::Error) -> &'static str {
    NetError::from_io(error).name()
}

fn write_tunnel(tunnel: &mut Tunnel<ScriptedStream>, data: &[u8]) -> &'static str {
    let mut cx = Context::from_waker(Waker::noop());
    let mut offset = 0;
    while offset < data.len() {
        match Pin::new(&mut *tunnel).poll_write(&mut cx, &data[offset..]) {
            Poll::Ready(Ok(written)) => offset += written,
            Poll::Ready(Err(error)) => return io_name(&error),
            Poll::Pending => return "ERR_IO_PENDING",
        }
    }
    "OK"
}

fn read_tunnel(tunnel: &mut Tunnel<ScriptedStream>, into: &mut Vec<u8>) -> &'static str {
    let mut cx = Context::from_waker(Waker::noop());
    let mut buffer = [0; TUNNEL_READ_SIZE];
    loop {
        match Pin::new(&mut *tunnel).poll_read(&mut cx, &mut buffer) {
            Poll::Ready(Ok(0)) => return "EOF",
            Poll::Ready(Ok(read)) => into.extend_from_slice(&buffer[..read]),
            Poll::Ready(Err(error)) => return io_name(&error),
            Poll::Pending => return "ERR_IO_PENDING",
        }
    }
}

type PendingConnect = Pin<Box<dyn Future<Output = Result<Tunnel<ScriptedStream>, ConnectError>>>>;

fn execute(input: &[u8]) -> Vec<u8> {
    let Some(record) = decode(input) else { return b"invalid record\n".to_vec() };
    let Some(destination) = http_destination(&record.url) else { return b"invalid url\n".to_vec() };
    let relay = Rc::new(RefCell::new(Relay { writes: record.writes, segments: record.segments, end: record.end, segment: 0, offset: 0, write: 0 }));
    let connections: Rc<RefCell<Vec<Rc<RefCell<Connection>>>>> = Rc::default();
    let time = MockTime::new();
    let dialer = ScriptedDialer { outcome: record.connect, relay, connections: connections.clone() };
    let connector = SocksConnector::new(APPLIANCE_RELAY, dialer, Arc::new(time.clone()));

    let mut connect: Option<PendingConnect> = Some(Box::pin(async move { connector.connect(&destination).await }));
    let mut cx = Context::from_waker(Waker::noop());
    let mut poll_connect = |connect: &mut Option<PendingConnect>| {
        let pending = connect.as_mut()?;
        match pending.as_mut().poll(&mut cx) {
            Poll::Ready(result) => {
                *connect = None;
                Some(result)
            }
            Poll::Pending => None,
        }
    };
    let mut outcome = poll_connect(&mut connect);
    if outcome.is_none() && !record.elapse.is_zero() {
        time.fast_forward(record.elapse);
        outcome = poll_connect(&mut connect);
    }

    let mut tunnel_write = "-";
    let mut tunnel_end = "-";
    let mut tunnel_bytes = Vec::new();
    let result = match &outcome {
        None => "ERR_IO_PENDING",
        Some(Ok(_)) => "OK",
        Some(Err(error)) => error.net_error().name(),
    };
    let mut tunnel = match outcome {
        Some(Ok(tunnel)) => Some(tunnel),
        _ => None,
    };
    if let Some(tunnel) = tunnel.as_mut() {
        tunnel_write = write_tunnel(tunnel, &record.tunnel_data);
        if tunnel_write == "OK" {
            tunnel_end = read_tunnel(tunnel, &mut tunnel_bytes);
        }
    }
    if record.cancel {
        connect = None;
        tunnel = None;
    }

    let mut out = Vec::new();
    line(&mut out, &[b"result ", result.as_bytes()]);
    line(&mut out, &[b"tunnel-write ", tunnel_write.as_bytes()]);
    line(&mut out, &[format!("tunnel {}", tunnel_bytes.len()).as_bytes()]);
    line(&mut out, &[&tunnel_bytes]);
    line(&mut out, &[b"tunnel-end ", tunnel_end.as_bytes()]);
    for connection in connections.borrow().iter() {
        let connection = connection.borrow();
        let state = match connection.state {
            ConnectState::Accepted => "accepted",
            ConnectState::Refused => "refused",
            ConnectState::Pending => "pending",
        };
        let liveness = if connection.closed { "closed" } else { "live" };
        line(&mut out, &[format!("connection {} {state} {liveness}", connection.address).as_bytes()]);
        line(&mut out, &[format!("sent {}", connection.sent.len()).as_bytes()]);
        line(&mut out, &[&connection.sent]);
    }
    drop(tunnel);
    drop(connect);
    out
}

fn read_exact(input: &mut impl Read, size: usize) -> io::Result<Option<Vec<u8>>> {
    let mut buf = vec![0; size];
    let mut filled = 0;
    while filled < size {
        match input.read(&mut buf[filled..])? {
            0 if filled == 0 => return Ok(None),
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            n => filled += n,
        }
    }
    Ok(Some(buf))
}

fn main() -> io::Result<()> {
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    if read_exact(&mut stdin, 4)?.as_deref() != Some(b"MGB1") {
        return Err(io::Error::other("missing MGB1 preamble"));
    }
    stdout.write_all(b"MGB1")?;
    stdout.flush()?;
    while let Some(length) = read_exact(&mut stdin, 4)? {
        let length = u32::from_be_bytes([length[0], length[1], length[2], length[3]]) as usize;
        let input = read_exact(&mut stdin, length)?.ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        let output = execute(&input);
        stdout.write_all(&(output.len() as u32).to_be_bytes())?;
        stdout.write_all(&output)?;
        stdout.flush()?;
    }
    Ok(())
}
