//! Local fixture only. Pair a strict no-swap charge limit with a ceiling
//! on growth above the trusted engine's initial virtual reservations.

use rustix::process::{DumpableBehavior, Resource, Rlimit};
use std::path::{Path, PathBuf};
use std::{fs, io};

const LIMIT: u64 = 384 << 20;

fn invalid() -> io::Error {
    io::Error::other("expected a Threadripper agent-admit leaf with memory.max <= 384 MiB and memory.swap.max = 0")
}

fn read(path: impl AsRef<Path>) -> io::Result<String> {
    let path = path.as_ref();
    fs::read_to_string(path).map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

pub(super) fn peak(leaf: &Path) -> io::Result<u64> {
    let path = leaf.join("memory.peak");
    read(&path)?.trim().parse().map_err(|error| io::Error::new(
        io::ErrorKind::InvalidData, format!("{}: {error}", path.display())))
}

pub(super) fn budget() -> io::Result<PathBuf> {
    let groups = read("/proc/self/cgroup")?;
    let name = groups.trim_end().strip_prefix("0::/experimental/agent/").ok_or_else(invalid)?;
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
        return Err(invalid());
    }
    let path = PathBuf::from("/sys/fs/cgroup/experimental/agent").join(name);
    let memory = read(path.join("memory.max"))?;
    let swap = read(path.join("memory.swap.max"))?;
    if !matches!(memory.trim().parse::<u64>(), Ok(1..=LIMIT)) || swap.trim() != "0" { return Err(invalid()); }
    Ok(path)
}

pub(super) fn restrict(bytes: u64) -> io::Result<()> {
    budget()?;
    let status = read("/proc/self/status")?;
    let bad_size = || io::Error::new(io::ErrorKind::InvalidData, "/proc/self/status: missing or invalid VmSize");
    let kib = status.lines().find_map(|line| line.strip_prefix("VmSize:"))
        .and_then(|line| line.trim().strip_suffix(" kB"))
        .and_then(|value| value.parse::<u64>().ok()).ok_or_else(bad_size)?;
    let ceiling = kib.checked_mul(1024).and_then(|v| v.checked_add(LIMIT)).ok_or_else(bad_size)?;
    rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    for (resource, cap) in [
        (Resource::Core, 0), (Resource::As, ceiling), (Resource::Nofile, 12), (Resource::Fsize, bytes),
    ] {
        let value = Some(cap.min(rustix::process::getrlimit(resource).current.unwrap_or(cap)));
        rustix::process::setrlimit(resource, Rlimit { current: value, maximum: value })?;
    }
    rustix::thread::set_no_new_privs(true)?;
    let mut filter = sandbox::page_filter();
    let program = libc::sock_fprog {
        len: u16::try_from(filter.len()).map_err(io::Error::other)?,
        filter: filter.as_mut_ptr(),
    };
    // SAFETY: the kernel copies the program and its instructions synchronously.
    let result = unsafe {
        libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, libc::SECCOMP_FILTER_FLAG_TSYNC, &raw const program)
    };
    match result {
        0 => Ok(()),
        -1 => Err(io::Error::last_os_error()),
        _ => Err(io::Error::other("could not filter all worker threads")),
    }
}
