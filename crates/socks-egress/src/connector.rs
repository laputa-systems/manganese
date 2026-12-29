use std::fmt;
use std::future::{Future, poll_fn};
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use async_io::Async;
use futures_io::{AsyncRead, AsyncWrite};
use h12tiny_core::runtime::AsyncIoTimer;
use hyper::rt::{Sleep, Timer};

use crate::destination::Destination;
use crate::error::ConnectError;
use crate::handshake;

/// The relay every appliance browser egresses through, as its launch contract
/// `--proxy-server=socks5://127.0.0.1:1080` names it.
pub const APPLIANCE_RELAY: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 1080));

/// How long the TCP connection to the relay may take, Chromium's
/// `TcpConnectJob::ConnectionTimeout`.
pub const RELAY_CONNECT_TIMEOUT: Duration = Duration::from_secs(240);

/// How long the SOCKS5 handshake may take once the relay accepted the TCP
/// connection, Chromium's `kSOCKSConnectJobTimeout`.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// Opens the byte stream to the relay.
///
/// The connector asks for exactly one stream per attempt and never asks for
/// any address but its relay's.
pub trait RelayDialer {
    type Stream: AsyncRead + AsyncWrite + Unpin;
    type Connect: Future<Output = io::Result<Self::Stream>>;

    fn connect(&self, relay: SocketAddr) -> Self::Connect;
}

/// A TCP connection to the relay through Smolith's reactor.
#[derive(Clone, Copy, Debug, Default)]
pub struct TcpRelay;

impl RelayDialer for TcpRelay {
    type Stream = Async<TcpStream>;
    type Connect = Pin<Box<dyn Future<Output = io::Result<Async<TcpStream>>> + Send>>;

    fn connect(&self, relay: SocketAddr) -> Self::Connect {
        Box::pin(Async::<TcpStream>::connect(relay))
    }
}

/// A stream the relay has connected to a destination. Bytes read are the
/// destination's and bytes written reach it.
#[derive(Debug)]
pub struct Tunnel<S> {
    stream: S,
}

impl<S> Tunnel<S> {
    pub fn get_ref(&self) -> &S {
        &self.stream
    }

    /// Transfer the connected stream to a worker after the complete SOCKS reply.
    pub fn into_inner(self) -> S {
        self.stream
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Tunnel<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Tunnel<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_close(cx)
    }
}

/// Establishes SOCKS5 CONNECT tunnels through one relay, as Chromium's
/// `SOCKSConnectJob` does for a `socks5://` proxy.
#[derive(Clone)]
pub struct SocksConnector<D> {
    relay: SocketAddr,
    dialer: D,
    timer: Arc<dyn Timer + Send + Sync>,
}

impl<D> fmt::Debug for SocksConnector<D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SocksConnector").field("relay", &self.relay).finish_non_exhaustive()
    }
}

impl SocksConnector<TcpRelay> {
    /// The appliance's egress: TCP to [`APPLIANCE_RELAY`] with real timers.
    pub fn appliance() -> Self {
        SocksConnector::new(APPLIANCE_RELAY, TcpRelay, Arc::new(AsyncIoTimer))
    }
}

impl<D: RelayDialer> SocksConnector<D> {
    /// A connector for `relay`. `timer` runs the relay-connect and handshake
    /// deadlines.
    pub fn new(relay: SocketAddr, dialer: D, timer: Arc<dyn Timer + Send + Sync>) -> Self {
        SocksConnector { relay, dialer, timer }
    }

    /// Opens a tunnel to `destination` through the relay.
    ///
    /// The relay receives a greeting offering only "no authentication" and a
    /// CONNECT whose address is always the destination host as a domain name,
    /// IP literals included, so the relay's host resolves every name. Each read
    /// asks for no more than the relay still owes, so no destination byte is
    /// consumed, and the address the relay reports binding is ignored.
    ///
    /// Dropping the returned future at any point closes the relay connection.
    ///
    /// # Errors
    ///
    /// Any failure ends the attempt; there is no retry and no direct path.
    /// See [`ConnectError`] for the cases and [`ConnectError::net_error`] for
    /// the net error each one reports.
    pub async fn connect(&self, destination: &Destination) -> Result<Tunnel<D::Stream>, ConnectError> {
        let mut stream = match within(self.dialer.connect(self.relay), self.timer.sleep(RELAY_CONNECT_TIMEOUT)).await {
            Some(Ok(stream)) => stream,
            Some(Err(error)) => return Err(ConnectError::RelayConnect(error)),
            None => return Err(ConnectError::RelayConnectTimedOut),
        };
        match within(handshake::negotiate(&mut stream, destination), self.timer.sleep(HANDSHAKE_TIMEOUT)).await {
            Some(Ok(())) => Ok(Tunnel { stream }),
            Some(Err(error)) => Err(error),
            None => Err(ConnectError::HandshakeTimedOut),
        }
    }

    pub(crate) fn timer(&self) -> &Arc<dyn Timer + Send + Sync> {
        &self.timer
    }
}

pub(crate) async fn within<F: Future>(future: F, deadline: Pin<Box<dyn Sleep>>) -> Option<F::Output> {
    let mut future = pin!(future);
    let mut deadline = deadline;
    poll_fn(|cx| {
        if let Poll::Ready(output) = future.as_mut().poll(cx) {
            return Poll::Ready(Some(output));
        }
        match deadline.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}
