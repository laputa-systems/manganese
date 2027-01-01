#![forbid(unsafe_code)]

#[cfg(not(all(
    target_os = "linux", target_pointer_width = "64", target_endian = "little",
    any(target_arch = "x86_64", target_arch = "aarch64"),
)))]
compile_error!("the native sandbox requires Linux x86-64 or little-endian AArch64");

// The legacy Chromium worker uses an x86-64 signal frame and broker ABI.
#[cfg(target_arch = "x86_64")]
mod network;

#[cfg(target_arch = "x86_64")]
pub use network::{BROKER_TRAP, PATH_DENIED, PATH_TRAPPED, STATAT_TRAP, network_worker_filter};

const AUDIT_ARCH_X86_64: u32 = 0xc000_003e;

mod rules;

use libc::{SECCOMP_RET_ALLOW, SECCOMP_RET_ERRNO, SECCOMP_RET_TRAP};

/// Chromium process policy on Linux x86-64.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Renderer,
    Utility,
    Gpu,
    Network,
}

/// Decision before dispatching any signal handler.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    Kill,
    Allow,
    Error(u16),
    Trap,
    Broker,
}

const BROKER: u32 = SECCOMP_RET_TRAP | 1;

impl Decision {
    fn from_action(action: u32) -> Self {
        match action {
            libc::SECCOMP_RET_KILL_THREAD => Self::Kill,
            SECCOMP_RET_ALLOW => Self::Allow,
            BROKER => Self::Broker,
            SECCOMP_RET_TRAP => Self::Trap,
            code if code >> 16 == SECCOMP_RET_ERRNO >> 16 => Self::Error(code as u16),
            _ => unreachable!("unsupported pinned Chromium action"),
        }
    }
}

#[derive(Clone, Copy)]
enum Operand {
    Literal(u64),
    Pid,
}

impl Operand {
    fn resolve(self, pid: u32) -> u64 {
        match self {
            Self::Literal(value) => value,
            Self::Pid => pid.into(),
        }
    }
}

#[derive(Clone, Copy)]
enum Rule {
    Leaf(u32),
    Match(usize, usize, u64, Operand, u16, u16),
}

impl Role {
    /// Evaluate a syscall record without executing it. The PID belongs to the policy owner.
    pub fn decide(self, pid: u32, number: u32, args: [u64; 6]) -> Decision {
        if number & (1 << 30) != 0 {
            return Decision::Kill;
        }
        let role = self as usize;
        let mut index = *rules::ROOTS[role].get(number as usize).unwrap_or(&rules::INVALID[role]);
        loop {
            match rules::RULES[usize::from(index)] {
                Rule::Leaf(action) => return Decision::from_action(action),
                Rule::Match(arg, width, mask, value, yes, no) => {
                    let word = args[arg];
                    if width == 4 && word > u64::from(u32::MAX) && word < 0xffff_ffff_8000_0000 {
                        return Decision::Kill;
                    }
                    index = if word & mask == value.resolve(pid) { yes } else { no };
                }
            }
        }
    }
}

/// File grants checked before broker execution on canonical absolute names.
#[derive(Debug, Clone, Copy)]
pub enum Grant<'a> {
    ReadOnly(&'a std::path::Path),
    ReadWriteCreateRecursive(&'a std::path::Path),
}

/// Operations as received by the broker after per-process flags are removed.
#[derive(Debug, Clone, Copy)]
pub enum Request {
    Access(i32),
    Open(i32),
    Stat,
}

impl Grant<'_> {
    /// Check name and mode only. The broker still needs to enforce filesystem confinement.
    pub fn permits(self, name: &std::path::Path, request: Request) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let bytes = name.as_os_str().as_bytes();
        if !name.is_absolute() || bytes.contains(&0) || bytes.ends_with(b"/")
            || bytes.split(|&b| b == b'/').skip(1).any(|part| matches!(part, b"" | b"." | b".."))
        {
            return false;
        }
        let writable = match self {
            Self::ReadOnly(file) if file == name => false,
            Self::ReadWriteCreateRecursive(root) if root != name && name.starts_with(root) => true,
            Self::ReadWriteCreateRecursive(root) if matches!(request, Request::Stat) => return root.starts_with(name),
            _ => return false,
        };
        match request {
            Request::Access(mode) => mode & !(libc::R_OK | libc::W_OK) == 0
                && (writable || mode & libc::W_OK == 0),
            Request::Stat => true,
            Request::Open(flags) => {
                let known = libc::O_ACCMODE | libc::O_APPEND | libc::O_ASYNC | libc::O_CREAT |
                    libc::O_DIRECT | libc::O_DIRECTORY | libc::O_EXCL | libc::O_LARGEFILE |
                    libc::O_NOATIME | libc::O_NOCTTY | libc::O_NOFOLLOW | libc::O_NONBLOCK |
                    libc::O_SYNC | libc::O_TRUNC;
                let mode = flags & libc::O_ACCMODE;
                flags & !known == 0 && matches!(mode, libc::O_RDONLY | libc::O_WRONLY | libc::O_RDWR)
                    && (writable || mode == libc::O_RDONLY && flags & libc::O_CREAT == 0)
                    && (mode != libc::O_RDONLY || flags & libc::O_TRUNC == 0)
            }
        }
    }
}

mod compiler;
pub use compiler::{native_network_filter, page_filter};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_abi_kills_instead_of_trapping() {
        for role in [Role::Renderer, Role::Network, Role::Gpu, Role::Utility] {
            assert_eq!(role.decide(17, 1 << 30, [0; 6]), Decision::Kill);
        }
    }

    #[test]
    fn broker_rejects_invalid_access_modes_on_musl() {
        let grant = Grant::ReadWriteCreateRecursive("/profile".as_ref());
        let file = "/profile/child".as_ref();
        assert!(grant.permits(file, Request::Open(libc::O_RDWR)));
        assert!(!grant.permits(file, Request::Open(3)));
        assert!(!grant.permits(file, Request::Open(libc::O_PATH)));
    }
}
