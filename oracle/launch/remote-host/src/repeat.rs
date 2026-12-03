use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::time::Duration;
use rustix::event::{poll, PollFd, PollFlags};
use tinyland_remote::{write_host, Button, HostMessage, Size};

pub(super) struct Peer {
    start: UnixListener,
    release: UnixListener,
    state: State,
}

enum State { Unmapped, Ready(Size), Held, Finished }

impl Peer {
    pub(super) fn bind(runtime: &Path) -> io::Result<Self> {
        Ok(Self { start: UnixListener::bind(runtime.join("repeat-ready.sock"))?,
            release: UnixListener::bind(runtime.join("repeat.sock"))?, state: State::Unmapped })
    }

    pub(super) fn mapped(&mut self, size: Size) {
        if matches!(self.state, State::Unmapped) { self.state = State::Ready(size); }
    }

    pub(super) fn finished(&self) -> bool { matches!(self.state, State::Finished) }

    pub(super) fn wait_for_compositor(&mut self, input: &impl AsFd, output: &mut impl Write) -> io::Result<()> {
        loop {
            let socket = match self.state {
                State::Ready(_) => &self.start,
                State::Held => &self.release,
                State::Unmapped | State::Finished => return Ok(()),
            };
            let mut descriptors = [PollFd::new(input, PollFlags::IN), PollFd::new(socket, PollFlags::IN)];
            match poll(&mut descriptors, None) {
                Err(rustix::io::Errno::INTR) => continue,
                result => { result?; }
            }
            if !descriptors[1].revents().is_empty() {
                let (mut client, _) = socket.accept()?;
                client.set_read_timeout(Some(Duration::from_secs(2)))?;
                let mut byte = [0];
                client.read_exact(&mut byte)?;
                if byte != [1] { return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid repeat acknowledgment")); }
                if let State::Ready(size) = self.state {
                    for message in [
                        HostMessage::Pointer { source: 1, x: size.width() / 2, y: size.height() / 2 },
                        HostMessage::Button { source: 1, button: Button::Left, pressed: true },
                        HostMessage::Button { source: 1, button: Button::Left, pressed: false },
                        HostMessage::Key { source: 1, code: 30, pressed: true },
                    ] { write_host(output, &message)?; }
                    self.state = State::Held;
                } else {
                    write_host(output, &HostMessage::Key { source: 1, code: 30, pressed: false })?;
                    self.state = State::Finished;
                }
                output.flush()?;
            }
            if !descriptors[0].revents().is_empty() { return Ok(()); }
        }
    }
}
