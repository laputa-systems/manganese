use std::fs::{self, File};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const POOL_LIMIT: u64 = 256 * 1024 * 1024;
const PAGE_LIMIT: u64 = 64 * 1024 * 1024;

pub(super) struct Charge(PathBuf);

impl Charge {
    pub(super) fn available_pool() -> io::Result<PathBuf> {
        let group = fs::read_to_string("/proc/self/cgroup")?;
        let invalid = || io::Error::other("expected an admitted manager with a private renderer pool");
        let name = group.trim_end().strip_prefix("0::/experimental/agent/")
            .and_then(|s| s.strip_suffix("/manager")).ok_or_else(invalid)?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
            return Err(invalid());
        }
        let parent = PathBuf::from("/sys/fs/cgroup/experimental/agent").join(name).join("renderers");
        let read = |field: &str| -> io::Result<u64> {
            fs::read_to_string(parent.join(field))?.trim().parse()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, field.to_owned()))
        };
        let limit = read("memory.max")?;
        if limit == 0 || limit > POOL_LIMIT || read("memory.swap.max")? != 0 {
            return Err(invalid());
        }
        if limit.saturating_sub(read("memory.current")?) < PAGE_LIMIT {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        Ok(parent)
    }

    pub(super) fn reserve() -> io::Result<(Self, File)> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let parent = Self::available_pool().map_err(|error| match error.kind() {
            io::ErrorKind::OutOfMemory => io::Error::new(error.kind(), "net::ERR_INSUFFICIENT_RESOURCES"),
            _ => error,
        })?;
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!("page-{}-{serial}", std::process::id()));
        fs::create_dir(&path)?;
        let charge = Self(path);
        fs::write(charge.0.join("memory.max"), PAGE_LIMIT.to_string())?;
        fs::write(charge.0.join("memory.swap.max"), "0")?;
        fs::write(charge.0.join("memory.oom.group"), "1")?;
        let procs = File::options().write(true).open(charge.0.join("cgroup.procs"))?;
        Ok((charge, procs))
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir(&self.0) {
            eprintln!("manganese: release renderer group {}: {error}", self.0.display());
        }
    }
}
