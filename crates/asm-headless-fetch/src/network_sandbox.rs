use std::io;
use std::mem::{offset_of, size_of};
use std::net::{SocketAddr, TcpStream};
use std::os::fd::OwnedFd;
use std::sync::OnceLock;

#[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_pointer_width = "64")))]
compile_error!("the network sandbox requires Linux x86-64");

use libc::{
    AF_INET, AF_INET6, AF_UNIX, BPF_ABS, BPF_ALU, BPF_AND, BPF_JEQ, BPF_JMP, BPF_JSET, BPF_K, BPF_LD,
    BPF_RET, BPF_W, EPERM, IPPROTO_TCP, IPPROTO_UDP, SECCOMP_FILTER_FLAG_TSYNC, SECCOMP_RET_ALLOW,
    SECCOMP_RET_ERRNO, SECCOMP_RET_KILL_PROCESS, SECCOMP_RET_TRAP, SECCOMP_SET_MODE_FILTER, SOCK_CLOEXEC,
    SOCK_DGRAM, SOCK_NONBLOCK, SOCK_STREAM, SYS_execve, SYS_execveat, SYS_seccomp, SYS_socket,
    seccomp_data, sock_filter, sock_fprog,
};
use rustix::event::epoll;
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::net::{AddressFamily, SocketType, ipproto, socket};

const AUDIT_ARCH_X86_64: u32 = 0xc000_003e;
const X32_SYSCALL_BIT: u32 = 0x4000_0000;
const TYPE_MASK: u32 = !(SOCK_CLOEXEC as u32 | SOCK_NONBLOCK as u32);
const ARCH: u32 = offset_of!(seccomp_data, arch) as u32;
const SYSCALL: u32 = offset_of!(seccomp_data, nr) as u32;

const fn arg(index: u32) -> u32 { offset_of!(seccomp_data, args) as u32 + index * size_of::<u64>() as u32 }

const fn operation(code: u32, k: u32) -> sock_filter {
    sock_filter { code: code as u16, jt: 0, jf: 0, k }
}

const fn load(offset: u32) -> sock_filter { operation(BPF_LD | BPF_W | BPF_ABS, offset) }

const fn result(action: u32) -> sock_filter { operation(BPF_RET | BPF_K, action) }

const fn equal(value: u32, at: u8, yes: u8, no: u8) -> sock_filter {
    sock_filter { code: (BPF_JMP | BPF_JEQ | BPF_K) as u16, jt: yes - at - 1, jf: no - at - 1, k: value }
}

const UNIX: u8 = 13;
const INET: u8 = 25;
const TCP_PROTOCOL: u8 = 31;
const UDP_PROTOCOL: u8 = 35;
const DEFAULT_PROTOCOL: u8 = 39;
const ALLOW: u8 = 40;
const TRAP: u8 = 41;
const DENY_EXEC: u8 = 42;

// Chromium 156.0.8078.79 Linux network and baseline policy decisions for sockets and exec.
const NETWORK_PREFIX: [sock_filter; 45] = [
    load(ARCH),
    equal(AUDIT_ARCH_X86_64, 1, 3, 2),
    result(SECCOMP_RET_KILL_PROCESS),
    load(SYSCALL),
    sock_filter { code: (BPF_JMP | BPF_JSET | BPF_K) as u16, jt: 0, jf: 1, k: X32_SYSCALL_BIT },
    result(SECCOMP_RET_KILL_PROCESS),
    equal(SYS_socket as u32, 6, 8, 7),
    equal(SYS_execve as u32, 7, DENY_EXEC, 43),
    load(arg(0) + 4),
    equal(0, 9, 10, TRAP),
    load(arg(0)),
    equal(AF_UNIX as u32, 11, UNIX, 12),
    equal(AF_INET as u32, 12, INET, 24),
    load(arg(1) + 4),
    equal(0, 14, 15, TRAP),
    load(arg(1)),
    operation(BPF_ALU | BPF_AND | BPF_K, TYPE_MASK),
    equal(SOCK_DGRAM as u32, 17, 18, 19),
    result(SECCOMP_RET_ERRNO | EPERM as u32),
    equal(SOCK_STREAM as u32, 19, 20, TRAP),
    load(arg(2) + 4),
    equal(0, 21, 22, TRAP),
    load(arg(2)),
    equal(0, 23, ALLOW, TRAP),
    equal(AF_INET6 as u32, 24, INET, TRAP),
    load(arg(1) + 4),
    equal(0, 26, 27, TRAP),
    load(arg(1)),
    operation(BPF_ALU | BPF_AND | BPF_K, TYPE_MASK),
    equal(SOCK_STREAM as u32, 29, TCP_PROTOCOL, 30),
    equal(SOCK_DGRAM as u32, 30, UDP_PROTOCOL, TRAP),
    load(arg(2) + 4),
    equal(0, 32, 33, TRAP),
    load(arg(2)),
    equal(IPPROTO_TCP as u32, 34, ALLOW, DEFAULT_PROTOCOL),
    load(arg(2) + 4),
    equal(0, 36, 37, TRAP),
    load(arg(2)),
    equal(IPPROTO_UDP as u32, 38, ALLOW, DEFAULT_PROTOCOL),
    equal(0, 39, ALLOW, TRAP),
    result(SECCOMP_RET_ALLOW),
    result(SECCOMP_RET_TRAP),
    result(SECCOMP_RET_ERRNO | EPERM as u32),
    equal(SYS_execveat as u32, 43, 44, 45),
    result(SECCOMP_RET_TRAP),
];

