use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::time::Duration;
use rustix::event::{poll, PollFd, PollFlags};
use tinyland_remote::{write_host, Button, HostMessage};

pub(super) struct Peer { control: UnixListener, mapped: bool }

impl Peer {
    pub(super) fn bind(runtime: &Path) -> io::Result<Self> {
        Ok(Self { control: UnixListener::bind(runtime.join("local-drag.sock"))?, mapped: false })
    }

    pub(super) fn mapped(&mut self) { self.mapped = true; }

    pub(super) fn wait_for_compositor(&mut self, input: &impl AsFd, output: &mut impl Write) -> io::Result<()> {
        if !self.mapped { return Ok(()); }
        loop {
            let mut descriptors = [PollFd::new(input, PollFlags::IN), PollFd::new(&self.control, PollFlags::IN)];
            match poll(&mut descriptors, None) {
                Err(rustix::io::Errno::INTR) => continue,
                result => { result?; }
            }
            if !descriptors[1].revents().is_empty() {
                let (mut client, _) = self.control.accept()?;
                client.set_read_timeout(Some(Duration::from_secs(2)))?;
                let mut command = [0];
                client.read_exact(&mut command)?;
                let message = match command[0] {
                    0 | 1 => HostMessage::Pointer { source: 1, x: u32::from(command[0]), y: 0 },
                    2 | 3 => HostMessage::Button { source: 1, button: Button::Left, pressed: command[0] == 3 },
                    4 => {
                        let mut coordinates = [0; 8];
                        client.read_exact(&mut coordinates)?;
                        HostMessage::Pointer { source: 1, x: u32::from_le_bytes(coordinates[..4].try_into().unwrap()), y: u32::from_le_bytes(coordinates[4..].try_into().unwrap()) }
                    }
                    5 | 6 => {
                        let mut code = [0; 2];
                        client.read_exact(&mut code)?;
                        HostMessage::Key { source: 1, code: u16::from_le_bytes(code), pressed: command[0] == 5 }
                    }
                    7 => HostMessage::Wheel { source: 1, horizontal: 0, vertical: -1 },
                    8 => {
                        let mut length = [0; 2];
                        client.read_exact(&mut length)?;
                        let mut bytes = vec![0; usize::from(u16::from_le_bytes(length))];
                        client.read_exact(&mut bytes)?;
                        let text = String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                        HostMessage::Clipboard { source: 1, text }
                    }
                    _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid local drag command")),
                };
                write_host(output, &message)?;
                output.flush()?;
                client.write_all(&[1])?;
            }
            if !descriptors[0].revents().is_empty() { return Ok(()); }
        }
    }
}
