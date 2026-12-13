use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::OnceLock;

static ROLE_EXECUTABLE: OnceLock<File> = OnceLock::new();

/// Pins the running product executable for role re-execution.
///
/// Call this once in the browser process before starting any role children.
///
/// # Errors
///
/// Returns an error if the executable cannot be opened, or initialization has
/// already completed.
pub fn initialize_role_executable() -> io::Result<()> {
    let image = open_path("/proc/self/exe")?;
    let image = if is_musl_loader(&image)? {
        // Under `ld-musl-x86_64.so.1 <product>`, /proc/self/exe names the loader and argv[0] names the product.
        let path = std::env::args_os().next().ok_or_else(|| io::Error::other("missing product executable argument"))?;
        open_path(path)?
    } else { image };
    ROLE_EXECUTABLE.set(image).map_err(|_| io::Error::other("product executable is already initialized"))
}

fn open_path(path: impl rustix::path::Arg) -> io::Result<File> {
    Ok(File::from(rustix::fs::open(path, rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC, rustix::fs::Mode::empty())?))
}

fn is_musl_loader(image: &File) -> io::Result<bool> {
    let image = rustix::fs::fstat(image)?;
    match rustix::fs::stat("/lib/ld-musl-x86_64.so.1") {
        Ok(loader) => Ok((image.st_dev, image.st_ino) == (loader.st_dev, loader.st_ino)),
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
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