pub(crate) mod broker;
const BROKER_TRAP: u32 = 2;

struct BrokerArg {
    index: u32,
    mask: u32,
    expected: u32,
    errno: i32,
}

const fn cwd(index: u32) -> BrokerArg {
    BrokerArg { index, mask: u32::MAX, expected: libc::AT_FDCWD as u32, errno: EPERM }
}

// Pinned Chromium SyscallDispatcher validates directory descriptors and flags
// before the broker checks a path against its grants.
const BROKER_PATHS: &[(libc::c_long, &[BrokerArg])] = &[
    (libc::SYS_stat, &[]), (libc::SYS_lstat, &[]),
    (libc::SYS_access, &[]), (libc::SYS_faccessat, &[cwd(0)]), (libc::SYS_faccessat2, &[cwd(0)]),
    (libc::SYS_readlink, &[]), (libc::SYS_readlinkat, &[cwd(0)]), (libc::SYS_inotify_add_watch, &[]),
    (libc::SYS_open, &[]), (libc::SYS_openat, &[cwd(0)]),
    (libc::SYS_mkdir, &[]), (libc::SYS_mkdirat, &[cwd(0)]), (libc::SYS_rmdir, &[]),
    (libc::SYS_unlink, &[]),
    (libc::SYS_unlinkat, &[cwd(0), BrokerArg { index: 2, mask: !(libc::AT_REMOVEDIR as u32), expected: 0, errno: EPERM }]),
    (libc::SYS_rename, &[]), (libc::SYS_renameat, &[cwd(0), cwd(2)]),
    (libc::SYS_renameat2, &[cwd(0), cwd(2), BrokerArg { index: 4, mask: u32::MAX, expected: 0, errno: libc::EINVAL }]),
];

const fn broker_program_len() -> usize {
    let mut length = 0;
    let mut i = 0;
    while i < BROKER_PATHS.len() {
        length += 2 + 4 * BROKER_PATHS[i].1.len();
        i += 1;
    }
    length
}

const PATH_DENIED: &[libc::c_long] = &[
    libc::SYS_creat,
    libc::SYS_link,
    libc::SYS_linkat,
    libc::SYS_symlink,
    libc::SYS_symlinkat,
    libc::SYS_mknod,
    libc::SYS_mknodat,
    libc::SYS_truncate,
    libc::SYS_chmod,
    libc::SYS_fchmodat,
    libc::SYS_chown,
    libc::SYS_lchown,
    libc::SYS_fchownat,
    libc::SYS_utime,
    libc::SYS_utimes,
    libc::SYS_futimesat,
    libc::SYS_utimensat,
];

const PATH_TRAPPED: &[libc::c_long] = &[
    libc::SYS_openat2,
    libc::SYS_open_by_handle_at,
    libc::SYS_name_to_handle_at,
    libc::SYS_fchmodat2,
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
];

