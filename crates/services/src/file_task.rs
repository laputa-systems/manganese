//! Deadline-bound file operations with a private working directory.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{self, Mode, OFlags};
use rustix::io::{Errno, Result};
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};

const DIRECTORY: OFlags = OFlags::DIRECTORY.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

/// A directory path and the descriptor whose identity must match before use.
#[derive(Debug)]
pub struct Parent<'a> {
    path: CString,
    pin: BorrowedFd<'a>,
}

impl<'a> Parent<'a> {
    /// Pairs an absolute path with its existing pin.
    ///
    /// # Errors
    /// Rejects relative paths and embedded NULs.
    pub fn new(path: &Path, pin: BorrowedFd<'a>) -> Result<Self> {
        if !path.is_absolute() { return Err(Errno::INVAL); }
        Ok(Self { path: name(path)?, pin })
    }

    fn enter(&self) -> Result<()> {
        Self::enter_relative(&self.path, self.pin)
    }

    fn enter_relative(path: &CStr, pin: BorrowedFd<'_>) -> Result<()> {
        // SAFETY: this child has its own cwd and the path is NUL-terminated.
        if unsafe { libc::chdir(path.as_ptr()) } < 0 { return Err(last_error()); }
        let actual = fs::fstat(fs::openat(fs::CWD, c".", DIRECTORY, Mode::empty())?)?;
        let expected = fs::fstat(pin)?;
        if (actual.st_dev, actual.st_ino) != (expected.st_dev, expected.st_ino) {
            return Err(Errno::STALE);
        }
        Ok(())
    }

    /// Opens one leaf without following symlinks and returns a close-on-exec descriptor.
    ///
    /// # Errors
    /// Returns the identity, deadline or file operation error.
    pub fn open(&self, leaf: &CStr, flags: OFlags, mode: Mode) -> Result<OwnedFd> {
        check_leaf(leaf)?;
        let flags = if flags.contains(OFlags::CREATE | OFlags::EXCL) {
            flags - OFlags::CLOEXEC - OFlags::NONBLOCK - OFlags::NOFOLLOW
        } else {
            flags | OFlags::NOFOLLOW
        };
        bounded(|| {
            self.enter()?;
            if flags & OFlags::ACCMODE == OFlags::RDONLY && !flags.contains(OFlags::DIRECTORY)
                && is_fifo(leaf)? {
                return Err(Errno::INVAL);
            }
            fs::open(leaf, flags, mode)
        })
    }

    /// Creates one child directory.
    ///
    /// # Errors
    /// Returns the identity, deadline or directory creation error.
    pub fn mkdir(&self, leaf: &CStr, mode: Mode) -> Result<()> {
        check_leaf(leaf)?;
        bounded(|| {
            self.enter()?;
            // SAFETY: leaf is NUL-terminated and the child has verified its private cwd.
            check(unsafe { libc::syscall(libc::SYS_mkdir, leaf.as_ptr(), mode.bits()) })
        })
    }

    /// Atomically renames one child within this directory.
    ///
    /// # Errors
    /// Returns the identity, deadline or rename error.
    pub fn rename(&self, from: &CStr, to: &CStr) -> Result<()> {
        check_leaf(from)?;
        check_leaf(to)?;
        bounded(|| {
            self.enter()?;
            // SAFETY: both names are single NUL-terminated components of the verified cwd.
            check(unsafe { libc::syscall(libc::SYS_rename, from.as_ptr(), to.as_ptr()) })
        })
    }
}

fn is_fifo(leaf: &CStr) -> Result<bool> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: Linux x86-64 lstat writes one stat on success and leaf is NUL-terminated.
    if unsafe { libc::syscall(libc::SYS_lstat, leaf.as_ptr(), stat.as_mut_ptr()) } < 0 {
        return match last_error() {
            Errno::NOENT => Ok(false),
            error => Err(error),
        };
    }
    // SAFETY: lstat initialized the result.
    Ok(unsafe { stat.assume_init() }.st_mode & libc::S_IFMT == libc::S_IFIFO)
}

fn last_error() -> Errno {
    Errno::from_io_error(&io::Error::last_os_error()).unwrap_or(Errno::IO)
}

fn check(result: libc::c_long) -> Result<()> {
    if result < 0 { Err(last_error()) } else { Ok(()) }
}

fn check_leaf(leaf: &CStr) -> Result<()> {
    if matches!(leaf.to_bytes(), b"" | b"." | b"..") || leaf.to_bytes().contains(&b'/') {
        return Err(Errno::INVAL);
    }
    Ok(())
}

fn name(path: &Path) -> Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| Errno::INVAL)
}

/// Walks normal components from a pinned parent, or from / for an absolute path.
///
/// # Errors
/// Rejects parent traversal, symlinks, stale pins and failed directory operations.
pub fn walk(parent: Option<Parent<'_>>, path: &Path) -> Result<OwnedFd> {
    if path.is_absolute() != parent.is_none() { return Err(Errno::INVAL); }
    let names = path.iter().skip(usize::from(path.is_absolute())).map(|part| {
        let part = name(Path::new(part))?;
        check_leaf(&part)?;
        Ok(part)
    }).collect::<Result<Vec<_>>>()?;
    bounded(|| {
        if let Some(parent) = &parent { parent.enter()?; }
        let start = if parent.is_none() { c"/" } else { c"." };
        let mut dir = fs::openat(fs::CWD, start, DIRECTORY, Mode::empty())?;
        let mut previous = start;
        for part in &names {
            Parent::enter_relative(previous, dir.as_fd())?;
            dir = fs::openat(fs::CWD, part.as_c_str(), DIRECTORY, Mode::empty()).map_err(|error| {
                if error == Errno::NOTDIR && fs::lstat(part.as_c_str()).is_ok_and(|stat|
                    fs::FileType::from_raw_mode(stat.st_mode) == fs::FileType::Symlink) {
                    Errno::LOOP
                } else { error }
            })?;
            previous = part;
        }
        Ok(dir)
    })
}

