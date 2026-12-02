#![cfg(target_os = "linux")]

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use async_io::{block_on, initialize_reactor_without_timerfd, Timer};

#[test]
fn reactor_waits_without_a_timerfd() -> io::Result<()> {
    initialize_reactor_without_timerfd()?;

    let timeout = Duration::from_millis(20);
    let start = Instant::now();
    block_on(Timer::after(timeout));
    assert!(start.elapsed() >= timeout);

    for fd in std::fs::read_dir("/proc/self/fd")? {
        assert_ne!(
            std::fs::read_link(fd?.path())?,
            Path::new("anon_inode:[timerfd]")
        );
    }
    assert_eq!(
        initialize_reactor_without_timerfd().unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    Ok(())
}
