use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, RawFd};

use rustix::fs::{CWD, Mode, OFlags, RawDir, openat};

/// Close inherited descriptors other than standard input, output and error.
///
/// Call at a fresh role's exec entry before acquiring the role's resources.
/// Handles still queued on the control socket are outside the descriptor table.
///
/// # Safety
///
/// This must run in a single-threaded process with a genuine Linux procfs.
/// Every open descriptor above standard error must be unowned and unused by
/// Rust, foreign code and signal handlers.
///
/// # Errors
///
/// Returns an error if the descriptor directory cannot be opened or enumerated.
pub unsafe fn close_inherited_fds_except_stdio() -> io::Result<()> {
    let directory = openat(CWD, c"/proc/self/fd",
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW, Mode::empty())?;
    let mut bytes = [MaybeUninit::uninit(); 2048];
    let mut entries = RawDir::new(&directory, &mut bytes);
    let mut inherited = Vec::new();
    while let Some(entry) = entries.next() {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." { continue; }
        let descriptor = name.to_str().ok().and_then(|name| name.parse::<RawFd>().ok())
            .ok_or(io::ErrorKind::InvalidData)?;
        if descriptor > libc::STDERR_FILENO && descriptor != directory.as_raw_fd() {
            inherited.push(descriptor);
        }
    }
    for descriptor in inherited {
        // SAFETY: the caller owns the single-threaded startup boundary.
        // The listed descriptor is open, unclaimed and distinct from the scan descriptor.
        unsafe { rustix::io::close(descriptor) };
    }
    Ok(())
}
