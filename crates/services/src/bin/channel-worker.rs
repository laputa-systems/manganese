use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use services::{Channel, MAX_FRAME_SIZE};

fn main() {
    match std::env::args().nth(1).unwrap().as_str() {
        "exchange" => {
            let mut channel = Channel::attach_stdin().unwrap();
            let request = channel.receive().unwrap().unwrap();
            let mut response = format!("{}:", std::process::id()).into_bytes();
            response.extend(request);
            channel.send(&response).unwrap();
        }
        "exit" => std::process::exit(7),
        "probe" => {
            if Channel::attach_stdin().is_err() { std::process::exit(9); }
        }
        "oversize" | "truncated" => {
            let mut socket = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
            if std::env::args().nth(1).unwrap() == "oversize" {
                socket.write_all(&((MAX_FRAME_SIZE + 1) as u32).to_be_bytes()).unwrap();
            } else {
                socket.write_all(&3_u32.to_be_bytes()).unwrap();
                socket.write_all(b"ab").unwrap();
            }
        }
        "wait" => {
            let mut channel = Channel::attach_stdin().unwrap();
            let _ = channel.receive();
        }
        _ => std::process::exit(8),
    }
}
