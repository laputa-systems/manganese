use std::io;
use std::os::fd::AsFd;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use futures_io::AsyncRead;
use smol::Async;

/// Read byte-stream sockets with the appliance's Linux `read(2)` ABI.
pub(crate) struct SocketReader<'a, T>(pub(crate) &'a Async<T>);

impl<T: AsFd> AsyncRead for SocketReader<'_, T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        loop {
            match rustix::io::read(self.0, &mut *buf) {
                Err(rustix::io::Errno::AGAIN) => ready!(self.0.poll_readable(cx))?,
                Err(rustix::io::Errno::INTR) => continue,
                result => return Poll::Ready(result.map_err(Into::into)),
            }
        }
    }
}
