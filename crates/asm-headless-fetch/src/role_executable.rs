use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::OnceLock;

static ROLE_EXECUTABLE: OnceLock<File> = OnceLock::new();

/// Pins the product executable named by `argv[0]` for role re-execution.
///
/// Call this once in the browser process before starting any role children.
///
/// # Errors
///
/// Returns an error if `argv[0]` is missing, the executable cannot be opened,
/// or initialization has already completed.
pub fn initialize_role_executable() -> io::Result<()> {
    let path = std::env::args_os().next().ok_or_else(|| io::Error::other("missing product executable argument"))?;
    let descriptor = rustix::fs::open(path, rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC, rustix::fs::Mode::empty())?;
    ROLE_EXECUTABLE.set(File::from(descriptor)).map_err(|_| io::Error::other("product executable is already initialized"))
}

/// Returns the procfs path that selects the pinned product executable.
///
/// The path is valid only while this process retains the descriptor installed
/// by [`initialize_role_executable`].
///
/// # Errors
///
/// Returns an error if [`initialize_role_executable`] has not completed.
pub fn role_executable() -> io::Result<PathBuf> {
    let descriptor = ROLE_EXECUTABLE.get().ok_or_else(|| io::Error::other("product executable is not initialized"))?;
    Ok(format!("/proc/self/fd/{}", descriptor.as_raw_fd()).into())
}
