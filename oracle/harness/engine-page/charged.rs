//! Local fixture only. Pair a strict no-swap charge limit with a ceiling
//! on growth above the trusted engine's initial virtual reservations.

use rustix::process::{DumpableBehavior, Resource, Rlimit};
use std::path::{Path, PathBuf};
use std::{fs, io};

const LIMIT: u64 = 384 << 20;
const POOL: u64 = 256 << 20;
const PAGE: u64 = 64 << 20;

pub(super) struct Budget {
    path: PathBuf,
    growth: u64,
}

fn invalid() -> io::Error {
    io::Error::other("expected a Threadripper no-swap leaf up to 384 MiB, optionally with a 256 MiB pool and 64 MiB page")
}

fn read(path: impl AsRef<Path>) -> io::Result<String> {
    let path = path.as_ref();
    fs::read_to_string(path).map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

#[cfg(not(feature = "embedded"))]
pub(super) fn peak(leaf: &Budget) -> io::Result<u64> {
    let path = leaf.path.join("memory.peak");
    read(&path)?.trim().parse().map_err(|error| io::Error::new(
        io::ErrorKind::InvalidData, format!("{}: {error}", path.display())))
}

fn capped(path: &Path, limit: u64) -> io::Result<()> {
    let memory = read(path.join("memory.max"))?;
    let swap = read(path.join("memory.swap.max"))?;
    let cap = memory.trim().parse::<u64>().map_err(|_| invalid())?;
    if cap == 0 || cap > limit || swap.trim() != "0" { return Err(invalid()); }
    Ok(())
}

pub(super) fn budget() -> io::Result<Budget> {
    let groups = read("/proc/self/cgroup")?;
    let name = groups.trim_end().strip_prefix("0::/experimental/agent/").ok_or_else(invalid)?;
    let mut names = name.split('/');
    let label = names.next().ok_or_else(invalid)?;
    let valid = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    if !valid(label) { return Err(invalid()); }
    let path = PathBuf::from("/sys/fs/cgroup/experimental/agent").join(label);
    let budget = match (names.next(), names.next(), names.next()) {
        (None, None, None) if !cfg!(feature = "embedded") => Budget { path, growth: LIMIT },
        (Some("renderers"), Some(page), None) if page.starts_with("page-") && valid(page) => {
            capped(&path, LIMIT)?;
            let pool = path.join("renderers");
            capped(&pool, POOL)?;
            let path = pool.join(page);
            if read(path.join("memory.oom.group"))?.trim() != "1" { return Err(invalid()); }
            Budget { path, growth: PAGE }
        }
        _ => return Err(invalid()),
    };
    capped(&budget.path, budget.growth)?;
    Ok(budget)
}

pub(super) fn restrict(bytes: u64) -> io::Result<()> {
    let limit = budget()?;
    let status = read("/proc/self/status")?;
    #[cfg(feature = "embedded")]
    if !status.lines().any(|line| line.strip_prefix("Threads:").is_some_and(|n| n.trim() == "1")) {
        return Err(io::Error::other("expected a single page thread before confinement"));
    }
    let bad_size = || io::Error::new(io::ErrorKind::InvalidData, "/proc/self/status: missing or invalid VmSize");
    let kib = status.lines().find_map(|line| line.strip_prefix("VmSize:"))
        .and_then(|line| line.trim().strip_suffix(" kB"))
        .and_then(|value| value.parse::<u64>().ok()).ok_or_else(bad_size)?;
    let startup = kib.checked_mul(1024).ok_or_else(bad_size)?;
    // This pin reserves 80 GiB for LibGC, 16 GiB for parsing and 1200 MiB for block metadata.
    if limit.growth == PAGE && !((96 << 30)..=((98 << 30) - PAGE)).contains(&startup) {
        return Err(io::Error::other("unexpected engine startup reservation"));
    }
    let ceiling = startup.checked_add(limit.growth).ok_or_else(bad_size)?;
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
        0 if limit.growth == PAGE => check_reservations(),
        0 => Ok(()),
        -1 => Err(io::Error::last_os_error()),
        _ => Err(io::Error::other("could not filter all worker threads")),
    }
}

fn check_reservations() -> io::Result<()> {
    for bytes in [4096, PAGE as usize + (1 << 20)] {
        // SAFETY: the kernel chooses the address for this private, inaccessible reservation.
        let mapping = unsafe {
            libc::mmap(std::ptr::null_mut(), bytes, libc::PROT_NONE,
                       libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE, -1, 0)
        };
        if mapping == libc::MAP_FAILED {
            let error = io::Error::last_os_error();
            if bytes > PAGE as usize && error.raw_os_error() == Some(libc::ENOMEM) { return Ok(()); }
            return Err(error);
        }
        // SAFETY: this call exclusively owns the live mapping of exactly this size.
        if unsafe { libc::munmap(mapping, bytes) } != 0 { return Err(io::Error::last_os_error()); }
    }
    Err(io::Error::other("renderer exceeded its virtual growth limit"))
}
