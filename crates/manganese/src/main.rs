mod browser;
mod child;
mod cli;
mod devtools;
mod identity;
mod interrupt;
mod network;
mod packet;
mod page;
mod resources;
mod storage;

use cli::Command;
use std::io;
use std::process::ExitCode;

fn png(width: u32, height: u32, rgba: &[u8]) -> io::Result<Vec<u8>> {
    img_png::encode(
        width, height, img_png::ColorType::Rgba, img_png::BitDepth::Eight, rgba,
        img_png::Compression::Low,
    ).map_err(io::Error::other)
}

fn run(command: Command) -> io::Result<()> {
    interrupt::checkpoint()?;
    let output = match command {
        Command::DevTools { port, profile, user_agent } => return devtools::serve(port, profile.as_deref(), user_agent),
        Command::Help => cli::help().into_bytes(),
        Command::Version => cli::version().into_bytes(),
        Command::DumpDom | Command::Screenshot => {
            let html = interrupt::document()?;
            let (mut page, dom) = browser::Page::load(cli::BLANK, "/".to_owned(), &html, None, &[])?;
            if page.take_request()?.is_some() {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "network requests need a live page"));
            }
            let output = if command == Command::Screenshot {
                page.screenshot(800, 600, browser::Capture::Viewport)?
            } else {
                dom.into_bytes()
            };
            page.stop()?;
            output
        }
    };
    interrupt::write(&output)
}

fn page_main() -> ExitCode {
    // musl reports only the mapped part of the process's initial stack.
    // Vanadium needs stable stack bounds. The process-wide filter denies
    // pthread_join's futex wake, so the page thread must exit the process.
    let agent = std::thread::Builder::new().stack_size(32 << 20).spawn(|| {
        let outcome = std::panic::catch_unwind(page::run);
        std::process::exit(if matches!(outcome, Ok(Ok(()))) { 0 } else { 1 })
    });
    match agent {
        Ok(thread) => thread.join().unwrap_or(ExitCode::FAILURE),
        Err(_) => ExitCode::FAILURE,
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [role] = args.as_slice() && role == "--page" { return page_main(); }
    if let [role] = args.as_slice() && role == "--network" {
        return if network::run().is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    shell_interrupt::run(|| {
        let command = match cli::parse(&args) {
            Ok(command) => command,
            Err(message) => {
                eprintln!("manganese: {message}. Try 'manganese -h'.");
                return ExitCode::from(2);
            }
        };
        match run(command) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) if shell_interrupt::interrupted() => ExitCode::FAILURE,
            Err(error) => {
                eprintln!("manganese: {error}");
                if error.kind() == io::ErrorKind::Unsupported { ExitCode::from(3) } else { ExitCode::FAILURE }
            }
        }
    })
}
