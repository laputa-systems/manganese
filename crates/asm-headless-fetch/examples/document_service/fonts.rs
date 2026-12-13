use std::ffi::CStr;
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, IntoRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static FONTS: OnceLock<Vec<(PathBuf, File)>> = OnceLock::new();

pub(super) fn prepare() -> io::Result<()> {
    let mut fonts = Vec::new();
    let entries = fs::read_dir("/proc/self/fd")?.collect::<io::Result<Vec<_>>>()?;
    for entry in entries {
        let path = entry.path();
        let target = match path.read_link() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        if target != Path::new("/memfd:manganese-font (deleted)") { continue; }
        let file = File::open(&path)?;
        let seals = libc::F_SEAL_SEAL | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE;
        // SAFETY: F_GET_SEALS reads flags from the borrowed descriptor without a third argument.
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) };
        if flags < 0 { return Err(io::Error::last_os_error()); }
        if flags & seals != seals {
            return Err(io::Error::other("unsealed renderer font"));
        }
        fonts.push((path, file));
    }
    if fonts.is_empty() { return Err(io::Error::other("missing embedded fonts")); }
    FONTS.set(fonts).map_err(|_| io::Error::other("renderer fonts already initialized"))
}

// SAFETY: the engine supplies a NUL-terminated path valid for the synchronous lookup.
#[unsafe(no_mangle)]
unsafe extern "C" fn manganese_renderer_font(path: *const libc::c_char) -> libc::c_int {
    let Some(fonts) = FONTS.get() else { return -1 };
    // SAFETY: the libc wrapper borrows its caller's live C string for this call.
    let path = unsafe { CStr::from_ptr(path) }.to_bytes();
    let Some((_, file)) = fonts.iter().find(|(name, _)| name.as_os_str().as_bytes() == path) else { return -1 };
    file.try_clone().map_or(-1, IntoRawFd::into_raw_fd)
}
