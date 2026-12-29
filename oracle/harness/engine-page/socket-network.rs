//! One connected stream per worker. Only the browser selects the destination.
use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, TcpStream};
use std::num::NonZeroU64;
use std::os::fd::AsFd;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use smol::{Async, Timer};
use url_parser::{Host, Position};
use web_protocol::{FromPage, MAX_PACKET, MAX_SOCKET_MESSAGE, SocketAction, SocketClose, SocketEvent, ToPage};
use websocket::{LiveChannel, Message};

use crate::child::{self, Role, Worker};
use crate::packet;
use super::{Document, policy, wire};

const HANDSHAKE: Duration = Duration::from_secs(10);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PENDING: usize = 16;
pub(crate) const MAX_ACTIONS: usize = MAX_PENDING + 1;

fn invalid() -> io::Error { io::ErrorKind::InvalidData.into() }

// The worker channel has one connection for its entire life. Page IDs and
// serials stay in the browser and never come back from the network process.
const STREAM: NonZeroU64 = NonZeroU64::MIN;

fn read(socket: &impl AsFd, packet: &mut [u8; MAX_PACKET]) -> io::Result<usize> {
    let (size, attachment) = packet::receive(socket, packet)?;
    if attachment.is_some() { return Err(invalid()); }
    Ok(size)
}

fn send_action(socket: &impl AsFd, action: SocketAction) -> io::Result<()> {
    let command = FromPage::Socket { id: STREAM, serial: STREAM, action };
    packet::send(socket, &command.encode().map_err(|_| invalid())?, None, None)
}

fn read_action(socket: &impl AsFd) -> io::Result<SocketAction> {
    let mut packet = [0; MAX_PACKET];
    let n = read(socket, &mut packet)?;
    match FromPage::decode(&packet[..n]) {
        Ok(FromPage::Socket { id: STREAM, serial: STREAM, action }) => Ok(action),
        _ => Err(invalid()),
    }
}

fn read_event(socket: &impl AsFd) -> io::Result<SocketEvent> {
    let mut packet = [0; MAX_PACKET];
    let n = read(socket, &mut packet)?;
    match ToPage::decode(&packet[..n]) {
        Ok(ToPage::Socket { id: STREAM, serial: STREAM, event }) => Ok(event),
        _ => Err(invalid()),
    }
}

