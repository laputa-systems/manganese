use std::io::{Read, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();

    let mut magic = [0u8; 4];
    if stdin.read_exact(&mut magic).is_err() || &magic != b"MGB1" {
        return ExitCode::FAILURE;
    }
    if stdout.write_all(b"MGB1").and_then(|()| stdout.flush()).is_err() {
        return ExitCode::FAILURE;
    }

    loop {
        let mut header = [0u8; 4];
        let mut filled = 0;
        while filled < header.len() {
            match stdin.read(&mut header[filled..]) {
                Ok(0) => {
                    return if filled == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE };
                }
                Ok(count) => filled += count,
                Err(_) => return ExitCode::FAILURE,
            }
        }
        let size = u32::from_be_bytes(header) as usize;
        let mut record = vec![0u8; size];
        if stdin.read_exact(&mut record).is_err() {
            return ExitCode::FAILURE;
        }
        let text = http_cache::session::run(&record);
        let length = text.len() as u32;
        if stdout.write_all(&length.to_be_bytes()).and_then(|()| stdout.write_all(text.as_bytes())).and_then(|()| stdout.flush()).is_err() {
            return ExitCode::FAILURE;
        }
    }
}
