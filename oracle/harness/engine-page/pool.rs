use std::fs::{self, File};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) struct Charge(PathBuf);

impl Charge {
    pub(super) fn reserve() -> io::Result<(Self, File)> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let group = fs::read_to_string("/proc/self/cgroup")?;
        let invalid = || io::Error::other("expected an admitted manager with a private renderer pool");
        let name = group.trim_end().strip_prefix("0::/experimental/agent/")
            .and_then(|s| s.strip_suffix("/manager")).ok_or_else(invalid)?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
            return Err(invalid());
        }
        let parent = PathBuf::from("/sys/fs/cgroup/experimental/agent").join(name).join("renderers");
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!("page-{}-{serial}", std::process::id()));
        fs::create_dir(&path)?;
        let charge = Self(path);
        fs::write(charge.0.join("memory.max"), "67108864")?;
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
