use std::io;
use std::os::fd::AsFd;
use std::time::Instant;

use rustix::event::{PollFd, PollFlags, Timespec, poll};

pub fn checkpoint() -> io::Result<()> {
    if shell_interrupt::interrupted() { return Err(io::ErrorKind::Interrupted.into()); }
    Ok(())
}

#[test]
fn preempted_browser_starts_no_page() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, ExitCode};

    if std::env::var_os("MANGANESE_ABORT_CHILD").is_none() {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "interrupt::preempted_browser_starts_no_page", "--nocapture"])
            .env("MANGANESE_ABORT_CHILD", "1").output().unwrap();
        assert_eq!(output.status.signal(), Some(libc::SIGINT), "{output:?}");
        assert!(String::from_utf8(output.stderr).unwrap().contains("Interrupted."));
        return;
    }
    let status = shell_interrupt::run(|| {
        // SAFETY: this thread installed the process signal handler in a dedicated test child.
        assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);
        let error = crate::browser::Page::load(crate::cli::BLANK, "/".into(), b"<div></div>", None, &[]).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        ExitCode::SUCCESS
    });
    panic!("interruption returned {status:?} instead of restoring SIGINT");
}

pub fn wait(fd: &impl AsFd, events: PollFlags, deadline: Option<Instant>, cancelled: impl Fn() -> bool) -> io::Result<()> {
    let mut ready = [PollFd::new(fd, events)];
    let timeout = Timespec { tv_sec: 0, tv_nsec: 50_000_000 };
    loop {
        checkpoint()?;
        if cancelled() { return Err(io::ErrorKind::ConnectionAborted.into()); }
        if deadline.is_some_and(|end| Instant::now() >= end) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match poll(&mut ready, Some(&timeout)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Ok(_) if cancelled() => return Err(io::ErrorKind::ConnectionAborted.into()),
            Ok(_) => return checkpoint(),
            Err(error) => return Err(error.into()),
        }
    }
}

pub fn document() -> io::Result<Vec<u8>> {
    let input = io::stdin();
    let mut html = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        wait(&input, PollFlags::IN, None, || false)?;
        let size = (web_protocol::MAX_HTML + 1 - html.len()).min(buffer.len());
        let count = rustix::io::read(&input, &mut buffer[..size])?;
        if count == 0 { return Ok(html); }
        if html.len() + count > web_protocol::MAX_HTML {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "HTML exceeds 1 MiB"));
        }
        html.extend_from_slice(&buffer[..count]);
    }
}

pub fn write(mut data: &[u8]) -> io::Result<()> {
    let output = io::stdout();
    while !data.is_empty() {
        wait(&output, PollFlags::OUT, None, || false)?;
        let count = rustix::io::write(&output, &data[..data.len().min(libc::PIPE_BUF)])?;
        if count == 0 { return Err(io::ErrorKind::WriteZero.into()); }
        data = &data[count..];
    }
    Ok(())
}