// Chromium's baseline requests a legacy stat fallback only for the exact basic mask.
const STATX_POLICY: [sock_filter; 5] = [
    equal(libc::SYS_statx as u32, 0, 1, 5),
    load(arg(3)),
    equal(libc::STATX_BASIC_STATS, 2, 3, 4),
    result(SECCOMP_RET_ERRNO | libc::ENOSYS as u32),
    result(SECCOMP_RET_ERRNO | EPERM as u32),
];

const SYS_SECCOMP_SIGNAL_CODE: i32 = 1;
const STATAT_TRAP: u32 = 1;

const STATAT_POLICY: [sock_filter; 13] = [
    equal(libc::SYS_newfstatat as u32, 0, 1, 13),
    load(arg(3)),
    equal(libc::AT_EMPTY_PATH as u32, 2, 3, 4),
    result(SECCOMP_RET_TRAP | STATAT_TRAP),
    sock_filter { code: (BPF_JMP | BPF_JSET | BPF_K) as u16, jt: 5, jf: 0, k: libc::AT_EMPTY_PATH as u32 },
    load(arg(0)),
    equal(libc::AT_FDCWD as u32, 6, 7, 10),
    load(arg(3)),
    operation(BPF_ALU | BPF_AND | BPF_K, !(libc::AT_SYMLINK_NOFOLLOW as u32)),
    equal(0, 9, 11, 12),
    result(SECCOMP_RET_ERRNO | EPERM as u32),
    result(SECCOMP_RET_TRAP | BROKER_TRAP),
    result(SECCOMP_RET_ERRNO | libc::EINVAL as u32),
];

const FILTER_LENGTH: usize = NETWORK_PREFIX.len() + broker_program_len() + STATX_POLICY.len() + STATAT_POLICY.len() + 2 * (PATH_DENIED.len() + PATH_TRAPPED.len()) + 1;

const fn append_rules<'a>(instructions: &'a mut [sock_filter], syscalls: &[libc::c_long], action: u32) -> &'a mut [sock_filter] {
    let (rules, rest) = instructions.split_at_mut(2 * syscalls.len());
    let mut index = 0;
    while index < syscalls.len() {
        rules[2 * index] = equal(syscalls[index] as u32, 0, 1, 2);
        rules[2 * index + 1] = result(action);
        index += 1;
    }
    rest
}

const fn network_filter() -> [sock_filter; FILTER_LENGTH] {
    let mut instructions = [result(SECCOMP_RET_ALLOW); FILTER_LENGTH];
    let (prefix, tail) = instructions.split_at_mut(NETWORK_PREFIX.len());
    prefix.copy_from_slice(&NETWORK_PREFIX);
    let (broker, tail) = tail.split_at_mut(broker_program_len());
    let mut i = 0;
    let mut pc = 0;
    while i < BROKER_PATHS.len() {
        let (syscall, checks) = BROKER_PATHS[i];
        broker[pc] = equal(syscall as u32, 0, 1, (2 + 4 * checks.len()) as u8);
        pc += 1;
        let mut j = 0;
        while j < checks.len() {
            let check = &checks[j];
            broker[pc] = load(arg(check.index));
            broker[pc + 1] = operation(BPF_ALU | BPF_AND | BPF_K, check.mask);
            broker[pc + 2] = equal(check.expected, 0, 2, 1);
            broker[pc + 3] = result(SECCOMP_RET_ERRNO | check.errno as u32);
            pc += 4;
            j += 1;
        }
        broker[pc] = result(SECCOMP_RET_TRAP | BROKER_TRAP);
        pc += 1;
        i += 1;
    }
    let (statx, tail) = tail.split_at_mut(STATX_POLICY.len());
    statx.copy_from_slice(&STATX_POLICY);
    let (statat, tail) = tail.split_at_mut(STATAT_POLICY.len());
    statat.copy_from_slice(&STATAT_POLICY);
    let tail = append_rules(tail, PATH_DENIED, SECCOMP_RET_ERRNO | EPERM as u32);
    append_rules(tail, PATH_TRAPPED, SECCOMP_RET_TRAP);
    instructions
}

static NETWORK_FILTER: [sock_filter; FILTER_LENGTH] = network_filter();

pub(crate) struct NetworkSandbox(());

// The synchronized kernel filter is permanent for this process and inherited by new threads.
static INSTALLED: OnceLock<NetworkSandbox> = OnceLock::new();

