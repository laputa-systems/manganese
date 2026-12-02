use std::io::Write;
use std::process::{Command, Stdio};
use services::{Channel, NetworkProcess, MAX_FRAME_SIZE};

fn worker(mode: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_channel-worker"));
    command.arg(mode).stdout(Stdio::null()).stderr(Stdio::null());
    command
}

#[test]
fn exchanges_frames_with_an_execed_worker() {
    let mut process = NetworkProcess::spawn(worker("exchange")).unwrap();
    process.channel().send(b"request").unwrap();
    let response = process.channel().receive().unwrap().unwrap();
    let text = std::str::from_utf8(&response).unwrap();
    let (pid, payload) = text.split_once(':').unwrap();
    assert_eq!(pid.parse::<u32>().unwrap(), process.id());
    assert_ne!(process.id(), std::process::id());
    assert_eq!(payload, "request");
    assert!(process.finish().unwrap().success());
}

#[test]
fn detects_early_exit_and_unsuccessful_process() {
    let mut process = NetworkProcess::spawn(worker("exit")).unwrap();
    assert!(process.channel().receive().unwrap().is_none());
    assert_eq!(process.finish().unwrap().code(), Some(7));
}

#[test]
fn rejects_malformed_and_truncated_frames() {
    for mode in ["oversize", "truncated"] {
        let mut process = NetworkProcess::spawn(worker(mode)).unwrap();
        assert!(process.channel().receive().is_err());
        assert!(process.finish().unwrap().success());
    }
}

#[test]
fn rejects_oversize_before_writing() {
    let mut process = NetworkProcess::spawn(worker("exchange")).unwrap();
    assert_eq!(process.channel().send(&vec![0; MAX_FRAME_SIZE + 1]).unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
    process.terminate().unwrap();
}

#[test]
fn cancellation_unblocks_a_blocked_read_and_reaps_the_child() {
    let mut process = NetworkProcess::spawn(worker("wait")).unwrap();
    let cancel = process.channel().cancellation().unwrap();
    let thread = std::thread::spawn(move || cancel.cancel().unwrap());
    assert!(process.channel().receive().unwrap().is_none());
    thread.join().unwrap();
    process.terminate().unwrap();
}

#[test]
fn peer_close_is_observable() {
    let (left, mut right) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut channel = Channel::from_stream(left);
    right.write_all(&3_u32.to_be_bytes()).unwrap();
    right.write_all(b"ab").unwrap();
    drop(right);
    assert_eq!(channel.receive().unwrap_err().kind(), std::io::ErrorKind::UnexpectedEof);
}
