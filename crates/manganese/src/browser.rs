use std::io;
use std::num::NonZeroU64;
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use devtools_endpoint::endpoint::{NavigationReceiver, TargetLifetime};

use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
use web_protocol::{Failure, FromPage, Primitive, ToPage, Utf16};

use crate::{interrupt, packet};

const TIMEOUT: Duration = Duration::from_secs(10);

pub struct Target {
    pub browser: Rc<NavigationReceiver>,
    pub tab: TargetLifetime,
}

impl Target {
    fn closed(&self) -> bool { self.browser.is_shutdown() || self.tab.is_closed() }
}

#[derive(Debug)]
struct PageFailure(Failure);

impl std::fmt::Display for PageFailure {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { self.0.fmt(out) }
}

impl std::error::Error for PageFailure {}

struct Process {
    target: Option<Target>,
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

    fn spawn(target: Option<Target>) -> io::Result<Self> {
        interrupt::checkpoint()?;
        if target.as_ref().is_some_and(Target::closed) { return Err(io::ErrorKind::ConnectionAborted.into()); }
        let (socket, remote) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
        rustix::io::ioctl_fionbio(&socket, true)?;
        // Linux keeps this link bound to the running binary across upgrades.
        let mut command = Command::new("/proc/self/exe");
        command.arg("--page").env_clear().current_dir("/")
            .stdin(Stdio::from(remote)).stdout(Stdio::null()).stderr(Stdio::null());
        let parent = std::process::id();
        // SAFETY: only raw syscalls, errno access and OS error codes run between fork and exec.
        // The spawn error pipe must remain open until the exec succeeds.
        unsafe {
            command.pre_exec(move || {
                if libc::syscall(libc::SYS_prctl, libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                if libc::syscall(libc::SYS_getppid) != libc::c_long::from(parent) {
                    return Err(io::Error::from_raw_os_error(libc::ECHILD));
                }
                if libc::syscall(libc::SYS_close_range, 3_u32, u32::MAX, libc::CLOSE_RANGE_CLOEXEC) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        Ok(Self { socket, child, target, next: NonZeroU64::MIN })
    }

    fn call(&mut self, request: ToPage, body: Option<&[u8]>) -> io::Result<(FromPage, Option<Vec<u8>>)> {
        self.next = self.next.checked_add(1).ok_or_else(|| io::Error::other("page request limit"))?;
        let cancelled = || self.target.as_ref().is_some_and(Target::closed);
        let (reply, bytes) = packet::exchange(&self.socket, &request, body, Instant::now() + TIMEOUT, cancelled)
            .inspect_err(|_| self.terminate())?;
        match reply {
            FromPage::Failed { reason: Failure::Exception, .. } => Ok((reply, None)),
            FromPage::Failed { reason, .. } => Err(match reason {
                Failure::Unsupported => io::Error::new(io::ErrorKind::Unsupported, PageFailure(reason)),
                _ => io::Error::other(PageFailure(reason)),
            }),
            _ => Ok((reply, bytes)),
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

#[derive(Debug, PartialEq)]
pub enum Evaluation {
    Returned(Value),
    Thrown(Option<Value>),
}

#[derive(Debug, PartialEq)]
pub enum Value {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
    String(Vec<u16>),
}

pub struct Page {
    process: Process,
}

fn decode_string(data: Option<Vec<u8>>) -> io::Result<Vec<u16>> {
    Utf16::String.decode(&data.ok_or(io::ErrorKind::InvalidData)?)
        .map_err(|_| io::ErrorKind::InvalidData.into())
}

impl Page {
    pub fn load(path: String, html: &[u8], target: Option<Target>, scripts: &[String]) -> io::Result<(Self, String)> {
        if html.len() > web_protocol::MAX_HTML { return Err(io::ErrorKind::InvalidInput.into()); }
        if scripts.len() > web_protocol::MAX_PRELOADS {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Too many document-start scripts"));
        }
        let mut process = Process::spawn(target)?;
        let mut remaining = web_protocol::MAX_SCRIPT;
        for script in scripts {
            let units = script.encode_utf16().collect::<Vec<_>>();
            let data = Utf16::Script.encode(&units).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            remaining = remaining.checked_sub(data.len()).ok_or_else(||
                io::Error::new(io::ErrorKind::InvalidInput, "Document-start scripts exceed 1 MiB"))?;
            process.call(ToPage::Preload { id: process.next, bytes: data.len() as u32 }, Some(&data))?;
        }
        let commit = ToPage::Commit { id: process.next, path, bytes: html.len() as u32 };
        let dom = process.call(commit, Some(html))?.1.ok_or(io::ErrorKind::InvalidData)?;
        let dom = String::from_utf8(dom).map_err(|_| io::ErrorKind::InvalidData)?;
        Ok((Self { process }, dom))
    }

    pub fn title(&mut self) -> io::Result<String> {
        let reply = self.process.call(ToPage::Title { id: self.process.next }, None)?;
        let units = decode_string(reply.1)?;
        String::from_utf16(&units).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    pub fn render(&mut self, width: u32, height: u32) -> io::Result<Vec<u8>> {
        let request = ToPage::Render { id: self.process.next, width, height };
        let pixels = self.process.call(request, None)?.1.ok_or(io::ErrorKind::InvalidData)?;
        if !pixels.chunks_exact(4).all(|p| p[3] == 255) {
            self.process.terminate();
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(pixels)
    }

    pub fn execute(&mut self, source: &str) -> io::Result<()> {
        let units: Vec<_> = source.encode_utf16().collect();
        let data = Utf16::Script.encode(&units).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let request = ToPage::Execute { id: self.process.next, bytes: data.len() as u32 };
        match self.process.call(request, Some(&data))?.0 {
            FromPage::Executed { .. } | FromPage::Failed { reason: Failure::Exception, .. } => Ok(()),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn evaluate(&mut self, source: &[u16]) -> io::Result<Evaluation> {
        let data = Utf16::Script.encode(source).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let request = ToPage::Evaluate { id: self.process.next, bytes: data.len() as u32 };
        let (reply, data) = self.process.call(request, Some(&data))?;
        let decode = |value| -> io::Result<Value> {
            Ok(match value {
                Primitive::Undefined => Value::Undefined,
                Primitive::Null => Value::Null,
                Primitive::Boolean(value) => Value::Boolean(value),
                Primitive::Number(bits) => Value::Number(f64::from_bits(bits)),
                Primitive::String { .. } => Value::String(decode_string(data)?),
            })
        };
        match reply {
            FromPage::Evaluated { value, .. } => Ok(Evaluation::Returned(decode(value)?)),
            FromPage::Thrown { value, .. } => Ok(Evaluation::Thrown(Some(decode(value)?))),
            FromPage::Failed { reason: Failure::Exception, .. } => Ok(Evaluation::Thrown(None)),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn stop(self) -> io::Result<()> { self.process.stop() }
}
