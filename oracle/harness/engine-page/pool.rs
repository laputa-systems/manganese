use std::fs::{self, File};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "charge_limits.rs"]
mod limits;
use limits::{PAGE, POOL, SESSION, capped, invalid};

pub(super) struct Charge(PathBuf);

fn session(group: &str) -> Option<PathBuf> {
    limits::session(group.strip_suffix("/manager\n")?)
}

impl Charge {
    pub(super) fn available_pool() -> io::Result<PathBuf> {
        let group = fs::read_to_string("/proc/self/cgroup")?;
        let root = session(&group).ok_or_else(invalid)?;
        capped(&root, SESSION)?;
        let parent = root.join("renderers");
        let limit = capped(&parent, POOL)?;
        let current = fs::read_to_string(parent.join("memory.current"))?;
        if limit.saturating_sub(current.trim().parse().map_err(|_| invalid())?) < PAGE {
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
        fs::write(charge.0.join("memory.max"), PAGE.to_string())?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_unified_manager_can_name_its_sibling_pool() {
        for entry in ["experimental/agent/demo_17", "laputa/manganese-1000"] {
            assert_eq!(session(&format!("0::/{entry}/manager\n")), Some(PathBuf::from("/sys/fs/cgroup").join(entry)));
        }
        for entry in ["0::/manager", "0:://wrong/manager", "0::/../manager", "0::/a/./manager",
                      "0::/wrong/manager/other", "0::/a/manager\n0::/b/manager", "1:memory:/a/manager"] {
            assert_eq!(session(&format!("{entry}\n")), None);
        }
    }
}
