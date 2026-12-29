use std::io;
use std::path::{Path, PathBuf};

pub(super) const SESSION: u64 = 384 << 20;
pub(super) const POOL: u64 = 256 << 20;
pub(super) const PAGE: u64 = 64 << 20;

pub(super) fn invalid() -> io::Error {
    io::Error::other("expected a bounded no-swap session with a private renderer pool")
}

pub(super) fn session(entry: &str) -> Option<PathBuf> {
    let path = entry.strip_prefix("0::/")?;
    if path.split('/').any(|part| part.is_empty()
        || !part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))) {
        return None;
    }
    Some(PathBuf::from("/sys/fs/cgroup").join(path))
}

pub(super) fn capped(path: &Path, limit: u64) -> io::Result<u64> {
    let memory = std::fs::read_to_string(path.join("memory.max"))?;
    let swap = std::fs::read_to_string(path.join("memory.swap.max"))?;
    let cap = memory.trim().parse::<u64>().map_err(|_| invalid())?;
    if cap == 0 || cap > limit || swap.trim() != "0" { return Err(invalid()); }
    Ok(cap)
}
