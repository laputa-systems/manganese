//! Browser log lines on stderr in Chromium's format, which log readers parse.

use std::fmt;
use std::io::Write as _;
use std::panic::Location;

use rustix::time::{ClockId, clock_gettime};

#[track_caller]
pub(crate) fn error(message: fmt::Arguments<'_>) {
    let location = Location::caller();
    let now = clock_gettime(ClockId::Realtime);
    let seconds = now.tv_sec;
    // SAFETY: an all-zero tm holds valid integers and a null zone name.
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers refer to live values of the types localtime_r expects.
    let converted = !unsafe { libc::localtime_r(&raw const seconds, &raw mut local) }.is_null();
    let time = if converted {
        format!("{:02}{:02}/{:02}{:02}{:02}.{:06}:", local.tm_mon + 1, local.tm_mday,
            local.tm_hour, local.tm_min, local.tm_sec, now.tv_nsec / 1000)
    } else { String::new() };
    let line = format!("[{}:{}:{time}ERROR:{}:{}] {message}\n", std::process::id(),
        rustix::thread::gettid().as_raw_pid(), location.file(), location.line());
    // A closed stderr leaves no other place to report to.
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}