impl NetworkSandbox {
    pub(crate) fn current() -> Option<&'static Self> {
        INSTALLED.get()
    }

    pub(crate) fn new_epoll(&self) -> io::Result<OwnedFd> {
        let descriptor = epoll::create(epoll::CreateFlags::empty())?;
        fcntl_setfd(&descriptor, FdFlags::CLOEXEC)?;
        Ok(descriptor)
    }

    pub(crate) fn new_relay_socket(&self, relay: SocketAddr) -> io::Result<TcpStream> {
        let family = match relay {
            SocketAddr::V4(_) => AddressFamily::INET,
            SocketAddr::V6(_) => AddressFamily::INET6,
        };
        let descriptor = socket(family, SocketType::STREAM, Some(ipproto::TCP))?;
        fcntl_setfd(&descriptor, FdFlags::CLOEXEC)?;
        fcntl_setfl(&descriptor, fcntl_getfl(&descriptor)? | OFlags::NONBLOCK)?;
        Ok(TcpStream::from(descriptor))
    }
}

fn pathname_is_empty(address: i64) -> rustix::io::Result<bool> {
    use std::os::fd::AsRawFd;
    use rustix::io::{Errno, retry_on_intr};
    use rustix::pipe::{PipeFlags, pipe_with};

    let (reader, writer) = pipe_with(PipeFlags::CLOEXEC)?;
    retry_on_intr(|| {
        // SAFETY: Linux validates the syscall's source address during the one-byte copy.
        // No Rust reference is formed to memory supplied by the interrupted thread.
        let count = unsafe { libc::syscall(libc::SYS_write, writer.as_raw_fd(), address, 1usize) };
        match count {
            1 => Ok(()),
            -1 => {
                // SAFETY: the failed syscall set errno in this thread's live musl slot.
                Err(Errno::from_raw_os_error(unsafe { *libc::__errno_location() }))
            }
            _ => Err(Errno::IO),
        }
    })?;
    let mut byte = [0];
    match retry_on_intr(|| rustix::io::read(&reader, &mut byte))? {
        1 => Ok(byte[0] == 0),
        _ => Err(Errno::IO),
    }
}

extern "C" fn network_sigsys(signal: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
    // SAFETY: SA_SIGINFO supplies initialized siginfo and ucontext records for this handler.
    let (code, tag) = unsafe { ((*info).si_code, (*info).si_errno) };
    if code != SYS_SECCOMP_SIGNAL_CODE || !matches!(tag as u32, STATAT_TRAP | BROKER_TRAP) {
        // SAFETY: restore the default fatal disposition and deliver the signal to this thread.
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
            libc::_exit(128 + signal);
        }
    }

    let frame = context.cast::<libc::ucontext_t>();
    // SAFETY: Linux x86-64 stores the interrupted syscall arguments in these general registers.
    let regs = unsafe { (*frame).uc_mcontext.gregs };
    // SAFETY: this handler runs synchronously on the interrupted thread and preserves its errno.
    let errno = unsafe { libc::__errno_location() };
    // SAFETY: musl provides a live errno slot for each thread.
    let saved_errno = unsafe { *errno };
    let result = if tag as u32 == BROKER_TRAP {
        broker::dispatch(&regs).unwrap_or_else(|error| -i64::from(error.raw_os_error()))
    } else if regs[libc::REG_R10 as usize] != i64::from(libc::AT_EMPTY_PATH) {
        -i64::from(EPERM)
    } else {
        match pathname_is_empty(regs[libc::REG_RSI as usize]) {
            Err(error) => -i64::from(error.raw_os_error()),
            Ok(false) => -i64::from(EPERM),
            Ok(true) => {
                // SAFETY: fstat receives only the original descriptor and a kernel-checked output address.
                let rc = unsafe { libc::syscall(libc::SYS_fstat, regs[libc::REG_RDI as usize], regs[libc::REG_RDX as usize]) };
                // SAFETY: a failed syscall sets the current thread's errno.
                if rc < 0 { -i64::from(unsafe { *errno }) } else { rc }
            }
        }
    };
    // SAFETY: the kernel resumes this thread with RAX as the syscall result on signal return.
    unsafe {
        *errno = saved_errno;
        (*frame).uc_mcontext.gregs[libc::REG_RAX as usize] = result;
    }
}

