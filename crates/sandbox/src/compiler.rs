use std::mem::offset_of;

use libc::{self as bpf, seccomp_data, sock_filter};
use super::{AUDIT_ARCH_X86_64, Role, Rule, rules};

#[derive(Default)]
struct Compiler {
    code: Vec<sock_filter>,
    jumps: Vec<(usize, u16)>,
}

impl Compiler {
    fn emit(&mut self, opcode: u32, value: u32) {
        self.code.push(sock_filter { code: opcode as u16, k: value, jt: 0, jf: 0 });
    }

    fn load(&mut self, offset: usize) {
        self.emit(bpf::BPF_LD | bpf::BPF_W | bpf::BPF_ABS, offset as u32);
    }

    fn branch(&mut self, comparison: u32, value: u32, pass: u8, fail: u8) {
        self.code.push(sock_filter {
            code: (bpf::BPF_JMP | comparison | bpf::BPF_K) as u16,
            k: value, jt: pass, jf: fail,
        });
    }

    fn jump(&mut self, target: u16) {
        self.jumps.push((self.code.len(), target));
        self.emit(bpf::BPF_JMP | bpf::BPF_JA, 0);
    }

    fn finish(&mut self, action: u32) {
        self.emit(bpf::BPF_RET | bpf::BPF_K, action);
    }

    fn check_width(&mut self, offset: usize) {
        self.load(offset + 4);
        self.branch(bpf::BPF_JEQ, 0, 4, 0);
        self.branch(bpf::BPF_JEQ, u32::MAX, 0, 2);
        self.load(offset);
        self.branch(bpf::BPF_JSET, 1 << 31, 1, 0);
        self.finish(bpf::SECCOMP_RET_KILL_THREAD);
    }

    fn compare(&mut self, offset: usize, mask: u32, value: u32, fail: u16) {
        if mask == 0 {
            return;
        }
        self.load(offset);
        if mask != u32::MAX {
            self.emit(bpf::BPF_ALU | bpf::BPF_AND | bpf::BPF_K, mask);
        }
        self.branch(bpf::BPF_JEQ, value, 1, 0);
        self.jump(fail);
    }

    fn rule(&mut self, rule: Rule, pid: u32) {
        match rule {
            Rule::Leaf(action) => self.finish(action),
            Rule::Match(arg, width, mask, operand, yes, no) => {
                let offset = offset_of!(seccomp_data, args) + arg * size_of::<u64>();
                let value = operand.resolve(pid);
                if width == 4 {
                    self.check_width(offset);
                }
                self.compare(offset + 4, (mask >> 32) as u32, (value >> 32) as u32, no);
                self.compare(offset, mask as u32, value as u32, no);
                self.jump(yes);
            }
        }
    }

    fn compile(mut self, role: Role, pid: u32) -> Vec<sock_filter> {
        self.load(offset_of!(seccomp_data, arch));
        self.branch(bpf::BPF_JEQ, AUDIT_ARCH_X86_64, 1, 0);
        self.finish(bpf::SECCOMP_RET_KILL_THREAD);
        self.load(offset_of!(seccomp_data, nr));
        self.branch(bpf::BPF_JSET, 1 << 30, 0, 1);
        self.finish(bpf::SECCOMP_RET_KILL_THREAD);

        let roots = &rules::ROOTS[role as usize];
        for (i, &target) in roots.iter().enumerate() {
            if roots.get(i + 1) != Some(&target) {
                self.branch(bpf::BPF_JGT, i as u32, 1, 0);
                self.jump(target);
            }
        }
        self.jump(rules::INVALID[role as usize]);
        let mut positions = vec![None; rules::RULES.len()];
        for (index, &rule) in rules::RULES.iter().enumerate().rev() {
            if self.jumps.iter().any(|&(_, target)| usize::from(target) == index) {
                positions[index] = Some(self.code.len());
                self.rule(rule, pid);
            }
        }
        for (source, target) in self.jumps {
            let destination = positions[usize::from(target)].expect("reachable decision");
            self.code[source].k = u32::try_from(destination - source - 1).expect("forward jump");
        }
        assert!(self.code.len() <= 4096);
        self.code
    }
}

// Linux UAPI audit.h combines the ELF machine with the 64-bit and
// little-endian bits. The Chromium conformance table remains x86-only.
#[cfg(target_arch = "x86_64")]
const NATIVE_AUDIT_ARCH: u32 = AUDIT_ARCH_X86_64;
#[cfg(target_arch = "aarch64")]
const NATIVE_AUDIT_ARCH: u32 = 0xc000_00b7;

const DENY: u32 = bpf::SECCOMP_RET_ERRNO | bpf::EPERM as u32;

