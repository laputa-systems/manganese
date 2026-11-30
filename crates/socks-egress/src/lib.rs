//! SOCKS5 CONNECT egress through the appliance relay.
//!
//! Every connection goes to one relay, and the destination host is sent to the
//! relay as a domain name, so the relay's host resolves names and applies
//! destination policy. There is no local name resolution and no direct-socket
//! path: a destination is reachable only through [`SocksConnector::connect`],
//! which fails with a typed [`ConnectError`] instead of falling back.
//!
//! ```no_run
//! use socks_egress::{ConnectError, Destination, SocksConnector};
//!
//! async fn open() -> Result<(), ConnectError> {
//!     let destination = Destination::new("example.test", 80).expect("a named destination");
//!     let _tunnel = SocksConnector::appliance().connect(&destination).await?;
//!     Ok(())
//! }
//! ```

mod connector;
mod destination;
mod dialer;
mod error;
mod handshake;

pub use connector::{
    APPLIANCE_RELAY, HANDSHAKE_TIMEOUT, RELAY_CONNECT_TIMEOUT, RelayDialer, SocksConnector, TcpRelay, Tunnel,
};
pub use destination::{Destination, InvalidDestination};
pub use error::{ConnectError, NetError, ReplyCode, SocksFailure};
