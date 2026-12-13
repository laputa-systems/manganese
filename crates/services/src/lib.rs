use std::io::{self, Read, Write};
use std::mem::size_of;
use std::net::Shutdown;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::net::{RecvFlags, recv};

mod bootstrap;
pub mod file_task;
mod exec_fds;
mod network_greeting;
mod node_link;
pub mod parcel;
pub mod shared_memory;

#[doc(inline)]
pub use bootstrap::{receive_chunk as receive_with_descriptor, send_chunk as send_with_descriptor};
pub use node_link::{DataFragment, NodeLinkMemory, RouterState, RouterTransferReservation};

/// Maximum payload length in bytes, excluding the four-byte header.
pub const MAX_FRAME_SIZE: usize = 8 * 1024 * 1024;

/// Creates a blocking stream pair for roles launched through the pre-exec descriptor sweep.
///
/// # Errors
/// Returns the socket creation or close-on-exec error.
pub fn role_stream_pair() -> io::Result<(UnixStream, UnixStream)> {
    use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
    let (a, b) = socketpair(AddressFamily::UNIX, SocketType::STREAM, SocketFlags::empty(), None)?;
    for fd in [&a, &b] { rustix::io::fcntl_setfd(fd, rustix::io::FdFlags::CLOEXEC)?; }
    Ok((a.into(), b.into()))
}

/// Encode a payload length as a four-byte big-endian header.
pub fn encode_length(length: usize) -> io::Result<[u8; 4]> {
    if length > MAX_FRAME_SIZE {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame exceeds limit"));
    }
    Ok((length as u32).to_be_bytes())
}

/// Decode a header, rejecting frames larger than the channel limit.
pub fn decode_length(header: [u8; 4]) -> io::Result<usize> {
    let length = u32::from_be_bytes(header) as usize;
    if length > MAX_FRAME_SIZE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame exceeds limit"));
    }
    Ok(length)
}

/// One endpoint of the bounded byte-frame channel.
#[derive(Debug)]
pub struct Channel {
    stream: UnixStream,
    node_link: Option<NodeLinkMemory>,
}

impl Channel {
    /// Take ownership of an already connected Unix socket.
    pub fn from_stream(stream: UnixStream) -> Self {
        Self { stream, node_link: None }
    }

    /// Take the raw socket and release any attached node-link mapping.
    pub fn into_stream(self) -> UnixStream {
        self.stream
    }

    /// Transfer the socket and keep its node-link mapping alive for asynchronous service use.
    pub fn into_linked_stream(self) -> (UnixStream, Option<NodeLinkMemory>) {
        (self.stream, self.node_link)
    }

    /// Attach to the socket supplied as standard input by the parent.
    ///
    /// The startup probe preserves the inherited status flags and queued bytes.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if standard input cannot be duplicated or fails
    /// peer validation.
    pub fn attach_stdin() -> io::Result<Self> {
        let fd = io::stdin().as_fd().try_clone_to_owned()?;
        validate_peer(fd.as_fd())?;
        Ok(Self::from_stream(UnixStream::from(fd)))
    }

    /// Attach to the inherited socket, send the network greeting, and consume its queued launch payload.
    ///
    /// # Errors
    ///
    /// Returns an error if the socket is invalid, the bootstrap is absent or
    /// malformed, the writable node-link descriptor cannot be mapped, or the
    /// read-only payload descriptor cannot provide a bounded immutable mapping.
    pub fn attach_stdin_with_bootstrap() -> io::Result<(Self, shared_memory::ReadOnlyMapping)> {
        let mut channel = Self::attach_stdin()?;
        network_greeting::send(&channel.stream)?;
        channel.node_link = Some(node_link::accept(&channel.stream)?);
        let bytes = bootstrap::receive(&channel.stream)?;
        Ok((channel, bytes))
    }

    /// Consume the queued filesystem broker endpoint after a broker invitation.
    ///
    /// # Errors
    /// Rejects absent, malformed or unsupported descriptor records.
    pub fn receive_file_broker(&self) -> io::Result<OwnedFd> {
        let mut version = [0];
        let fd = bootstrap::receive_descriptor(&self.stream, &mut version)?;
        if version != [1] { return Err(io::ErrorKind::InvalidData.into()); }
        Ok(fd)
    }

    /// Write a frame. A partial I/O failure leaves the channel unusable.
    pub fn send(&mut self, payload: &[u8]) -> io::Result<()> {
        self.stream.write_all(&encode_length(payload.len())?)?;
        self.stream.write_all(payload)
    }

