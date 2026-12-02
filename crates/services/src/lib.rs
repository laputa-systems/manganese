use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, ExitStatus, Stdio};

/// Maximum payload length in bytes, excluding the four-byte header.
pub const MAX_FRAME_SIZE: usize = 8 * 1024 * 1024;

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
pub struct Channel(UnixStream);

impl Channel {
    /// Take ownership of an already connected Unix socket.
    pub fn from_stream(stream: UnixStream) -> Self {
        Self(stream)
    }

    /// Transfer the socket to an asynchronous transport.
    pub fn into_stream(self) -> UnixStream {
        self.0
    }

    /// Attach to the socket supplied as standard input by the parent.
    pub fn attach_stdin() -> io::Result<Self> {
        let fd = io::stdin().as_fd().try_clone_to_owned()?;
        let stream = UnixStream::from(fd);
        stream.peer_addr()?;
        Ok(Self(stream))
    }

    /// Write a frame. A partial I/O failure leaves the channel unusable.
    pub fn send(&mut self, payload: &[u8]) -> io::Result<()> {
        self.0.write_all(&encode_length(payload.len())?)?;
        self.0.write_all(payload)
    }

    /// Read a frame, or return `None` for EOF between frames.
    /// A truncated or invalid frame leaves the channel unusable.
    pub fn receive(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut header = [0; 4];
        loop {
            match self.0.read(&mut header[..1]) {
                Ok(0) => return Ok(None),
                Ok(_) => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        self.0.read_exact(&mut header[1..])?;
        let size = decode_length(header)?;
        let mut payload = vec![0; size];
        self.0.read_exact(&mut payload)?;
        Ok(Some(payload))
    }

    /// Create a handle that can interrupt I/O on this channel.
    pub fn cancellation(&self) -> io::Result<Cancellation> {
        Ok(Cancellation(self.0.try_clone()?))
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
#[derive(Debug)]
pub struct NetworkProcess {
    channel: Channel,
    guard: ProcessGuard,
}

impl NetworkProcess {
    /// Start a role with its private socket installed as standard input.
    pub fn spawn(mut command: Command) -> io::Result<Self> {
        let (parent, child_socket) = UnixStream::pair()?;
        let control = parent.try_clone()?;
        command.stdin(Stdio::from(OwnedFd::from(child_socket)));
        let child = command.spawn()?;
        Ok(Self { channel: Channel(parent), guard: ProcessGuard { control, child: Some(child) } })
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