impl Compiler {
    fn allow_values(&mut self, call: bpf::c_long, arg: usize, allowed: &[u32]) {
        let skip = u8::try_from(2 * allowed.len() + 2).expect("short syscall argument list");
        self.branch(bpf::BPF_JEQ, call as u32, 0, skip);
        self.load(offset_of!(seccomp_data, args) + arg * size_of::<u64>());
        for value in allowed {
            self.branch(bpf::BPF_JEQ, *value, 0, 1);
            self.finish(bpf::SECCOMP_RET_ALLOW);
        }
        self.finish(DENY);
    }
}

/// The native page agent and its launcher share one socket on descriptor zero.
/// Install with TSYNC after initializing the heap and before reading browser messages.
pub fn page_filter() -> Vec<sock_filter> {
    native_filter(&[])
}

/// One connected stream, a preinitialized executor and the browser channel.
/// The browser retains authority to resolve names and open new connections.
pub fn native_network_filter() -> Vec<sock_filter> {
    native_filter(&[
        bpf::SYS_read, bpf::SYS_readv, bpf::SYS_write, bpf::SYS_writev,
        bpf::SYS_recvfrom, bpf::SYS_sendto, bpf::SYS_shutdown,
        bpf::SYS_epoll_ctl,
        #[cfg(target_arch = "x86_64")]
        bpf::SYS_epoll_wait,
        bpf::SYS_epoll_pwait,
        bpf::SYS_epoll_pwait2, bpf::SYS_futex, bpf::SYS_clock_gettime,
        bpf::SYS_getrandom,
    ])
}

fn native_filter(extra: &[bpf::c_long]) -> Vec<sock_filter> {
    let mut code = Compiler::default();
    code.load(offset_of!(seccomp_data, arch));
    code.branch(bpf::BPF_JEQ, NATIVE_AUDIT_ARCH, 1, 0);
    code.finish(bpf::SECCOMP_RET_KILL_PROCESS);
    code.load(offset_of!(seccomp_data, nr));
    for call in [
        bpf::SYS_exit, bpf::SYS_exit_group, bpf::SYS_rt_sigreturn,
        bpf::SYS_brk, bpf::SYS_munmap, bpf::SYS_mremap, bpf::SYS_madvise,
        bpf::SYS_close, bpf::SYS_fstat, bpf::SYS_pread64, bpf::SYS_pwrite64,
    ].into_iter().chain(extra.iter().copied()) {
        code.branch(bpf::BPF_JEQ, call as u32, 0, 1);
        code.finish(bpf::SECCOMP_RET_ALLOW);
    }
    for call in [bpf::SYS_mmap, bpf::SYS_mprotect] {
        code.allow_values(call, 2, &[0, bpf::PROT_READ as u32, bpf::PROT_WRITE as u32,
            (bpf::PROT_READ | bpf::PROT_WRITE) as u32]);
    }
    for call in [bpf::SYS_sendmsg, bpf::SYS_recvmsg] {
        code.allow_values(call, 0, &[0]);
    }
    code.allow_values(bpf::SYS_memfd_create, 1, &[
        bpf::MFD_CLOEXEC | bpf::MFD_ALLOW_SEALING | bpf::MFD_NOEXEC_SEAL,
    ]);
    code.allow_values(bpf::SYS_fcntl, 1, &[bpf::F_ADD_SEALS as u32, bpf::F_GET_SEALS as u32]);
    code.finish(DENY);
    code.code
}

