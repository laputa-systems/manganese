mod browser;
mod packet;
mod page;

use std::io::{self, Read, Write};
use std::process::ExitCode;

const USAGE: &str = "usage: manganese --headless (--dump-dom | --screenshot) -\n\
                     Reads HTML from stdin and writes UTF-8 HTML or an 800 by 600 PNG to stdout.";

fn png(width: u32, height: u32, rgba: &[u8]) -> io::Result<Vec<u8>> {
    img_png::encode(
        width, height, img_png::ColorType::Rgba, img_png::BitDepth::Eight, rgba,
        img_png::Compression::Low,
    ).map_err(io::Error::other)
}

fn headless(screenshot: bool) -> io::Result<()> {
    let mut html = Vec::new();
    io::stdin().lock().take(web_protocol::MAX_HTML as u64 + 1).read_to_end(&mut html)?;
    let mut page = browser::Page::load("/".to_owned(), &html)?;
    let output = if screenshot {
        png(800, 600, &page.render(800, 600)?)?
    } else {
        page.dom().as_bytes().to_vec()
    };
    page.stop()?;
    io::stdout().lock().write_all(&output)
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [role] if role == "--page" => return match page::serve() {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        },
        [flag] if flag == "--help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        [flag] if flag == "--version" => {
            println!("Manganese {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        [head, action, source] if head == "--headless" && source == "-"
            && (action == "--dump-dom" || action == "--screenshot") => headless(action == "--screenshot"),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("manganese: {error}");
            if error.kind() == io::ErrorKind::Unsupported { ExitCode::from(3) } else { ExitCode::FAILURE }
        }
    }
}
