use std::io;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitStatus};

fn probe(case: &str, sibling: u32) -> ExitStatus {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "renderer_denials", "--nocapture"])
        .env("RENDERER_CONTROL", case)
        .env("CONTROL_SIBLING", sibling.to_string())
        .status().unwrap()
}

#[test]
fn renderer_denials() {
    let Ok(case) = std::env::var("RENDERER_CONTROL") else {
        let su = std::fs::metadata("/bin/su").unwrap();
        assert_eq!((su.uid(), su.mode() & libc::S_ISUID), (0, libc::S_ISUID));
        assert!(std::fs::File::open("/etc/passwd").is_ok());
        assert_eq!(probe("open", 0).code(), Some(0));
        assert_eq!(probe("setuid", 0).code(), Some(0));
        assert_eq!(probe("unshare", 0).signal(), Some(libc::SIGSYS));
        let mut sibling = Command::new("/bin/sleep").arg("10").spawn().unwrap();
        let result = probe("ptrace", sibling.id());
        sibling.kill().unwrap();
        sibling.wait().unwrap();
        assert_eq!(result.signal(), Some(libc::SIGSYS));
        return;
    };
    let sibling: libc::pid_t = std::env::var("CONTROL_SIBLING").unwrap().parse().unwrap();
    confine();
    let error = match case.as_str() {
        "open" => std::fs::File::open("/etc/passwd").unwrap_err(),
        "setuid" => Command::new("/bin/su").arg("--help").exec(),
        "unshare" => {
            // SAFETY: zero flags request no namespace changes.
            unsafe { libc::unshare(0) };
            panic!("unshare returned");
        }
        "ptrace" => {
            // SAFETY: PTRACE_ATTACH ignores the address and data arguments.
            unsafe { libc::syscall(libc::SYS_ptrace, libc::PTRACE_ATTACH, sibling, 0, 0) };
            panic!("ptrace returned");
        }
        _ => panic!("unknown control"),
    };
    assert_eq!(error.raw_os_error(), Some(libc::EPERM));
    std::process::exit(0);
}

fn confine() {
    let mut code = sandbox::Role::Renderer.filter(std::process::id());
    let program = libc::sock_fprog { len: code.len().try_into().unwrap(), filter: code.as_mut_ptr() };
    // SAFETY: PR_SET_NO_NEW_PRIVS takes only scalar arguments.
    assert_eq!(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) }, 0);
    // SAFETY: the kernel copies the live program and instruction array before returning.
    let result = unsafe { libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER,
        libc::SECCOMP_FILTER_FLAG_TSYNC, &raw const program) };
    assert_eq!(result, 0);
}

#[test]
#[ignore = "requires the running process-host fixture"]
fn renderer_profile_and_network() {
    use std::fs::File;
    use std::net::{SocketAddr, TcpStream};

    let profile = std::env::var_os("PROCESS_HOST_PROFILE").unwrap();
    let relay: SocketAddr = std::env::var("PROCESS_HOST_RELAY").unwrap().parse().unwrap();
    assert!(File::open(&profile).unwrap().metadata().unwrap().is_dir());
    drop(TcpStream::connect(relay).unwrap());
    confine();
    assert_eq!(File::open(profile).unwrap_err().raw_os_error(), Some(libc::EPERM));
    assert_eq!(TcpStream::connect(relay).unwrap_err().raw_os_error(), Some(libc::EPERM));
    println!("renderer filter denied profile and relay");
    std::process::exit(0);
}