impl Role {
    /// Generate a Linux x86-64 conformance filter for this process ID.
    /// Trap payload 1 denotes broker dispatch. Other traps use payload 0.
    /// Installation requires matching signal handlers. The live worker uses its own payloads.
    pub fn filter(self, pid: u32) -> Vec<sock_filter> {
        Compiler::default().compile(self, pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Decision;

    fn evaluate(code: &[sock_filter], arch: u32, number: u32, args: [u64; 6]) -> u32 {
        let mut words = vec![0; size_of::<seccomp_data>() / 4];
        words[0] = number;
        words[1] = arch;
        for (pair, arg) in words[4..].chunks_exact_mut(2).zip(args) {
            pair[0] = arg as u32;
            pair[1] = (arg >> 32) as u32;
        }
        let mut pc = 0;
        let mut value = 0;
        loop {
            let op = code[pc];
            pc += 1;
            match u32::from(op.code) & 7 {
                bpf::BPF_LD => value = words[op.k as usize / 4],
                bpf::BPF_RET => return op.k,
                bpf::BPF_ALU => value &= op.k,
                bpf::BPF_JMP => {
                    let pass = match u32::from(op.code) & 0xf0 {
                        bpf::BPF_JA => {
                            pc += op.k as usize;
                            continue;
                        }
                        bpf::BPF_JGT => value > op.k,
                        bpf::BPF_JSET => value & op.k != 0,
                        bpf::BPF_JEQ => value == op.k,
                        _ => panic!("unexpected comparison"),
                    };
                    pc += usize::from(if pass { op.jt } else { op.jf });
                }
                _ => panic!("unexpected instruction"),
            }
        }
    }

    #[test]
    fn page_can_only_exchange_packets_and_non_executable_data() {
        let code = page_filter();
        let decide = |number: bpf::c_long, fd, flags, prot| {
            Decision::from_action(evaluate(&code, NATIVE_AUDIT_ARCH, number as u32, [fd, flags, prot, 0, 0, 0]))
        };
        let denied = Decision::Error(bpf::EPERM as u16);
        for call in [bpf::SYS_mmap, bpf::SYS_mprotect] {
            for prot in 0..16 {
                assert_eq!(decide(call, 0, 0, prot), if prot <= 3 { Decision::Allow } else { denied });
            }
        }
        for call in [bpf::SYS_sendmsg, bpf::SYS_recvmsg] {
            assert_eq!(decide(call, 0, 0, 0), Decision::Allow);
            assert_eq!(decide(call, 1, 0, 0), denied);
        }
        assert_eq!(decide(bpf::SYS_fcntl, 1, bpf::F_GET_SEALS as u64, 0), Decision::Allow);
        assert_eq!(decide(bpf::SYS_fcntl, 1, bpf::F_DUPFD as u64, 0), denied);
        assert_eq!(decide(bpf::SYS_memfd_create, 0, bpf::MFD_ALLOW_SEALING as u64, 0), denied);
        for call in [
            #[cfg(target_arch = "x86_64")]
            bpf::SYS_open,
            bpf::SYS_openat, bpf::SYS_openat2, bpf::SYS_socket, bpf::SYS_connect,
            bpf::SYS_clone, bpf::SYS_clone3, bpf::SYS_execve, bpf::SYS_execveat, bpf::SYS_ptrace,
            bpf::SYS_pkey_mprotect, bpf::SYS_io_uring_setup, bpf::SYS_unshare, bpf::SYS_personality,
            (1 << 30) | bpf::SYS_close] {
            assert_eq!(decide(call, 0, 0, 0), denied);
        }
    }

    #[test]
    fn native_filters_require_the_target_abi() {
        #[cfg(target_arch = "aarch64")]
        let (target, other, close) = (0xc000_00b7, 0xc000_003e, 57);
        #[cfg(target_arch = "x86_64")]
        let (target, other, close) = (0xc000_003e, 0xc000_00b7, 3);
        for code in [page_filter(), native_network_filter()] {
            assert_eq!(evaluate(&code, target, close, [0; 6]), bpf::SECCOMP_RET_ALLOW);
            for arch in [other, target & !0x4000_0000, target & !0x8000_0000] {
                assert_eq!(evaluate(&code, arch, close, [0; 6]), bpf::SECCOMP_RET_KILL_PROCESS);
            }
        }
    }

    #[test]
    fn network_uses_the_existing_connection_only() {
        let code = native_network_filter();
        let decide = |call: bpf::c_long| evaluate(&code, NATIVE_AUDIT_ARCH, call as u32, [0; 6]);
        for call in [
            bpf::SYS_recvfrom, bpf::SYS_sendto, bpf::SYS_shutdown,
            #[cfg(target_arch = "x86_64")]
            bpf::SYS_epoll_wait,
            bpf::SYS_epoll_ctl, bpf::SYS_epoll_pwait, bpf::SYS_epoll_pwait2,
        ] {
            assert_eq!(decide(call), bpf::SECCOMP_RET_ALLOW);
        }
        for call in [
            bpf::SYS_socket, bpf::SYS_socketpair, bpf::SYS_connect, bpf::SYS_bind,
            bpf::SYS_listen, bpf::SYS_accept, bpf::SYS_accept4, bpf::SYS_openat,
            bpf::SYS_clone, bpf::SYS_execve, bpf::SYS_execveat,
        ] {
            assert_eq!(decide(call), bpf::SECCOMP_RET_ERRNO | bpf::EPERM as u32);
        }
    }

    #[test]
    fn filters_preserve_role_decisions() {
        for role in [Role::Renderer, Role::Network, Role::Gpu, Role::Utility] {
            let code = role.filter(17);
            for number in (0..=1025).chain([1 << 30, u32::MAX]) {
                for arg in [0, 1, 2, 17, 0x8000_0000, 1 << 32, u64::MAX, 0xffff_ffff_0000_0000] {
                    let args = [arg; 6];
                    let action = evaluate(&code, AUDIT_ARCH_X86_64, number, args);
                    assert_eq!(Decision::from_action(action), role.decide(17, number, args));
                }
            }
        }
    }
}
