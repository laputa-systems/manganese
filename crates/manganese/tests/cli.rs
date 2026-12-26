use std::io::Write;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};

const BINARY: &str = env!("CARGO_BIN_EXE_manganese");

#[test]
fn help_version_and_invalid_arguments_do_no_page_work() {
    let usage = Command::new(BINARY).output().unwrap();
    assert!(usage.status.success());
    assert!(usage.stderr.is_empty());
    let help = String::from_utf8(usage.stdout).unwrap();
    let mut rest = help.as_str();
    for part in ["Usage", "--headless --dump-dom -", "--headless --screenshot -", "Options",
        "--help, -h", "--version, -v", "1 MiB", "Exit codes", "Examples", "page.png", "/manganese/issues"] {
        rest = rest.split_once(part).unwrap_or_else(|| panic!("missing {part:?} in {rest}")).1;
    }
    for args in [&["-h"][..], &["--help"], &["--headless", "--screenshot", "-h"]] {
        let output = Command::new(BINARY).args(args).output().unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        assert_eq!(output.stdout, help.as_bytes());
    }
    for arg in ["-v", "--version"] {
        let output = Command::new(BINARY).arg(arg).output().unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let revision = option_env!("MANGANESE_REVISION").unwrap_or("unversioned");
        assert_eq!(String::from_utf8(output.stdout).unwrap(),
            format!("Manganese {} (git {revision})\n", env!("CARGO_PKG_VERSION")));
    }
    for (args, problem) in [
        (&["--bad"][..], "--bad"),
        (&["--headless"], "--headless"),
        (&["--headless", "--dump-dom"], "missing input"),
        (&["--headless", "--dump-dom", "--dump-dom", "-"], "--dump-dom"),
        (&["--headless", "--screenshot", "--", "-h"], "-h"),
        (&["--headless", "--dump-dom", "-", "extra"], "extra"),
    ] {
        let output = Command::new(BINARY).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(problem) && stderr.contains("manganese -h"), "{stderr}");
    }
}

#[test]
fn interrupt_while_reading_keeps_stdout_empty_and_reraises() {
    for signal in [Signal::INT, Signal::TERM] {
        let mut child = Command::new(BINARY).args(["--headless", "--dump-dom", "--", "-"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(b"<div>").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        // An empty pipe proves the browser consumed the prefix and still needs EOF.
        while rustix::io::ioctl_fionread(&input).unwrap() != 0 {
            assert!(child.try_wait().unwrap().is_none());
            if Instant::now() >= deadline {
                child.kill().unwrap();
                panic!("prefix not consumed: {:?}", child.wait().unwrap());
            }
            std::thread::yield_now();
        }
        kill_process(Pid::from_child(&child), signal).unwrap();
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                panic!("interrupt blocked: {:?}", child.wait().unwrap());
            }
            std::thread::yield_now();
        }
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.signal(), Some(signal.as_raw()), "{output:?}");
        assert!(output.stdout.is_empty());
        let notice = String::from_utf8(output.stderr).unwrap();
        assert_eq!(notice.lines().count(), 1);
        assert!(notice.starts_with("Interrupted."), "{notice}");
    }
}
