use std::fmt;
use std::io;

/// The Chromium net errors a SOCKS egress attempt can end with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NetError {
    Failed = -2,
    TimedOut = -7,
    SocketNotConnected = -15,
    ConnectionReset = -101,
    ConnectionRefused = -102,
    ConnectionAborted = -103,
    InternetDisconnected = -106,
    AddressUnreachable = -109,
    SocksConnectionFailed = -120,
    ProxyConnectionFailed = -130,
}

const ENETRESET: i32 = 102;
const EHOSTDOWN: i32 = 112;
const EAFNOSUPPORT: i32 = 97;

impl NetError {
    pub fn code(self) -> i32 {
        self as i32
    }

    pub fn name(self) -> &'static str {
        match self {
            NetError::Failed => "ERR_FAILED",
            NetError::TimedOut => "ERR_TIMED_OUT",
            NetError::SocketNotConnected => "ERR_SOCKET_NOT_CONNECTED",
            NetError::ConnectionReset => "ERR_CONNECTION_RESET",
            NetError::ConnectionRefused => "ERR_CONNECTION_REFUSED",
            NetError::ConnectionAborted => "ERR_CONNECTION_ABORTED",
            NetError::InternetDisconnected => "ERR_INTERNET_DISCONNECTED",
            NetError::AddressUnreachable => "ERR_ADDRESS_UNREACHABLE",
            NetError::SocksConnectionFailed => "ERR_SOCKS_CONNECTION_FAILED",
            NetError::ProxyConnectionFailed => "ERR_PROXY_CONNECTION_FAILED",
        }
    }

    /// Chromium's `MapSystemError` for the socket errors a stream read or
    /// write can report on Linux.
    pub fn from_io(error: &io::Error) -> Self {
        match error.raw_os_error() {
            Some(ENETRESET) => return NetError::ConnectionReset,
            Some(EHOSTDOWN | EAFNOSUPPORT) => return NetError::AddressUnreachable,
            _ => {}
        }
        match error.kind() {
            io::ErrorKind::NetworkDown => NetError::InternetDisconnected,
            io::ErrorKind::TimedOut => NetError::TimedOut,
            io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe => NetError::ConnectionReset,
            io::ErrorKind::ConnectionAborted => NetError::ConnectionAborted,
            io::ErrorKind::ConnectionRefused => NetError::ConnectionRefused,
            io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => NetError::AddressUnreachable,
            io::ErrorKind::NotConnected => NetError::SocketNotConnected,
            _ => NetError::Failed,
        }
    }
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A SOCKS5 reply code other than success (RFC 1928 section 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ReplyCode(u8);

impl ReplyCode {
    pub(crate) fn new(code: u8) -> Self {
        debug_assert_ne!(code, 0, "0 is the success reply");
        ReplyCode(code)
    }

    pub fn code(self) -> u8 {
        self.0
    }

    pub fn meaning(self) -> &'static str {
        match self.0 {
            1 => "general SOCKS server failure",
            2 => "connection not allowed by ruleset",
            3 => "network unreachable",
            4 => "host unreachable",
            5 => "connection refused",
            6 => "TTL expired",
            7 => "command not supported",
            8 => "address type not supported",
            _ => "unassigned reply code",
        }
    }
}

/// Why the relay's handshake answers were refused. Chromium reports each of
/// these as `ERR_SOCKS_CONNECTION_FAILED`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SocksFailure {
    HostnameTooLong { length: usize },
    ClosedDuringGreeting,
    UnexpectedVersion(u8),
    UnexpectedAuthMethod(u8),
    ClosedDuringHandshake,
    MalformedReply { version: u8, reserved: u8 },
    Rejected(ReplyCode),
    UnknownAddressType(u8),
}

impl fmt::Display for SocksFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SocksFailure::HostnameTooLong { length } => write!(f, "a {length}-byte host does not fit a SOCKS5 domain name"),
            SocksFailure::ClosedDuringGreeting => f.write_str("the relay closed during the method negotiation"),
            SocksFailure::UnexpectedVersion(version) => write!(f, "the relay answered with SOCKS version {version}"),
            SocksFailure::UnexpectedAuthMethod(method) => write!(f, "the relay selected authentication method {method}"),
            SocksFailure::ClosedDuringHandshake => f.write_str("the relay closed before its CONNECT reply was complete"),
            SocksFailure::MalformedReply { version, reserved } => {
                write!(f, "the CONNECT reply has version {version} and reserved byte {reserved}")
            }
            SocksFailure::Rejected(code) => write!(f, "the relay refused the CONNECT: {} ({})", code.meaning(), code.code()),
            SocksFailure::UnknownAddressType(kind) => write!(f, "the CONNECT reply has address type {kind}"),
        }
    }
}

/// A failed egress attempt. No variant is retried or rerouted by the
/// connector; the caller sees the failure as Chromium's net error.
#[derive(Debug)]
pub enum ConnectError {
    /// The TCP connection to the relay failed.
    RelayConnect(io::Error),
    /// The TCP connection to the relay did not complete within
    /// [`crate::RELAY_CONNECT_TIMEOUT`].
    RelayConnectTimedOut,
    /// The relay's handshake answers were not a successful SOCKS5 CONNECT.
    Socks(SocksFailure),
    /// Reading or writing the relay connection failed during the handshake.
    Transport(io::Error),
    /// The handshake did not complete within [`crate::HANDSHAKE_TIMEOUT`].
    HandshakeTimedOut,
    /// The caller's connection-establishment deadline expired.
    DeadlineExceeded,
}

impl ConnectError {
    pub fn net_error(&self) -> NetError {
        match self {
            ConnectError::RelayConnect(_) | ConnectError::RelayConnectTimedOut => NetError::ProxyConnectionFailed,
            ConnectError::Socks(_) => NetError::SocksConnectionFailed,
            ConnectError::Transport(error) => NetError::from_io(error),
            ConnectError::HandshakeTimedOut | ConnectError::DeadlineExceeded => NetError::TimedOut,
        }
    }
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectError::RelayConnect(error) => write!(f, "{}: cannot reach the SOCKS relay: {error}", self.net_error()),
            ConnectError::RelayConnectTimedOut => write!(f, "{}: the SOCKS relay did not accept the connection in time", self.net_error()),
            ConnectError::Socks(failure) => write!(f, "{}: {failure}", self.net_error()),
            ConnectError::Transport(error) => write!(f, "{}: the SOCKS handshake failed: {error}", self.net_error()),
            ConnectError::HandshakeTimedOut => write!(f, "{}: the SOCKS handshake did not complete in time", self.net_error()),
            ConnectError::DeadlineExceeded => write!(f, "{}: the connection deadline expired", self.net_error()),
        }
    }
}

impl std::error::Error for ConnectError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConnectError::RelayConnect(error) | ConnectError::Transport(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_errors_map_like_chromium() {
        assert_eq!(NetError::from_io(&io::Error::from(io::ErrorKind::BrokenPipe)), NetError::ConnectionReset);
        assert_eq!(NetError::from_io(&io::Error::from_raw_os_error(ENETRESET)), NetError::ConnectionReset);
        assert_eq!(NetError::from_io(&io::Error::from_raw_os_error(EHOSTDOWN)), NetError::AddressUnreachable);
        assert_eq!(NetError::from_io(&io::Error::from(io::ErrorKind::NetworkDown)), NetError::InternetDisconnected);
        assert_eq!(NetError::from_io(&io::Error::other("opaque")), NetError::Failed);
    }
}
