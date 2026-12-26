use std::io;
use std::num::NonZeroU64;
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair, sockopt};
use web_protocol::{Failure, FromPage, ToPage};

use crate::{interrupt, packet};

const TIMEOUT: Duration = Duration::from_secs(10);

struct Process {
    socket: OwnedFd,
    child: Child,
    next: NonZeroU64,
}

impl Drop for Process {
    fn drop(&mut self) {
        self.terminate();
        if let Err(error) = self.child.wait() {
            eprintln!("manganese: failed to reap page {}: {error}", self.child.id());
        }
    }
}

impl Process {
    fn terminate(&mut self) {
        if let Err(error) = self.child.kill() {
            eprintln!("manganese: failed to stop page {}: {error}", self.child.id());
        }
    }

    fn spawn() -> io::Result<Self> {
        interrupt::checkpoint()?;
        let (socket, remote) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
        for timeout in [sockopt::Timeout::Send, sockopt::Timeout::Recv] {
            sockopt::set_socket_timeout(&socket, timeout, Some(TIMEOUT))?;
        }
        // Linux keeps this link bound to the running binary across upgrades.
        let mut command = Command::new("/proc/self/exe");
        command.arg("--page").env_clear().current_dir("/")
            .stdin(Stdio::from(remote)).stdout(Stdio::null()).stderr(Stdio::null());
        // SAFETY: only a raw syscall and errno access run between fork and exec.
        // The spawn error pipe must remain open until the exec succeeds.
        unsafe {
            command.pre_exec(|| {
                if libc::syscall(libc::SYS_close_range, 3_u32, u32::MAX, libc::CLOSE_RANGE_CLOEXEC) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        Ok(Self { socket, child, next: NonZeroU64::MIN })
    }

    fn call(&mut self, request: ToPage, body: Option<&[u8]>) -> io::Result<Option<Vec<u8>>> {
        self.next = self.next.checked_add(1).ok_or_else(|| io::Error::other("page request limit"))?;
        let (reply, bytes) = packet::exchange(&self.socket, &request, body, Instant::now() + TIMEOUT)
            .inspect_err(|_| self.terminate())?;
        match reply {
            FromPage::Failed { reason, .. } => Err(match reason {
                Failure::Unsupported => io::Error::new(io::ErrorKind::Unsupported, "unsupported page feature"),
                Failure::Resource => io::Error::other("page resource unavailable"),
                Failure::Limit => io::Error::other("page resource limit"),
                Failure::Internal => io::Error::other("page evaluation failed"),
            }),
            _ => Ok(bytes),
        }
    }

    fn stop(mut self) -> io::Result<()> {
        self.call(ToPage::Stop { id: self.next }, None)?;
        let deadline = Instant::now() + TIMEOUT;
        loop {
            interrupt::checkpoint()?;
            if let Some(status) = self.child.try_wait()? {
                return if status.success() { Ok(()) } else { Err(io::Error::other(format!("page exited with {status}"))) };
            }
            if Instant::now() >= deadline { return Err(io::ErrorKind::TimedOut.into()); }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

pub struct Page {
    process: Process,
    dom: String,
}

impl Page {
    pub fn load(path: String, html: &[u8]) -> io::Result<Self> {
        if html.len() > web_protocol::MAX_HTML { return Err(io::ErrorKind::InvalidInput.into()); }
        let mut process = Process::spawn()?;
        let commit = ToPage::Commit { id: process.next, path, bytes: html.len() as u32 };
        let dom = process.call(commit, Some(html))?.ok_or(io::ErrorKind::InvalidData)?;
        let dom = String::from_utf8(dom).map_err(|_| io::ErrorKind::InvalidData)?;
        Ok(Self { process, dom })
    }

    pub fn dom(&self) -> &str { &self.dom }

    pub fn render(&mut self, width: u32, height: u32) -> io::Result<Vec<u8>> {
        let request = ToPage::Render { id: self.process.next, width, height };
        let pixels = self.process.call(request, None)?.ok_or(io::ErrorKind::InvalidData)?;
        if !pixels.chunks_exact(4).all(|p| p[3] == 255) {
            self.process.terminate();
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(pixels)
    }

    pub fn stop(self) -> io::Result<()> { self.process.stop() }
}
