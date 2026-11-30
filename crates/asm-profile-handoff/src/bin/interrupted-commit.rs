use std::path::PathBuf;
use std::process::ExitCode;
use std::time::SystemTime;

use asm_profile_handoff::{INTERRUPTED_COOKIES, INTERRUPTED_DELETE, manganese_cookie, open_cookies};
use profile_cookies::{ChromeTime, SessionCookies};

fn main() -> ExitCode {
    let Some(profile) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: interrupted-commit PROFILE");
        return ExitCode::from(2);
    };
    let mut store = open_cookies(&profile, SessionCookies::Discard);
    let loaded = store.load().expect("the Rust store loads the committed cookies");
    let now = ChromeTime::from_system_time(SystemTime::now());
    for cookie in loaded.cookies.iter().filter(|cookie| cookie.name == INTERRUPTED_DELETE) {
        store.delete(cookie).expect("the delete is queued");
    }
    for index in 0..INTERRUPTED_COOKIES {
        let mut cookie = manganese_cookie(&format!("interrupted_{index}"), now);
        cookie.value = "x".repeat(2048);
        store.add(&cookie).expect("the addition is queued");
    }
    match store.flush() {
        Ok(report) => {
            eprintln!("interrupted-commit: the commit completed: {report:?}");
            ExitCode::from(3)
        }
        Err(error) => {
            eprintln!("interrupted-commit: the commit failed without interruption: {error}");
            ExitCode::from(4)
        }
    }
}
