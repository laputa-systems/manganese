use std::io;
use std::os::fd::{AsRawFd, IntoRawFd, OwnedFd};
use std::sync::atomic::{AtomicI32, Ordering};

use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
use smol::Async;

static REQUEST_END: AtomicI32 = AtomicI32::new(-1);

/// The signals Chromium's browser process answers by shutting down.
pub(crate) const SHUTDOWN_SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

/// The request of SIGTERM, SIGINT or SIGHUP that the browser shut down in order. A second delivery
/// of the same signal kills the process.
#[derive(Debug)]
pub struct Termination(Async<OwnedFd>);

impl Termination {
    /// Takes over SIGTERM, SIGINT and SIGHUP for this process and, as Chromium's startup does,
    /// clears the inherited signal mask. Call before starting threads, which inherit the mask.
    ///
    /// # Errors
    /// Rejects a second installation and reports a failure to open the wake socket or set the
    /// signal's disposition and mask.
    pub fn install() -> io::Result<Self> {
        let (requested, request) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
        REQUEST_END.compare_exchange(-1, request.as_raw_fd(), Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| io::Error::from(io::ErrorKind::AlreadyExists))?;
        // The handler may write at any time, so this end stays open for the life of the process.
        let _ = request.into_raw_fd();
        // Every receive passes MSG_DONTWAIT, so the descriptor keeps its blocking mode.
        let requested = Async::new_nonblocking(requested)?;
        for signal in SHUTDOWN_SIGNALS {
            set_disposition(signal, request_termination as *const () as usize)?;
        }
        // SAFETY: an all-zero sigset_t is the empty set on Linux, and no old mask is requested.
        let masked = unsafe {
            let empty: libc::sigset_t = std::mem::zeroed();
            libc::pthread_sigmask(libc::SIG_SETMASK, &raw const empty, std::ptr::null_mut())
        };
        if masked != 0 { return Err(io::Error::from_raw_os_error(masked)); }
        Ok(Self(requested))
    }

    /// Waits for the first of the signals.
    ///
    /// # Errors
    /// Returns an I/O error if the reactor cannot watch the wake socket.
    pub async fn requested(&self) -> io::Result<()> {
        loop {
            self.0.readable().await?;
            match rustix::net::recv(self.0.get_ref(), &mut [0u8; 1], rustix::net::RecvFlags::DONTWAIT) {
                Ok(_) => return Ok(()),
                Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => (),
                Err(error) => return Err(error.into()),
            }
        }
    }
}

fn set_disposition(signal: libc::c_int, handler: usize) -> io::Result<()> {
    // SAFETY: an all-zero sigaction has valid null pointers, masks and flags.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = handler;
    // SAFETY: the handler is SIG_DFL or makes only async-signal-safe calls, and no old action is requested.
    if unsafe { libc::sigaction(signal, &raw const action, std::ptr::null_mut()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

extern "C" fn request_termination(signal: libc::c_int) {
    // SAFETY: errno is thread-local and always addressable.
    let errno = unsafe { libc::__errno_location() };
    // SAFETY: the pointer refers to this thread's errno.
    let saved = unsafe { *errno };
    // Failing to restore the default only costs a second delivery its force.
    let _ = set_disposition(signal, libc::SIG_DFL);
    // SAFETY: send is async-signal-safe and reads one byte of a static. The socket never holds more
    // than one message per signal, so it cannot block.
    unsafe { libc::send(REQUEST_END.load(Ordering::Acquire), b"t".as_ptr().cast(), 1, libc::MSG_NOSIGNAL) };
    // SAFETY: the pointer refers to this thread's errno.
    unsafe { *errno = saved };
}
