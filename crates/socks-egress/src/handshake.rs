use std::future::poll_fn;
use std::io;
use std::pin::Pin;

use futures_io::{AsyncRead, AsyncWrite};

use crate::destination::Destination;
use crate::error::{ConnectError, ReplyCode, SocksFailure};

const SOCKS_VERSION: u8 = 0x05;
const NO_AUTHENTICATION: u8 = 0x00;
const CONNECT_COMMAND: u8 = 0x01;
const RESERVED: u8 = 0x00;
const SUCCEEDED: u8 = 0x00;
const ADDRESS_IPV4: u8 = 0x01;
const ADDRESS_DOMAIN: u8 = 0x03;
const ADDRESS_IPV6: u8 = 0x04;
const GREETING: [u8; 3] = [SOCKS_VERSION, 1, NO_AUTHENTICATION];
const GREETING_REPLY_LEN: usize = 2;
const REPLY_HEADER_LEN: usize = 5;
const MAX_DOMAIN_LEN: usize = 0xff;

pub(crate) async fn negotiate<S>(stream: &mut S, destination: &Destination) -> Result<(), ConnectError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let host = destination.host().as_bytes();
    if host.len() > MAX_DOMAIN_LEN {
        return Err(ConnectError::Socks(SocksFailure::HostnameTooLong { length: host.len() }));
    }
    write_all(stream, &GREETING).await?;
    let mut greeting = [0; GREETING_REPLY_LEN];
    read_reply(stream, &mut greeting, SocksFailure::ClosedDuringGreeting).await?;
    if greeting[0] != SOCKS_VERSION {
        return Err(ConnectError::Socks(SocksFailure::UnexpectedVersion(greeting[0])));
    }
    if greeting[1] != NO_AUTHENTICATION {
        return Err(ConnectError::Socks(SocksFailure::UnexpectedAuthMethod(greeting[1])));
    }

    let mut request = Vec::with_capacity(7 + host.len());
    request.extend_from_slice(&[SOCKS_VERSION, CONNECT_COMMAND, RESERVED, ADDRESS_DOMAIN]);
    request.push(u8::try_from(host.len()).expect("the host length was checked against the domain limit"));
    request.extend_from_slice(host);
    request.extend_from_slice(&destination.port().to_be_bytes());
    write_all(stream, &request).await?;

    let mut header = [0; REPLY_HEADER_LEN];
    read_reply(stream, &mut header, SocksFailure::ClosedDuringHandshake).await?;
    if header[0] != SOCKS_VERSION || header[2] != RESERVED {
        return Err(ConnectError::Socks(SocksFailure::MalformedReply { version: header[0], reserved: header[2] }));
    }
    if header[1] != SUCCEEDED {
        return Err(ConnectError::Socks(SocksFailure::Rejected(ReplyCode::new(header[1]))));
    }
    let address_remainder = match header[3] {
        ADDRESS_DOMAIN => usize::from(header[4]),
        ADDRESS_IPV4 => 4 - 1,
        ADDRESS_IPV6 => 16 - 1,
        other => return Err(ConnectError::Socks(SocksFailure::UnknownAddressType(other))),
    };
    let mut bound = vec![0; address_remainder + 2];
    read_reply(stream, &mut bound, SocksFailure::ClosedDuringHandshake).await
}

async fn write_all<S>(stream: &mut S, data: &[u8]) -> Result<(), ConnectError>
where
    S: AsyncWrite + Unpin,
{
    let mut offset = 0;
    while offset < data.len() {
        match poll_fn(|cx| Pin::new(&mut *stream).poll_write(cx, &data[offset..])).await {
            Ok(0) => return Err(ConnectError::Transport(io::ErrorKind::WriteZero.into())),
            Ok(written) => offset += written,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(ConnectError::Transport(error)),
        }
    }
    Ok(())
}

async fn read_reply<S>(stream: &mut S, into: &mut [u8], closed: SocksFailure) -> Result<(), ConnectError>
where
    S: AsyncRead + Unpin,
{
    let mut offset = 0;
    while offset < into.len() {
        match poll_fn(|cx| Pin::new(&mut *stream).poll_read(cx, &mut into[offset..])).await {
            Ok(0) => return Err(ConnectError::Socks(closed)),
            Ok(read) => offset += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(ConnectError::Transport(error)),
        }
    }
    Ok(())
}