/// Access modes used during database startup.
#[derive(Clone, Copy, Debug)]
pub enum DatabaseMode {
    ReadOnly,
    ReadWrite,
    OpenOrCreate,
}

/// Opens a database or sidecar without letting a conflicting lease outlive startup.
///
/// # Errors
/// Returns the open error or a timeout after killing and reaping a blocked opener.
pub fn open_database(path: &str, mode: DatabaseMode, deadline: Instant) -> io::Result<File> {
    let path = CString::new(path)?;
    let flags = OFlags::CLOEXEC | match mode {
        DatabaseMode::ReadOnly => OFlags::RDONLY,
        DatabaseMode::ReadWrite => OFlags::RDWR,
        DatabaseMode::OpenOrCreate => OFlags::RDWR | OFlags::CREATE,
    };
    let fd = execute(deadline, || fs::open(path.as_c_str(), flags, Mode::from_bits_truncate(0o666)))?;
    Ok(fd.into())
}

trait Reply: Sized {
    fn descriptor(&self) -> Option<BorrowedFd<'_>>;
    fn decode(fd: Option<OwnedFd>) -> Result<Self>;
}

impl Reply for OwnedFd {
    fn descriptor(&self) -> Option<BorrowedFd<'_>> { Some(self.as_fd()) }
    fn decode(fd: Option<OwnedFd>) -> Result<Self> { fd.ok_or(Errno::IO) }
}

impl Reply for () {
    fn descriptor(&self) -> Option<BorrowedFd<'_>> { None }
    fn decode(fd: Option<OwnedFd>) -> Result<Self> { if fd.is_none() { Ok(()) } else { Err(Errno::IO) } }
}

fn bounded<T: Reply>(operation: impl Fn() -> Result<T>) -> Result<T> {
    execute(Instant::now() + Duration::from_secs(10), operation)
}

fn execute<T: Reply>(deadline: Instant, operation: impl Fn() -> Result<T>) -> Result<T> {
    if Instant::now() >= deadline { return Err(Errno::TIMEDOUT); }
    let (reader, writer) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
    let reader = std::os::unix::net::UnixStream::from(reader);
    let writer = std::os::unix::net::UnixStream::from(writer);
    // SAFETY: only preallocated, signal-safe file and socket operations run in the child.
    // The private cwd is discarded by _exit without unwinding the forked Rust stack.
    let pid = unsafe { libc::syscall(libc::SYS_fork) } as libc::pid_t;
    if pid < 0 { return Err(last_error()); }
    if pid == 0 {
        let result = operation();
        let status = result.as_ref().err().map_or(0, |e| e.raw_os_error()).to_ne_bytes();
        let sent = match result.as_ref().ok().and_then(Reply::descriptor) {
            Some(fd) => crate::send_with_descriptor(&writer, &status, fd).ok(),
            None => rustix::net::send(&writer, &status, rustix::net::SendFlags::NOSIGNAL).ok(),
        };
        // SAFETY: terminate only the fork child.
        unsafe { libc::_exit(i32::from(sent != Some(status.len()))) }
    }
    drop(writer);
    let ready = loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else { break Err(Errno::TIMEDOUT) };
        let timeout = remaining.try_into().map_err(|_| Errno::INVAL);
        let mut fds = [PollFd::new(&reader, PollFlags::IN)];
        match timeout.and_then(|t| poll(&mut fds, Some(&t))) {
            Err(Errno::INTR) => continue,
            Ok(0) => break Err(Errno::TIMEDOUT),
            result => break result,
        }
    };
    if ready.is_err() {
        // SAFETY: pid names our unreaped child.
        unsafe { libc::kill(pid, libc::SIGKILL); }
    }
    let mut status = 0;
    rustix::io::retry_on_intr(|| {
        // SAFETY: status is writable and pid names exactly the child above.
        if unsafe { libc::waitpid(pid, &raw mut status, 0) } < 0 { Err(last_error()) } else { Ok(()) }
    })?;
    ready?;
    if status != 0 { return Err(Errno::IO); }
    let mut bytes = [0; 4];
    let (count, fd) = crate::receive_with_descriptor(&reader, &mut bytes).map_err(|_| Errno::IO)?;
    if count != bytes.len() { return Err(Errno::IO); }
    let error = i32::from_ne_bytes(bytes);
    if error != 0 { return Err(Errno::from_raw_os_error(error)); }
    T::decode(fd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaced_parent_cannot_redirect_a_mutation() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("pinned-parent-{}", std::process::id()));
        std::fs::create_dir(&root)?;
        let old = root.join("old");
        let current = root.join("current");
        std::fs::create_dir(&current)?;
        let pin = walk(None, &current)?;
        let parent = Parent::new(&current, pin.as_fd())?;
        std::fs::rename(&current, &old)?;
        std::fs::create_dir(&current)?;
        assert_eq!(parent.mkdir(c"escape", Mode::RWXU), Err(Errno::STALE));
        assert_eq!(parent.mkdir(c"../escape", Mode::RWXU), Err(Errno::INVAL));
        std::fs::remove_dir(current)?;
        std::fs::remove_dir(old)?;
        std::fs::remove_dir(root)
    }
}
