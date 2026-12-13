use std::mem::{offset_of, size_of};
use libc::{
    AF_INET, AF_INET6, AF_UNIX, BPF_ABS, BPF_ALU, BPF_AND, BPF_JEQ, BPF_JMP, BPF_JSET, BPF_K, BPF_LD,
    BPF_RET, BPF_W, EPERM, IPPROTO_TCP, IPPROTO_UDP, SECCOMP_RET_ALLOW,
    SECCOMP_RET_ERRNO, SECCOMP_RET_KILL_PROCESS, SECCOMP_RET_TRAP, SOCK_CLOEXEC,
    SOCK_DGRAM, SOCK_NONBLOCK, SOCK_STREAM, SYS_execve, SYS_execveat, SYS_socket,
    seccomp_data, sock_filter,
};

use crate::AUDIT_ARCH_X86_64;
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

/// Signal payload for requests forwarded to the browser file broker.
pub const BROKER_TRAP: u32 = 2;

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

/// Path operations that the worker must reject with a permission error.
pub const PATH_DENIED: &[libc::c_long] = &[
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

/// Path operations that must terminate the worker.
pub const PATH_TRAPPED: &[libc::c_long] = &[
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

/// Signal payload for the worker's descriptor metadata handler.
pub const STATAT_TRAP: u32 = 1;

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

/// Linux x86-64 filter for the worker with the matching signal handlers installed.
pub fn network_worker_filter() -> &'static [sock_filter] {
    &NETWORK_FILTER
}
