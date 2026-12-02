use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::Command;
use std::time::Duration;

use asm_headless_fetch::network_role::NetworkRole;
use asm_headless_fetch::test_support::{RelayMode, spawn_relay};
use runtime::Deadline;

#[test]
fn a_serving_worker_can_receive_sigterm_blocked_by_its_launcher() {
    // SAFETY: the callback only updates the fork child's signal state using
    // async-signal-safe operations on an initialized local signal set.
    assert_worker_signal(libc::SIGTERM, |command| unsafe {
        command.pre_exec(|| {
            if libc::signal(libc::SIGTERM, libc::SIG_IGN) == libc::SIG_ERR { return Err(io::Error::last_os_error()); }
            let mut mask: libc::sigset_t = std::mem::zeroed();
            if libc::sigemptyset(&raw mut mask) == -1 || libc::sigaddset(&raw mut mask, libc::SIGTERM) == -1
                || libc::sigprocmask(libc::SIG_BLOCK, &raw const mask, std::ptr::null_mut()) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    });
}

#[test]
#[ignore = "requires the M4 network standard library"]
fn a_single_user_fault_signal_terminates_the_serving_worker() {
    for signal in [libc::SIGBUS, libc::SIGSEGV, libc::SIGSYS] {
        // SAFETY: setrlimit reads a stack-local limit in the fork child.
        assert_worker_signal(signal, |command| unsafe {
            command.pre_exec(|| {
                let limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
                if libc::setrlimit(libc::RLIMIT_CORE, &raw const limit) == -1 { return Err(io::Error::last_os_error()); }
                Ok(())
            });
        });
    }
}

fn assert_worker_signal(signal: libc::c_int, prepare: impl FnOnce(&mut Command)) {
    let mut relay = spawn_relay(RelayMode::Complete(b"ready".to_vec()));
    let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
    command.arg("--network-role").arg(relay.address().to_string());
    prepare(&mut command);
    let mut worker = NetworkRole::spawn(command).unwrap();
    let ready = smol::block_on(worker.fetch("http://forms.test/ready", Deadline::after(Duration::from_secs(5)).unwrap())).unwrap();
    assert_eq!(ready.body, b"ready");
    // SAFETY: the owned child has not been reaped, so its PID cannot be reused.
    assert_eq!(unsafe { libc::kill(worker.pid() as libc::pid_t, signal) }, 0);
    assert_eq!(worker.close().unwrap().signal(), Some(signal));
    relay.stop_and_join();
}
