//! Deadline-bound file operations with a private working directory.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{self, Mode, OFlags};
use rustix::io::{Errno, Result};
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};

const DIRECTORY: OFlags = OFlags::DIRECTORY.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

mod retained_directory;
pub use retained_directory::RetainedDirectory;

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
        bounded(|| {
            self.enter()?;
            open_leaf(leaf, flags, mode)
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
            mkdir_leaf(leaf, mode)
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
            rename_leaf(from, to)
        })
    }
}

// The x86-64 appliance traces the non-at syscalls. Linux arm64 only has the at variants.
#[cfg(target_arch = "x86_64")]
fn mkdir_leaf(leaf: &CStr, mode: Mode) -> Result<()> {
    // SAFETY: leaf is NUL-terminated and the child has verified its private cwd.
    check(unsafe { libc::syscall(libc::SYS_mkdir, leaf.as_ptr(), mode.bits()) })
}

#[cfg(target_arch = "aarch64")]
fn mkdir_leaf(leaf: &CStr, mode: Mode) -> Result<()> {
    fs::mkdirat(fs::CWD, leaf, mode)
}

#[cfg(target_arch = "aarch64")]
fn rename_leaf(from: &CStr, to: &CStr) -> Result<()> {
    fs::renameat(fs::CWD, from, fs::CWD, to)
}

#[cfg(target_arch = "x86_64")]
fn rename_leaf(from: &CStr, to: &CStr) -> Result<()> {
    // SAFETY: both names are single NUL-terminated components of the verified cwd.
    check(unsafe { libc::syscall(libc::SYS_rename, from.as_ptr(), to.as_ptr()) })
}

fn open_leaf(leaf: &CStr, flags: OFlags, mode: Mode) -> Result<OwnedFd> {
    let flags = if flags.contains(OFlags::CREATE | OFlags::EXCL) {
        flags - OFlags::CLOEXEC - OFlags::NONBLOCK - OFlags::NOFOLLOW
    } else {
        flags | OFlags::NOFOLLOW
    };
    if flags & OFlags::ACCMODE == OFlags::RDONLY && !flags.contains(OFlags::DIRECTORY)
        && is_fifo(leaf)? {
        return Err(Errno::INVAL);
    }
    fs::open(leaf, flags, mode)
}

fn is_fifo(leaf: &CStr) -> Result<bool> {
    match leaf_mode(leaf) {
        Ok(mode) => Ok(fs::FileType::from_raw_mode(mode) == fs::FileType::Fifo),
        Err(Errno::NOENT) => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(target_arch = "aarch64")]
fn leaf_mode(leaf: &CStr) -> Result<libc::mode_t> {
    Ok(fs::statat(fs::CWD, leaf, fs::AtFlags::SYMLINK_NOFOLLOW)?.st_mode)
}

#[cfg(target_arch = "x86_64")]
fn leaf_mode(leaf: &CStr) -> Result<libc::mode_t> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: Linux x86-64 lstat writes one stat on success and leaf is NUL-terminated.
    if unsafe { libc::syscall(libc::SYS_lstat, leaf.as_ptr(), stat.as_mut_ptr()) } < 0 {
        return Err(last_error());
    }
    // SAFETY: lstat initialized the result.
    Ok(unsafe { stat.assume_init() }.st_mode)
}

fn last_error() -> Errno {
    Errno::from_io_error(&io::Error::last_os_error()).unwrap_or(Errno::IO)
}

#[cfg(target_arch = "x86_64")]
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
    let child = spawn(|socket| respond(socket, operation()))?;
    let ready = wait_ready(&child.socket, deadline);
    if ready.is_err() { child.terminate(); }
    let status = child.reap();
    ready?;
    status?;
    receive(&child.socket)
}

#[derive(Debug)]
struct Child {
    pid: libc::pid_t,
    socket: UnixStream,
}

impl Child {
    fn terminate(&self) {
        // SAFETY: this child has not been reaped and its PID cannot be reused.
        unsafe { libc::kill(self.pid, libc::SIGKILL); }
    }

    fn reap(&self) -> Result<()> {
        let mut status = 0;
        rustix::io::retry_on_intr(|| {
            // SAFETY: status is writable and pid names exactly this child.
            if unsafe { libc::waitpid(self.pid, &raw mut status, 0) } < 0 { Err(last_error()) } else { Ok(()) }
        })?;
        if status != 0 { return Err(Errno::IO); }
        Ok(())
    }
}

fn spawn(run: impl FnOnce(&UnixStream) -> bool) -> Result<Child> {
    let (reader, writer) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
    let writer = UnixStream::from(writer);
    #[cfg(target_arch = "x86_64")]
    // SAFETY: only preallocated, signal-safe file and socket operations run in the child.
    // The private cwd is discarded by _exit without unwinding the forked Rust stack.
    let pid = unsafe { libc::syscall(libc::SYS_fork) } as libc::pid_t;
    #[cfg(target_arch = "aarch64")]
    // SAFETY: SIGCHLD alone copies memory, the descriptor table and cwd. A null stack selects the
    // child's copy of this stack. No pointers are used and only signal-safe operations follow.
    let pid = unsafe {
        libc::syscall(libc::SYS_clone, libc::SIGCHLD as libc::c_ulong, 0usize, 0usize, 0usize, 0usize)
    } as libc::pid_t;
    if pid < 0 { return Err(last_error()); }
    if pid == 0 {
        drop(reader);
        let success = run(&writer);
        // SAFETY: terminate only the fork child.
        unsafe { libc::_exit(i32::from(!success)) }
    }
    Ok(Child { pid, socket: UnixStream::from(reader) })
}