    /// Read a frame, or return `None` for EOF between frames.
    /// A truncated or invalid frame leaves the channel unusable.
    pub fn receive(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut header = [0; 4];
        loop {
            match self.stream.read(&mut header[..1]) {
                Ok(0) => return Ok(None),
                Ok(_) => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        self.stream.read_exact(&mut header[1..])?;
        let size = decode_length(header)?;
        let mut payload = vec![0; size];
        self.stream.read_exact(&mut payload)?;
        Ok(Some(payload))
    }

    /// Create a handle that can interrupt I/O on this channel.
    pub fn cancellation(&self) -> io::Result<Cancellation> {
        Ok(Cancellation(self.stream.try_clone()?))
    }
}

fn validate_peer(fd: BorrowedFd<'_>) -> io::Result<()> {
    let mut peer = libc::ucred { pid: 0, uid: libc::uid_t::MAX, gid: libc::gid_t::MAX };
    let size = size_of::<libc::ucred>() as libc::socklen_t;
    let mut written = size;
    // SAFETY: SO_PEERCRED writes at most the length supplied by `written` to
    // the live, initialized ucred object. The fd remains borrowed throughout.
    let result = unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &raw mut written,
        )
    };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    if written != size {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid IPC peer credential length"));
    }
    if peer.uid == libc::uid_t::MAX || peer.gid == libc::gid_t::MAX {
        return Err(io::ErrorKind::NotConnected.into());
    }

    // A listening Unix socket also returns credentials. Peek without consuming
    // a frame or waiting for a peer write, then restore the inherited flags.
    let flags = fcntl_getfl(fd)?;
    if !flags.contains(OFlags::NONBLOCK) {
        fcntl_setfl(fd, flags | OFlags::NONBLOCK)?;
    }
    let probed = recv(fd, &mut [0u8; 1][..], RecvFlags::PEEK);
    let restored = if flags.contains(OFlags::NONBLOCK) { Ok(()) } else { fcntl_setfl(fd, flags) };
    match probed {
        Ok(_) | Err(rustix::io::Errno::AGAIN) => restored.map_err(Into::into),
        Err(error) => Err(error.into()),
    }
}

/// An independently owned channel shutdown handle.
#[derive(Debug)]
pub struct Cancellation(UnixStream);

impl Cancellation {
    /// Shut down both directions and interrupt outstanding I/O.
    pub fn cancel(self) -> io::Result<()> {
        self.0.shutdown(Shutdown::Both)
    }
}

/// A network-role child and its parent endpoint.
///
/// Launch requires an absolute image path and clears dynamic-loader path and preload overrides.
/// Launch restores the default dispositions for Chromium's content startup
/// signals in the fork child before executing the requested image.
#[derive(Debug)]
pub struct NetworkProcess {
    channel: Channel,
    guard: ProcessGuard,
}

impl NetworkProcess {
    /// Start a role with its private socket installed as standard input.
    /// Only standard input, output and error survive exec.
    ///
    /// # Errors
    /// Rejects a relative image path and reports descriptor or process-launch errors.
    pub fn spawn(command: Command) -> io::Result<Self> {
        let (parent, child_socket) = role_stream_pair()?;
        Self::spawn_on_channel(command, parent, child_socket)
    }

    /// Queue the node-link invitation and read-only payload, then start the role with its socket on stdin.
    ///
    /// Wait up to five seconds for the child’s ipcz network greeting. The child
    /// consumes the bootstrap before reading ordinary frames.
    ///
    /// # Errors
    ///
    /// Rejects payloads outside `1..=MAX_FRAME_SIZE` and reports any descriptor,
    /// transfer or process-launch error.
    pub fn spawn_with_bootstrap(command: Command, payload: &[u8]) -> io::Result<Self> {
        Self::launch(command, payload, None)
    }

    /// Queue a filesystem broker endpoint immediately after its launch payload.
    ///
    /// # Errors
    /// Returns descriptor, payload, launch or greeting errors as in [`Self::spawn_with_bootstrap`].
    pub fn spawn_with_file_broker(command: Command, payload: &[u8], broker: BorrowedFd<'_>) -> io::Result<Self> {
        Self::launch(command, payload, Some(broker))
    }

    fn launch(command: Command, payload: &[u8], broker: Option<BorrowedFd<'_>>) -> io::Result<Self> {
        let (parent, child_socket) = role_stream_pair()?;
        let link = node_link::offer(&parent)?;
        bootstrap::queue(&parent, payload)?;
        if let Some(fd) = broker { bootstrap::send_descriptor(&parent, &[1], fd)?; }
        let mut worker = Self::spawn_on_channel(command, parent, child_socket)?;
        let portals = network_greeting::receive(&worker.channel.stream, std::time::Duration::from_secs(5))?;
        worker.channel.node_link = Some(link.connect_broker(portals));
        Ok(worker)
    }