fn install_sigsys() -> io::Result<libc::sigaction> {
    // SAFETY: zero initializes the Linux signal mask and unused sigaction fields.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = network_sigsys as *const () as usize;
    action.sa_flags = libc::SA_SIGINFO | libc::SA_NODEFER;
    let mut previous = std::mem::MaybeUninit::<libc::sigaction>::uninit();
    // SAFETY: the action holds a process-lifetime SA_SIGINFO handler and previous is writable.
    if unsafe { libc::sigaction(libc::SIGSYS, &raw const action, previous.as_mut_ptr()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: sigaction initialized the previous disposition on success.
    let previous = unsafe { previous.assume_init() };
    if previous.sa_sigaction != libc::SIG_DFL {
        // SAFETY: restore the initialized disposition this installation would otherwise displace.
        if unsafe { libc::sigaction(libc::SIGSYS, &raw const previous, std::ptr::null_mut()) } == -1 {
            return Err(io::Error::last_os_error());
        }
        return Err(io::Error::other("network worker expected the default SIGSYS disposition"));
    }
    Ok(previous)
}

pub(crate) fn install() -> io::Result<&'static NetworkSandbox> {
    rustix::thread::set_no_new_privs(true)?;
    let previous = install_sigsys()?;
    let program = sock_fprog { len: NETWORK_FILTER.len() as u16, filter: NETWORK_FILTER.as_ptr().cast_mut() };
    // SAFETY: seccomp copies this valid UAPI descriptor and the static instruction array
    // synchronously. The kernel never writes through the program's instruction pointer.
    let result = unsafe { libc::syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, SECCOMP_FILTER_FLAG_TSYNC, &raw const program) };
    let failure = match result {
        0 => return Ok(INSTALLED.get_or_init(|| NetworkSandbox(()))),
        -1 => io::Error::last_os_error(),
        thread => io::Error::other(format!("seccomp could not synchronize thread {thread}")),
    };
    // SAFETY: filter installation failed, so the process can restore its previous disposition.
    if unsafe { libc::sigaction(libc::SIGSYS, &raw const previous, std::ptr::null_mut()) } == -1 {
        return Err(io::Error::other(format!("{failure}; restoring SIGSYS: {}", io::Error::last_os_error())));
    }
    Err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::io::Read;
    use std::os::fd::FromRawFd;
    use std::os::unix::process::ExitStatusExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const PROBE: &str = "MANGANESE_SOCKET_POLICY_CASE";
    const EXEC_PROBE: &str = "MANGANESE_EXEC_POLICY_CASE";
    const FILESYSTEM_FIXTURE: &str = "MANGANESE_FILESYSTEM_POLICY_FIXTURE";
    const FILESYSTEM_SYSCALL: &str = "MANGANESE_FILESYSTEM_POLICY_SYSCALL";

    fn socket(domain: u64, kind: u64, protocol: u64) -> io::Result<OwnedFd> {
        // SAFETY: socket takes integer values and returns a fresh descriptor on success.
        let result = unsafe { libc::syscall(SYS_socket, domain, kind, protocol) };
        if result == -1 { return Err(io::Error::last_os_error()); }
        // SAFETY: successful socket transfers ownership of the returned descriptor once.
        Ok(unsafe { OwnedFd::from_raw_fd(result as libc::c_int) })
    }

    #[test]
    #[ignore = "execed by the network socket policy test"]
    fn socket_probe() {
        let case = std::env::var(PROBE).unwrap();
        let (domain, kind, protocol) = match case.as_str() {
            "unsupported-domain" => (libc::AF_NETLINK as u64, libc::SOCK_RAW as u64, libc::NETLINK_ROUTE as u64),
            "unsupported-type" => (AF_UNIX as u64, libc::SOCK_SEQPACKET as u64, 0),
            "wrong-ip-protocol" => (AF_INET as u64, SOCK_DGRAM as u64, IPPROTO_TCP as u64),
            "wrong-unix-protocol" => (AF_UNIX as u64, SOCK_STREAM as u64, AF_INET6 as u64),
            "upper-word" => ((1 << 32) | AF_INET as u64, SOCK_STREAM as u64, 0),
            "allowed" => (AF_UNIX as u64, SOCK_DGRAM as u64, 0),
            _ => panic!("unrecognized socket policy case"),
        };
        if case == "unsupported-type" || case == "allowed" {
            assert!(socket(domain, kind, protocol).is_ok());
        }
        install().unwrap();
        if case == "allowed" {
            assert_eq!(socket(domain, kind, protocol).unwrap_err().raw_os_error(), Some(EPERM));
            assert!(socket(AF_UNIX as u64, (SOCK_STREAM | SOCK_CLOEXEC) as u64, 0).is_ok());
            for family in [AF_INET, AF_INET6] {
                for (kind, protocol) in [(SOCK_STREAM, 0), (SOCK_STREAM, IPPROTO_TCP), (SOCK_DGRAM, 0), (SOCK_DGRAM, IPPROTO_UDP)] {
                    match socket(family as u64, (kind | SOCK_CLOEXEC | SOCK_NONBLOCK) as u64, protocol as u64) {
                        Ok(_) => {}
                        Err(error) if family == AF_INET6 && error.raw_os_error() == Some(libc::EAFNOSUPPORT) => {}
                        Err(error) => panic!("allowed socket family {family}, type {kind}, protocol {protocol}: {error}"),
                    }
                }
            }
        } else {
            drop(socket(domain, kind, protocol));
            panic!("the kernel returned from a trapped socket syscall");
        }
    }

    #[test]
    fn the_kernel_applies_network_socket_allow_errno_and_trap() {
        for case in ["allowed", "unsupported-domain", "unsupported-type", "wrong-ip-protocol", "wrong-unix-protocol", "upper-word"] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "network_sandbox::tests::socket_probe", "--ignored"])
                .env(PROBE, case).output().unwrap();
            if case == "allowed" {
                assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
            } else {
                assert_eq!(output.status.signal(), Some(libc::SIGSYS), "{case}: {}", String::from_utf8_lossy(&output.stdout));
            }
        }
    }

    fn invalid_exec(case: &str) -> io::Error {
        let path = std::ptr::null::<libc::c_char>();
        let arguments = std::ptr::null::<*const libc::c_char>();
        // SAFETY: these invalid pointers are only passed to the kernel, which rejects them.
        let result = unsafe {
            match case {
                "execve" => libc::syscall(SYS_execve, path, arguments, arguments),
                "execveat" => libc::syscall(SYS_execveat, libc::AT_FDCWD, path, arguments, arguments, 0),
                _ => panic!("unrecognized exec policy case"),
            }
        };
        assert_eq!(result, -1);
        io::Error::last_os_error()
    }

    #[test]
    #[ignore = "execed by the network execution policy test"]
    fn exec_probe() {
        let case = std::env::var(EXEC_PROBE).unwrap();
        if case == "execve" {
            assert_eq!(invalid_exec(&case).raw_os_error(), Some(libc::EFAULT));
        }
        install().unwrap();
        let error = invalid_exec(&case);
        assert_eq!(case, "execve");
        assert_eq!(error.raw_os_error(), Some(EPERM));
    }

    #[test]
    fn the_kernel_denies_execution_after_startup() {
        for case in ["execve", "execveat"] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "network_sandbox::tests::exec_probe", "--ignored"])
                .env(EXEC_PROBE, case).output().unwrap();
            if case == "execve" {
                assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
            } else {
                assert_eq!(output.status.signal(), Some(libc::SIGSYS), "{case}: {}", String::from_utf8_lossy(&output.stdout));
            }
        }
    }

    #[test]
    #[ignore = "execed by the network filesystem policy test"]
    fn filesystem_probe() {
        use rustix::fs::{Access, access, inotify};

        let root = PathBuf::from(std::env::var_os(FILESYSTEM_FIXTURE).unwrap());
        let path = root.join("input");
        let mut input = File::open(&path).unwrap();
        let link = root.join("link");
        assert_eq!(fs::read_link(&link).unwrap(), Path::new("input"));
        access(&path, Access::EXISTS).unwrap();
        let monitor = inotify::init(inotify::CreateFlags::CLOEXEC).unwrap();
        let link_name = std::ffi::CString::new(link.as_os_str().as_encoded_bytes()).unwrap();
        use std::os::fd::AsRawFd;
        let statat = |fd: i32, name: &std::ffi::CStr, flags: i32| {
            let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
            // SAFETY: the C string and the writable x86-64 stat buffer live through the syscall.
            let rc = unsafe { libc::syscall(libc::SYS_newfstatat, fd, name.as_ptr(), metadata.as_mut_ptr(), flags) };
            if rc < 0 { return Err(io::Error::last_os_error()); }
            // SAFETY: successful newfstatat initialized the stat buffer.
            Ok(unsafe { metadata.assume_init() })
        };
        let legacy_stat = |syscall| {
            let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
            // SAFETY: stat and lstat on x86-64 take this live pathname and writable stat buffer.
            let rc = unsafe { libc::syscall(syscall, link_name.as_ptr(), metadata.as_mut_ptr()) };
            if rc < 0 { return Err(io::Error::last_os_error()); }
            // SAFETY: the kernel initialized the stat buffer on success.
            Ok(unsafe { metadata.assume_init() }.st_mode & libc::S_IFMT)
        };
        let statx = |mask: u32| {
            let mut metadata = std::mem::MaybeUninit::<libc::statx>::uninit();
            // SAFETY: the pathname is live and the kernel can write one complete statx buffer.
            let rc = unsafe { libc::syscall(libc::SYS_statx, libc::AT_FDCWD, link_name.as_ptr(),
                libc::AT_SYMLINK_NOFOLLOW, mask, metadata.as_mut_ptr()) };
            if rc < 0 { return Err(io::Error::last_os_error()); }
            // SAFETY: the kernel initialized the statx buffer on success.
            Ok(unsafe { metadata.assume_init() }.stx_mode as libc::mode_t & libc::S_IFMT)
        };
        assert_eq!(legacy_stat(libc::SYS_stat).unwrap(), libc::S_IFREG);
        assert_eq!(legacy_stat(libc::SYS_lstat).unwrap(), libc::S_IFLNK);
        assert_eq!(statx(libc::STATX_BASIC_STATS).unwrap(), libc::S_IFLNK);
        assert_eq!(statat(libc::AT_FDCWD, &link_name, libc::AT_SYMLINK_NOFOLLOW).unwrap().st_mode & libc::S_IFMT, libc::S_IFLNK);
        let inherited = statat(input.as_raw_fd(), c"", libc::AT_EMPTY_PATH).unwrap();
        let watch = inotify::add_watch(&monitor, &path, inotify::WatchFlags::ATTRIB).unwrap();
        inotify::remove_watch(&monitor, watch).unwrap();
        install().unwrap();

        for (fd, flags, errno) in [
            (libc::AT_FDCWD, 0, libc::EACCES),
            (libc::AT_FDCWD, libc::AT_SYMLINK_NOFOLLOW, libc::EACCES),
            (libc::AT_FDCWD, libc::AT_NO_AUTOMOUNT, libc::EINVAL),
            (input.as_raw_fd(), libc::AT_NO_AUTOMOUNT, EPERM),
            (libc::AT_FDCWD, libc::AT_EMPTY_PATH, EPERM),
            (input.as_raw_fd(), libc::AT_EMPTY_PATH | libc::AT_SYMLINK_NOFOLLOW, EPERM),
        ] {
            assert_eq!(statat(fd, &link_name, flags).err().unwrap().raw_os_error(), Some(errno));
        }
        let duplicate = input.try_clone().unwrap();
        let closed = duplicate.as_raw_fd();
        drop(duplicate);
        assert_eq!(statat(closed, c"", libc::AT_EMPTY_PATH).err().unwrap().raw_os_error(), Some(libc::EBADF));
        let after = statat(input.as_raw_fd(), c"", libc::AT_EMPTY_PATH).unwrap();
        assert_eq!((after.st_dev, after.st_ino, after.st_size), (inherited.st_dev, inherited.st_ino, 12));
        for syscall in [libc::SYS_stat, libc::SYS_lstat] {
            assert_eq!(legacy_stat(syscall).unwrap_err().raw_os_error(), Some(libc::EACCES));
        }
        for (mask, errno) in [(libc::STATX_BASIC_STATS, libc::ENOSYS), (libc::STATX_TYPE, EPERM),
            (libc::STATX_BASIC_STATS | libc::STATX_BTIME, EPERM)] {
            assert_eq!(statx(mask).unwrap_err().raw_os_error(), Some(errno));
        }
        assert_eq!(fs::read_link(&link).unwrap_err().raw_os_error(), Some(libc::EACCES));
        assert_eq!(access(&path, Access::EXISTS).unwrap_err(), rustix::io::Errno::ACCESS);
        assert_eq!(inotify::add_watch(&monitor, &path, inotify::WatchFlags::ATTRIB).unwrap_err(), rustix::io::Errno::ACCESS);

        assert_eq!(rustix::fs::accessat(&input, &path, Access::EXISTS, rustix::fs::AtFlags::empty()).unwrap_err(), rustix::io::Errno::PERM);
        assert_eq!(rustix::fs::renameat_with(rustix::fs::CWD, &path, rustix::fs::CWD, root.join("new"),
            rustix::fs::RenameFlags::NOREPLACE).unwrap_err(), rustix::io::Errno::INVAL);
        assert_eq!(File::open(&path).unwrap_err().raw_os_error(), Some(libc::EACCES));
        assert_eq!(File::create_new(root.join("new")).unwrap_err().raw_os_error(), Some(libc::EACCES));
        assert_eq!(fs::create_dir(root.join("dir")).unwrap_err().raw_os_error(), Some(libc::EACCES));
        assert_eq!(fs::rename(&path, root.join("renamed")).unwrap_err().raw_os_error(), Some(libc::EACCES));
        assert_eq!(fs::remove_file(&path).unwrap_err().raw_os_error(), Some(libc::EACCES));

        for &number in PATH_DENIED {
            // SAFETY: the first argument is neither a valid pointer nor an open
            // descriptor. Any later pointers are null.
            let result = unsafe {
                libc::syscall(number, libc::c_long::from(libc::AT_FDCWD), 0usize, 0usize, 0usize, 0usize, 0usize)
            };
            assert_eq!(result, -1, "syscall {number}");
            assert_eq!(io::Error::last_os_error().raw_os_error(), Some(EPERM), "syscall {number}");
        }
        assert_eq!(input.metadata().unwrap().len(), 12);
        let mut contents = [0; 12];
        input.read_exact(&mut contents).unwrap();
        assert_eq!(&contents, b"owned by fd\n");
    }

    #[test]
    #[ignore = "execed by the network filesystem policy test"]
    fn filesystem_trap_probe() {
        let number = std::env::var(FILESYSTEM_SYSCALL).unwrap().parse::<libc::c_long>().unwrap();
        assert!(PATH_TRAPPED.contains(&number));
        install().unwrap();
        // SAFETY: every selected syscall receives invalid pointers or file descriptors.
        unsafe {
            libc::syscall(number, libc::c_long::from(libc::AT_FDCWD), 0usize, 0usize, 0usize, 0usize, 0usize)
        };
        panic!("the kernel returned from filesystem syscall {number}");
    }

    #[test]
    fn the_worker_uses_inherited_files_and_cannot_open_or_mutate_paths() {
        struct Fixture(PathBuf);

        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let scratch = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp");
        fs::create_dir_all(&scratch).unwrap();
        let root = scratch.join(format!("network-path-policy-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let fixture = Fixture(root);
        fs::write(fixture.0.join("input"), b"owned by fd\n").unwrap();
        std::os::unix::fs::symlink("input", fixture.0.join("link")).unwrap();
        let current = std::env::current_exe().unwrap();
        let output = Command::new(&current)
            .args(["--exact", "network_sandbox::tests::filesystem_probe", "--ignored"])
            .env(FILESYSTEM_FIXTURE, &fixture.0).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
        assert_eq!(fs::read(fixture.0.join("input")).unwrap(), b"owned by fd\n");
        assert_eq!(fs::read_dir(&fixture.0).unwrap().count(), 2);

        for &number in PATH_TRAPPED {
            let output = Command::new(&current)
                .args(["--exact", "network_sandbox::tests::filesystem_trap_probe", "--ignored"])
                .env(FILESYSTEM_SYSCALL, number.to_string()).output().unwrap();
            assert_eq!(output.status.signal(), Some(libc::SIGSYS), "{number}: {}", String::from_utf8_lossy(&output.stdout));
        }
    }
}
