use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use services::{Channel, MAX_FRAME_SIZE};

fn main() {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next();
    if args.next().is_some() { std::process::exit(8); }
    match mode.as_ref().and_then(|mode| mode.to_str()).unwrap_or_default() {
        "exchange" => {
            let mut channel = Channel::attach_stdin().unwrap();
            let request = channel.receive().unwrap().unwrap();
            let mut response = format!("{}:", std::process::id()).into_bytes();
            response.extend(request);
            channel.send(&response).unwrap();
        }
        "mapped-bootstrap" => {
            let (mut channel, region) = Channel::attach_stdin_with_bootstrap().unwrap();
            let request = channel.receive().unwrap().unwrap();
            let offset = u32::from_be_bytes(request[..4].try_into().unwrap()) as usize;
            let len = u32::from_be_bytes(request[4..].try_into().unwrap()) as usize;
            channel.send(region.get(offset, len).unwrap()).unwrap();
        }
        "exit" => std::process::exit(7),
        "environment" => {
            let mut channel = Channel::attach_stdin().unwrap();
            assert!(std::env::var_os("LD_LIBRARY_PATH").is_none());
            assert!(std::env::var_os("LD_PRELOAD").is_none());
            channel.send(b"system loader configuration").unwrap();
        }
        "probe" => {
            if Channel::attach_stdin().is_err() { std::process::exit(9); }
        }
        "oversize" | "truncated" => {
            let mut socket = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
            if mode.is_some_and(|mode| mode == "oversize") {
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
