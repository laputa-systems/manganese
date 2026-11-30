use h12tiny_client::{DialError, RequestOptions, TcpConnected, TcpDialFuture, TcpDialer};
use http::Uri;

use crate::connector::{SocksConnector, TcpRelay, within};
use crate::destination::Destination;
use crate::error::ConnectError;

/// Smolith's TCP establishment seam. Installed with
/// `ConnectorBuilder::tcp_dialer`, it replaces h12tiny's resolver and socket
/// path, so h12tiny never resolves a name and keeps only TLS, ALPN, protocol
/// selection and pooling above the tunnel. `RequestOptions::connect_timeout`
/// bounds the relay connection and handshake together; there is no DNS phase
/// for `dns_timeout` to bound.
impl TcpDialer for SocksConnector<TcpRelay> {
    fn connect(&self, origin: Uri, options: RequestOptions) -> TcpDialFuture {
        let connector = self.clone();
        Box::pin(async move {
            let destination = Destination::from_origin(&origin).map_err(|error| Box::new(error) as DialError)?;
            let tunnel = match options.connect_timeout() {
                None => connector.connect(&destination).await,
                Some(limit) => {
                    within(connector.connect(&destination), connector.timer().sleep(limit)).await.unwrap_or(Err(ConnectError::DeadlineExceeded))
                }
            }
            .map_err(|error| Box::new(error) as DialError)?;
            let addresses = (tunnel.get_ref().get_ref().local_addr().ok(), tunnel.get_ref().get_ref().peer_addr().ok());
            Ok(TcpConnected::new(tunnel).with_addresses(addresses.0, addresses.1))
        })
    }
}
