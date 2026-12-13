use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, BorrowedFd, RawFd};

use rustix::fs::{CWD, Mode, OFlags, RawDir, openat};
use rustix::io::{FdFlags, fcntl_getfd, fcntl_setfd};

pub(crate) fn mark_inherited_descriptors_close_on_exec() -> io::Result<()> {
    for_each_descriptor(|descriptor| {
        if descriptor <= libc::STDERR_FILENO { return Ok(()); }
        // SAFETY: the fork child has a private descriptor table. Nothing
        // closes the listed descriptor while the borrow is in use.
        let descriptor = unsafe { BorrowedFd::borrow_raw(descriptor) };
        let flags = fcntl_getfd(descriptor)?;
        if !flags.contains(FdFlags::CLOEXEC) {
            fcntl_setfd(descriptor, flags | FdFlags::CLOEXEC)?;
        }
        Ok(())
    })
}

pub(crate) fn for_each_descriptor(mut visit: impl FnMut(RawFd) -> io::Result<()>) -> io::Result<()> {
    let directory = openat(CWD, c"/proc/self/fd",
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW, Mode::empty())?;
    let mut bytes = [MaybeUninit::uninit(); 2048];
    let mut entries = RawDir::new(&directory, &mut bytes);
    while let Some(entry) = entries.next() {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." { continue; }
        let descriptor = name.to_str().ok().and_then(|name| name.parse::<RawFd>().ok())
            .ok_or(io::ErrorKind::InvalidData)?;
        if descriptor != directory.as_raw_fd() { visit(descriptor)?; }
    }
    Ok(())
}
