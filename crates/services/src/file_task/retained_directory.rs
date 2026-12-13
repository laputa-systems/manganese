use std::ffi::CStr;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rustix::fs::{self, Mode, OFlags};
use rustix::io::{Errno, Result, retry_on_intr};
use rustix::net::{SendFlags, send};

use super::{Child, DIRECTORY, Parent, Reply, check_leaf, open_leaf, receive, rename_leaf, respond, spawn, wait_ready};

const OPEN: u8 = 1;
const RENAME: u8 = 2;
const DIRECTORY_OPEN: u8 = 3;
const HEADER: usize = 9;
const LIMIT: usize = HEADER + 2 * libc::PATH_MAX as usize;

/// A verified private cwd for a grant that must survive a directory rename.
/// The appliance has chdir and rename but lacks fchdir and renameat.
/// One broker serves the grant serially. Overlapping requests return EBUSY.
#[derive(Debug)]
pub struct RetainedDirectory {
    child: Mutex<Result<Worker>>,
}

#[derive(Debug)]
struct Worker(Child);

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.socket.shutdown(std::net::Shutdown::Both);
        let _ = self.0.reap();
    }
}

impl RetainedDirectory {
    /// Enters the pinned directory before publishing the grant.
    ///
    /// # Errors
    /// Returns the fork, identity check, descriptor sweep or deadline error.
    pub fn new(parent: Parent<'_>) -> Result<Self> {
        let child = spawn(|socket| {
            let entered = parent.enter().and_then(|()| {
                crate::exec_fds::for_each_descriptor(|fd| {
                    if fd != socket.as_raw_fd() {
                        // SAFETY: only the private child table is affected. The child
                        // uses only its socket after entry and exits without unwinding.
                        unsafe { libc::close(fd); }
                    }
                    Ok(())
                }).map_err(|_| Errno::IO)
            });
            respond(socket, entered) && entered.is_ok() && serve(socket)
        })?;
        let directory = Self { child: Mutex::new(Ok(Worker(child))) };
        directory.exchange::<()>(&[])?;
        Ok(directory)
    }

    /// Opens a single leaf without following symlinks.
    ///
    /// # Errors
    /// Rejects traversal and returns the file or transport error.
    pub fn open(&self, leaf: &CStr, flags: OFlags, mode: Mode) -> Result<OwnedFd> {
        self.request(OPEN, flags, mode, leaf, None)
    }

    /// Opens one directory component without following symlinks.
    ///
    /// # Errors
    /// Rejects traversal and returns the directory or transport error.
    pub fn open_directory(&self, leaf: &CStr) -> Result<OwnedFd> {
        self.request(DIRECTORY_OPEN, DIRECTORY, Mode::empty(), leaf, None)
    }

    /// Atomically replaces a leaf within this directory.
    ///
    /// # Errors
    /// Rejects traversal and returns the rename or transport error.
    pub fn rename(&self, from: &CStr, to: &CStr) -> Result<()> {
        self.request(RENAME, OFlags::empty(), Mode::empty(), from, Some(to))
    }

    fn request<T: Reply>(&self, op: u8, flags: OFlags, mode: Mode, leaf: &CStr, dest: Option<&CStr>) -> Result<T> {
        check_leaf(leaf)?;
        if let Some(to) = dest { check_leaf(to)?; }
        if leaf.to_bytes_with_nul().len() > libc::PATH_MAX as usize
            || dest.is_some_and(|to| to.to_bytes_with_nul().len() > libc::PATH_MAX as usize) {
            return Err(Errno::NAMETOOLONG);
        }
        let mut bytes = vec![op];
        bytes.extend(flags.bits().to_ne_bytes());
        bytes.extend(mode.bits().to_ne_bytes());
        bytes.extend(leaf.to_bytes_with_nul());
        if let Some(to) = dest { bytes.extend(to.to_bytes_with_nul()); }
        self.exchange(&bytes)
    }

    fn exchange<T: Reply>(&self, request: &[u8]) -> Result<T> {
        let worker = {
            let mut slot = self.child.lock().map_err(|_| Errno::IO)?;
            if let Err(error) = &*slot { return Err(*error); }
            std::mem::replace(&mut *slot, Err(Errno::BUSY))?
        };
        let child = &worker.0;
        let ready = if request.is_empty() { Ok(()) } else {
            retry_on_intr(|| send(&child.socket, request, SendFlags::NOSIGNAL))
                .and_then(|n| if n == request.len() { Ok(()) } else { Err(Errno::IO) })
        };
        if let Err(error) = ready.and_then(|()| wait_ready(&child.socket, Instant::now() + Duration::from_secs(10))) {
            child.terminate();
            *self.child.lock().map_err(|_| Errno::IO)? = Err(error);
            return Err(error);
        }
        let result = receive(&child.socket);
        *self.child.lock().map_err(|_| Errno::IO)? = Ok(worker);
        result
    }
}

fn serve(socket: &UnixStream) -> bool {
    let mut bytes = [0; LIMIT];
    loop {
        let count = match retry_on_intr(|| rustix::io::read(socket, &mut bytes[..])) {
            Ok(0) => return true,
            Ok(n) if n > HEADER => n,
            _ => return false,
        };
        let names = &bytes[HEADER..count];
        let Ok(leaf) = CStr::from_bytes_until_nul(names) else { return false };
        let sent = match bytes[0] {
            OPEN => {
                let flags = OFlags::from_bits_retain(u32::from_ne_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]));
                let mode = Mode::from_bits_retain(u32::from_ne_bytes([bytes[5], bytes[6], bytes[7], bytes[8]]));
                respond(socket, open_leaf(leaf, flags, mode))
            }
            DIRECTORY_OPEN => respond(socket, fs::openat(fs::CWD, leaf, DIRECTORY, Mode::empty())),
            RENAME => {
                let Ok(to) = CStr::from_bytes_with_nul(&names[leaf.to_bytes_with_nul().len()..]) else { return false };
                respond(socket, rename_leaf(leaf, to))
            }
            _ => return false,
        };
        if !sent { return false; }
    }
}
