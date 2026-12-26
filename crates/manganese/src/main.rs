mod browser;
mod cli;
mod interrupt;
mod packet;
mod page;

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
        Command::Help => cli::help().into_bytes(),
        Command::Version => cli::version().into_bytes(),
        Command::DumpDom | Command::Screenshot => {
            let html = interrupt::document()?;
            let mut page = browser::Page::load("/".to_owned(), &html)?;
            let output = if command == Command::Screenshot {
                png(800, 600, &page.render(800, 600)?)?
            } else {
                page.dom().as_bytes().to_vec()
            };
            page.stop()?;
            output
        }
    };
    interrupt::write(&output)
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [role] = args.as_slice() && role == "--page" {
        return match page::serve() {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        };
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