fn respond<T: Reply>(writer: &UnixStream, result: Result<T>) -> bool {
    let status = result.as_ref().err().map_or(0, |e| e.raw_os_error()).to_ne_bytes();
    let sent = match result.as_ref().ok().and_then(Reply::descriptor) {
        Some(fd) => crate::send_with_descriptor(writer, &status, fd).ok(),
        None => rustix::net::send(writer, &status, rustix::net::SendFlags::NOSIGNAL).ok(),
    };
    sent == Some(status.len())
}

fn wait_ready(reader: &UnixStream, deadline: Instant) -> Result<()> {
    loop {
        let remaining = deadline.checked_duration_since(Instant::now()).ok_or(Errno::TIMEDOUT)?;
        let timeout = remaining.try_into().map_err(|_| Errno::INVAL)?;
        let mut fds = [PollFd::new(reader, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Err(Errno::INTR) => continue,
            Ok(0) => return Err(Errno::TIMEDOUT),
            result => return result.map(|_| ()),
        }
    }
}

fn receive<T: Reply>(reader: &UnixStream) -> Result<T> {
    let mut bytes = [0; 4];
    let (count, fd) = crate::receive_with_descriptor(reader, &mut bytes).map_err(|_| Errno::IO)?;
    if count != bytes.len() { return Err(Errno::IO); }
    let error = i32::from_ne_bytes(bytes);
    if error != 0 { return Err(Errno::from_raw_os_error(error)); }
    T::decode(fd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaf_operations_preserve_cwd_and_reject_special_files() -> io::Result<()> {
        let cwd = std::env::current_dir()?;
        let root = std::env::temp_dir().join(format!("file-leaves-{}", std::process::id()));
        std::fs::create_dir(&root)?;
        let pin = walk(None, &root)?;
        let parent = Parent::new(&root, pin.as_fd())?;
        parent.mkdir(c"folder", Mode::RWXU)?;
        assert!(root.join("folder").is_dir());
        assert_eq!(parent.mkdir(c"folder", Mode::RWXU), Err(Errno::EXIST));
        assert_eq!(parent.mkdir(c"", Mode::RWXU), Err(Errno::INVAL));
        let max_leaf = CString::new(vec![b'x'; 255])?;
        parent.mkdir(&max_leaf, Mode::RWXU)?;
        let too_long = CString::new(vec![b'x'; 256])?;
        assert_eq!(parent.mkdir(&too_long, Mode::RWXU), Err(Errno::NAMETOOLONG));

        let mut file = File::from(parent.open(c"\xff", OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL, Mode::RWXU)?);
        std::io::Write::write_all(&mut file, b"new")?;
        drop(file);
        std::fs::write(root.join("target"), b"old")?;
        std::os::unix::fs::symlink("target", root.join("link"))?;
        let read = |leaf| parent.open(leaf, OFlags::RDONLY, Mode::empty());
        assert_eq!(read(c"link").unwrap_err(), Errno::LOOP);
        parent.rename(c"\xff", c"link")?;
        assert_eq!(std::fs::read(root.join("target"))?, b"old");
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut File::from(read(c"link")?), &mut bytes)?;
        assert_eq!(bytes, b"new");
        assert_eq!(read(c"\xff").unwrap_err(), Errno::NOENT);

        fs::mkfifoat(&pin, c"pipe", Mode::RWXU)?;
        assert_eq!(read(c"pipe").unwrap_err(), Errno::INVAL);
        let deadline = Instant::now() + Duration::from_millis(100);
        let blocked = execute(deadline, || fs::openat(&pin, c"pipe", OFlags::RDONLY, Mode::empty()));
        assert_eq!(blocked.unwrap_err(), Errno::TIMEDOUT);
        assert_eq!(std::env::current_dir()?, cwd);
        std::fs::remove_dir_all(root)
    }

    #[test]
    fn retained_directory_follows_the_pin_after_replacement() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("retained-parent-{}", std::process::id()));
        let current = root.join("current");
        let moved = root.join("moved");
        std::fs::create_dir_all(current.join("index-dir"))?;
        let pin = walk(None, &current)?;
        let directory = RetainedDirectory::new(Parent::new(&current, pin.as_fd())?)?;
        std::fs::rename(&current, &moved)?;
        std::fs::create_dir(&current)?;
        std::fs::write(current.join("entry"), b"decoy")?;
        std::os::unix::fs::symlink(&current, moved.join("link"))?;
        assert!(directory.open_directory(c"link").is_err());
        assert_eq!(directory.rename(c"entry", c"../escape"), Err(Errno::INVAL));
        let index = directory.open_directory(c"index-dir")?;
        assert_eq!(fs::fstat(index)?.st_ino, fs::stat(moved.join("index-dir"))?.st_ino);
        let fd = directory.open(c"stage", OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY, Mode::RWXU)?;
        std::io::Write::write_all(&mut File::from(fd), b"cached")?;
        directory.rename(c"stage", c"entry")?;
        let mut entry = File::from(directory.open(c"entry", OFlags::RDONLY, Mode::empty())?);
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes)?;
        assert_eq!(bytes, b"cached");
        assert_eq!(std::fs::read(current.join("entry"))?, b"decoy");
        drop(directory);
        std::fs::remove_dir_all(root)
    }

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
