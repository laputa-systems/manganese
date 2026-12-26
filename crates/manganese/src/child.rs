use std::io;
use std::net::TcpStream;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair, sockopt};
use rustix::process::{DumpableBehavior, Resource, Rlimit};

use crate::interrupt;

pub enum Role {
    Page,
    Network(TcpStream),
}

pub struct Worker {
    pub socket: OwnedFd,
    child: Child,
    role: &'static str,
}

impl AsFd for Worker {
    fn as_fd(&self) -> BorrowedFd<'_> { self.socket.as_fd() }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.terminate();
        if let Err(error) = self.child.wait() {
            eprintln!("manganese: failed to reap {} {}: {error}", self.role, self.child.id());
        }
    }
}

impl Worker {
    #[cfg(test)]
    pub fn network_fixture(socket: OwnedFd, child: Child) -> Self {
        let worker = Self { socket, child, role: "--network" };
        rustix::io::ioctl_fionbio(&worker.socket, true).unwrap();
        worker
    }

    pub fn terminate(&mut self) {
        if let Err(error) = self.child.kill() {
            eprintln!("manganese: failed to stop {} {}: {error}", self.role, self.child.id());
        }
    }

    pub fn spawn(role: Role) -> io::Result<Self> {
        interrupt::checkpoint()?;
        let (role, output) = match role {
            Role::Page => ("--page", Stdio::null()),
            Role::Network(stream) => ("--network", Stdio::from(OwnedFd::from(stream))),
        };
        let (socket, remote) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
        rustix::io::ioctl_fionbio(&socket, true)?;
        // Linux keeps this link bound to the running binary across upgrades.
        let mut command = Command::new("/proc/self/exe");
        command.arg(role).env_clear().current_dir("/")
            .stdin(Stdio::from(remote)).stdout(output).stderr(Stdio::null());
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
        Ok(Self { socket, child, role })
    }

    pub async fn finish(mut self, deadline: Instant) -> io::Result<()> {
        loop {
            interrupt::checkpoint()?;
            if let Some(status) = self.child.try_wait()? {
                return if status.success() { Ok(()) } else { Err(io::Error::other(format!("{} exited with {status}", self.role))) };
            }
            if Instant::now() >= deadline { return Err(io::ErrorKind::TimedOut.into()); }
            smol::Timer::after(Duration::from_millis(1)).await;
        }
    }
}

pub fn channel() -> io::Result<io::Stdin> {
    let socket = io::stdin();
    if sockopt::socket_type(&socket)? != SocketType::SEQPACKET
        || sockopt::socket_domain(&socket)? != AddressFamily::UNIX {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(socket)
}

pub fn restrict(mut filter: Vec<libc::sock_filter>, files: u64, bytes: u64) -> io::Result<()> {
    rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    for (resource, limit) in [
        (Resource::Core, 0), (Resource::As, 384 << 20), (Resource::Nofile, files),
        (Resource::Fsize, bytes),
    ] {
        let old = rustix::process::getrlimit(resource);
        let value = Some(limit.min(old.current.unwrap_or(limit)));
        rustix::process::setrlimit(resource, Rlimit { current: value, maximum: value })?;
    }
    rustix::thread::set_no_new_privs(true)?;
    let program = libc::sock_fprog {
        len: u16::try_from(filter.len()).map_err(io::Error::other)?,
        filter: filter.as_mut_ptr(),
    };
    // SAFETY: the kernel copies the initialized filter while both it and program are live.
    let result = unsafe {
        libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, libc::SECCOMP_FILTER_FLAG_TSYNC, &raw const program)
    };
    if result == -1 { return Err(io::Error::last_os_error()); }
    if result != 0 { return Err(io::Error::other("could not filter all worker threads")); }
    Ok(())
}
