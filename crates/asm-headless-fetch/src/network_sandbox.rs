use std::io;
use std::mem::{offset_of, size_of};
use std::net::{SocketAddr, TcpStream};
use std::os::fd::OwnedFd;
use std::sync::OnceLock;

#[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_pointer_width = "64")))]
compile_error!("the network socket filter requires Linux x86-64");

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
static NETWORK_FILTER: [sock_filter; 46] = [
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
    result(SECCOMP_RET_ALLOW),
];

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

pub(crate) fn install() -> io::Result<&'static NetworkSandbox> {
    rustix::thread::set_no_new_privs(true)?;
    let program = sock_fprog { len: NETWORK_FILTER.len() as u16, filter: NETWORK_FILTER.as_ptr().cast_mut() };
    // SAFETY: seccomp copies this valid UAPI descriptor and the static instruction array
    // synchronously. The kernel never writes through the program's instruction pointer.
    let result = unsafe { libc::syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, SECCOMP_FILTER_FLAG_TSYNC, &raw const program) };
    match result {
        0 => Ok(INSTALLED.get_or_init(|| NetworkSandbox(()))),
        -1 => Err(io::Error::last_os_error()),
        thread => Err(io::Error::other(format!("seccomp could not synchronize thread {thread}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::FromRawFd;
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    const PROBE: &str = "MANGANESE_SOCKET_POLICY_CASE";
    const EXEC_PROBE: &str = "MANGANESE_EXEC_POLICY_CASE";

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
}