    fn spawn_on_channel(mut command: Command, parent: UnixStream, child_socket: UnixStream) -> io::Result<Self> {
        if !Path::new(command.get_program()).is_absolute() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a role requires an absolute executable path"));
        }
        command.env_remove("LD_LIBRARY_PATH").env_remove("LD_PRELOAD");
        let control = parent.try_clone()?;
        command.stdin(Stdio::from(OwnedFd::from(child_socket)));
        // SAFETY: the fork child uses stack storage and async-signal-safe
        // operations to prepare dispositions and descriptor flags for exec.
        unsafe {
            command.pre_exec(|| {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = libc::SIG_DFL;
                // Chromium content/app/content_main.cc resets these inherited dispositions.
                for signal in [
                    libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGILL, libc::SIGABRT, libc::SIGFPE,
                    libc::SIGSEGV, libc::SIGALRM, libc::SIGTERM, libc::SIGCHLD, libc::SIGBUS, libc::SIGTRAP,
                ] {
                    if libc::sigaction(signal, &raw const action, std::ptr::null_mut()) == -1 {
                        return Err(io::Error::last_os_error());
                    }
                }
                exec_fds::mark_inherited_descriptors_close_on_exec()
            });
        }
        let child = command.spawn()?;
        Ok(Self { channel: Channel::from_stream(parent), guard: ProcessGuard { control, child: Some(child) } })
    }

    /// Access the parent endpoint.
    pub fn channel(&mut self) -> &mut Channel {
        &mut self.channel
    }

    /// Return the child process ID.
    pub fn id(&self) -> u32 {
        self.guard.id()
    }

    /// Transfer the endpoint separately from its child-process guard.
    pub fn into_parts(self) -> (Channel, ProcessGuard) {
        (self.channel, self.guard)
    }

    /// Close the channel and wait for the child, returning its exit status.
    pub fn finish(self) -> io::Result<ExitStatus> {
        self.guard.finish()
    }

    /// Shut down the channel, kill the child, and wait for it.
    pub fn terminate(self) -> io::Result<()> {
        self.guard.terminate()
    }
}

/// Owns shutdown and reaping even when the channel moves to an async transport.
#[derive(Debug)]
pub struct ProcessGuard {
    control: UnixStream,
    child: Option<Child>,
}

impl ProcessGuard {
    /// Return the child process ID.
    pub fn id(&self) -> u32 {
        self.child.as_ref().expect("child remains owned until guard is consumed").id()
    }

    /// Reap the child if it has exited, without waiting for a running child.
    ///
    /// The exit status is retained for later calls.
    ///
    /// # Errors
    /// Returns an I/O error if the process status cannot be retrieved.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.as_mut().expect("child remains owned until guard is consumed").try_wait()
    }

    /// Close the channel and wait for the child, returning its exit status.
    pub fn finish(mut self) -> io::Result<ExitStatus> {
        self.control.shutdown(Shutdown::Both)?;
        let status = self.child.as_mut().expect("child remains owned until guard is consumed").wait()?;
        self.child = None;
        Ok(status)
    }

    /// Shut down the channel, kill the child, and wait for it.
    pub fn terminate(mut self) -> io::Result<()> {
        let shutdown = self.control.shutdown(Shutdown::Both);
        let child = self.child.as_mut().expect("child remains owned until guard is consumed");
        let kill = child.kill();
        let wait = child.wait();
        if wait.is_ok() { self.child = None; }
        shutdown?;
        if let Err(error) = kill {
            if error.kind() != io::ErrorKind::InvalidInput { return Err(error); }
        }
        wait.map(|_| ())
    }
}

impl Drop for ProcessGuard {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = self.control.shutdown(Shutdown::Both);
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_probe_preserves_queued_bytes_and_socket_flags() -> io::Result<()> {
        for nonblocking in [false, true] {
            let (mut receiver, mut sender) = UnixStream::pair()?;
            receiver.set_nonblocking(nonblocking)?;
            sender.write_all(b"queued")?;
            let original_flags = fcntl_getfl(&receiver)?;
            validate_peer(receiver.as_fd())?;
            assert_eq!(fcntl_getfl(&receiver)?, original_flags);
            let mut bytes = [0; 6];
            receiver.read_exact(&mut bytes)?;
            assert_eq!(&bytes, b"queued");
        }
        Ok(())
    }
}