async fn open(document: Document, reference: String) -> io::Result<Async<Worker>> {
    let url = document.url.join(&reference).map_err(|_| invalid())?;
    let parsed = policy(&url, Some(&document.url))?;
    if url.scheme() != "http" || url.fragment().is_some() || url[Position::BeforePath..] != reference {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let address = match url.host() {
        Some(Host::Ipv4(ip)) if ip.is_loopback() => IpAddr::V4(ip),
        Some(Host::Ipv6(ip)) if ip.is_loopback() => IpAddr::V6(ip),
        Some(Host::Domain("localhost")) => IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        _ => return Err(io::ErrorKind::PermissionDenied.into()),
    };
    let socket = super::dial(&parsed, async {
        Async::<TcpStream>::connect(std::net::SocketAddr::new(address, parsed.destination().port())).await?.into_inner()
    }).await?;
    let worker = Async::new(Worker::spawn(Role::Socket(socket))?)?;
    let cookie = document.session.header(&url)?;
    wire::open_socket(worker.get_ref(), url.as_str(), &cookie, &document.agent)?;
    if worker.read_with(|fd| read_event(fd)).await? != SocketEvent::Opened { return Err(invalid()); }
    Ok(worker)
}

type Opening = Pin<Box<dyn Future<Output = io::Result<Async<Worker>>>>>;

enum Connection {
    Opening(Opening),
    Active {
        worker: Async<Worker>,
        pending: VecDeque<u32>,
        closing: Option<Timer>,
    },
    Failed,
}

impl Connection {
    fn send(&mut self, action: SocketAction) -> io::Result<()> {
        let Self::Active { worker, pending, closing } = self else {
            if matches!(self, Self::Failed) { return Ok(()); }
            return Err(invalid());
        };
        if closing.is_some() { return Err(invalid()); }
        let size = match &action {
            SocketAction::Text(data) => Some(data.len()),
            SocketAction::Binary(data) => Some(data.len()),
            SocketAction::Close(_) => None,
            _ => return Err(invalid()),
        };
        if let Some(size) = size {
            if pending.len() >= MAX_PENDING { return Err(invalid()); }
            pending.push_back(size as u32);
        } else {
            *closing = Some(Timer::after(CLOSE_TIMEOUT));
        }
        if send_action(worker.get_ref(), action).is_err() { *self = Self::Failed; }
        Ok(())
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<SocketEvent> {
        match self {
            Self::Opening(opening) => {
                let Ok(worker) = ready!(opening.as_mut().poll(cx)) else { return Poll::Ready(SocketEvent::Failed); };
                *self = Self::Active { worker, pending: VecDeque::new(), closing: None };
                Poll::Ready(SocketEvent::Opened)
            }
            Self::Active { worker, pending, closing } => {
                if let Some(deadline) = closing && Pin::new(deadline).poll(cx).is_ready() {
                    return Poll::Ready(SocketEvent::Failed);
                }
                let event = loop {
                    match read_event(worker.get_ref()) {
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            if ready!(worker.poll_readable(cx)).is_err() { return Poll::Ready(SocketEvent::Failed); }
                        }
                        Ok(event) => break event,
                        Err(_) => return Poll::Ready(SocketEvent::Failed),
                    }
                };
                match event {
                    SocketEvent::Opened => return Poll::Ready(SocketEvent::Failed),
                    SocketEvent::Sent(count) if pending.pop_front() != Some(count) => return Poll::Ready(SocketEvent::Failed),
                    _ => {}
                }
                Poll::Ready(event)
            }
            Self::Failed => Poll::Ready(SocketEvent::Failed),
        }
    }
}

#[derive(Default)]
pub(crate) struct PageSocket {
    last: u64,
    current: Option<Connection>,
}

impl PageSocket {
    pub(crate) fn submit(&mut self, document: Option<&Document>, serial: NonZeroU64, action: SocketAction) -> io::Result<()> {
        if let SocketAction::Open(reference) = action {
            if self.current.is_some() || serial.get() <= self.last { return Err(invalid()); }
            self.last = serial.get();
            let document = document.cloned();
            self.current = Some(Connection::Opening(Box::pin(async move {
                let document = document.ok_or(io::ErrorKind::PermissionDenied)?;
                smol::future::or(open(document, reference), async {
                    Timer::after(HANDSHAKE).await;
                    Err(io::ErrorKind::TimedOut.into())
                }).await
            })));
            return Ok(());
        }
        if self.last != serial.get() { return Err(invalid()); }
        let current = self.current.as_mut().ok_or_else(invalid)?;
        if action == SocketAction::Abort {
            self.current = None;
            return Ok(());
        }
        current.send(action)
    }

    pub(crate) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<(NonZeroU64, SocketEvent)> {
        let Some(connection) = self.current.as_mut() else { return Poll::Pending; };
        let event = ready!(connection.poll(cx));
        if matches!(event, SocketEvent::Failed | SocketEvent::Closed(_)) { self.current = None; }
        let serial = NonZeroU64::new(self.last).expect("an active socket has a serial");
        Poll::Ready((serial, event))
    }
}

async fn notify(socket: &Async<io::Stdin>, event: SocketEvent) -> io::Result<()> {
    let message = ToPage::Socket { id: STREAM, serial: STREAM, event };
    let data = message.encode().map_err(|_| invalid())?;
    socket.write_with(|fd| packet::send(fd, &data, None, None)).await
}

enum Input {
    Command(SocketAction),
    Message(Message),
}

async fn exchange(socket: &Async<io::Stdin>, mut channel: LiveChannel<Async<TcpStream>>) -> io::Result<()> {
    notify(socket, SocketEvent::Opened).await?;
    loop {
        let input = smol::future::or(
            async { socket.read_with(|fd| read_action(fd)).await.map(Input::Command) },
            async { channel.receive().await.map(Input::Message).map_err(io::Error::other) },
        ).await?;
        let event = match input {
            Input::Command(SocketAction::Text(text)) => {
                channel.send_text(&text).await.map_err(io::Error::other)?;
                SocketEvent::Sent(text.len() as u32)
            }
            Input::Command(SocketAction::Binary(data)) => {
                channel.send_binary(&data).await.map_err(io::Error::other)?;
                SocketEvent::Sent(data.len() as u32)
            }
            Input::Command(SocketAction::Close(close)) => {
                match close {
                    Some(info) => channel.close(info.code, &info.reason).await,
                    None => channel.close_without_status().await,
                }.map_err(io::Error::other)?;
                continue;
            }
            Input::Command(SocketAction::Open(_) | SocketAction::Abort) => return Err(invalid()),
            Input::Message(Message::Text(text)) => SocketEvent::Text(text),
            Input::Message(Message::Binary(data)) => SocketEvent::Binary(data),
            Input::Message(Message::Close(bytes)) => {
                let close = if bytes.is_empty() {
                    None
                } else {
                    let (code, reason) = bytes.split_first_chunk().ok_or_else(invalid)?;
                    Some(SocketClose {
                        code: u16::from_be_bytes(*code),
                        reason: str::from_utf8(reason).map_err(|_| invalid())?.into(),
                    })
                };
                return notify(socket, SocketEvent::Closed(close)).await;
            }
        };
        notify(socket, event).await?;
    }
}

pub(crate) fn run() -> io::Result<()> {
    let stream = TcpStream::from(rustix::io::dup(io::stdout())?);
    if !stream.peer_addr()?.ip().is_loopback() { return Err(io::ErrorKind::PermissionDenied.into()); }
    smol::initialize_reactor_without_timerfd()?;
    let stream = Async::new(stream)?;
    let socket = Async::new(child::channel()?)?;
    child::restrict(sandbox::native_network_filter(), 24, wire::MAX_REPLY as u64)?;
    smol::block_on(async {
        let request = socket.read_with(|fd| wire::socket_request(fd)).await?;
        let (channel, _) = websocket::upgrade(stream, &request, MAX_SOCKET_MESSAGE).await.map_err(io::Error::other)?;
        exchange(&socket, channel).await
    })
}
