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

pub(crate) struct ParcelReader<'a>(pub(crate) &'a Async<std::os::unix::net::UnixStream>);

impl AsyncRead for ParcelReader<'_> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
        use std::os::fd::AsRawFd;
        if buf.is_empty() { return Poll::Ready(Ok(0)); }
        let mut iov = libc::iovec { iov_base: buf.as_mut_ptr().cast(), iov_len: buf.len() };
        // SAFETY: zero initializes the optional addresses, lengths and flags of msghdr.
        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_iov = &raw mut iov;
        msg.msg_iovlen = 1;
        loop {
            // SAFETY: the iovec points into the caller's writable buffer for this receive.
            // Linux discards ancillary data and sets MSG_CTRUNC if a descriptor accompanies it.
            let count = unsafe { libc::recvmsg(self.0.get_ref().as_raw_fd(), &raw mut msg, libc::MSG_DONTWAIT) };
            if count >= 0 {
                if msg.msg_flags & libc::MSG_CTRUNC != 0 {
                    return Poll::Ready(Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected inline parcel descriptor")));
                }
                return Poll::Ready(Ok(count as usize));
            }
            let error = io::Error::last_os_error();
            match error.kind() {
                io::ErrorKind::WouldBlock => ready!(self.0.poll_readable(cx))?,
                io::ErrorKind::Interrupted => continue,
                _ => return Poll::Ready(Err(error)),
            }
        }
    }
}
