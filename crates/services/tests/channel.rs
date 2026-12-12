use std::io::Write;
use std::os::fd::OwnedFd;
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
fn rejects_non_peer_stdin_descriptors() {
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixListener};

    let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let connected_tcp = TcpStream::connect(tcp.local_addr().unwrap()).unwrap();
    let (tcp_peer, _) = tcp.accept().unwrap();
    let name = format!("manganese-channel-{}", std::process::id());
    let listener = UnixListener::bind_addr(&SocketAddr::from_abstract_name(name).unwrap()).unwrap();
    let unconnected = rustix::net::socket(
        rustix::net::AddressFamily::UNIX,
        rustix::net::SocketType::STREAM,
        None,
    ).unwrap();

    for (case, descriptor) in [
        ("TCP peer", OwnedFd::from(connected_tcp)),
        ("Unix listener", OwnedFd::from(listener)),
        ("unconnected Unix socket", unconnected),
    ] {
        let status = worker("probe").stdin(Stdio::from(descriptor)).status().unwrap();
        assert_eq!(status.code(), Some(9), "{case}");
    }
    let status = worker("probe").stdin(Stdio::null()).status().unwrap();
    assert_eq!(status.code(), Some(9), "non-socket");
    drop(tcp_peer);
}

#[test]
fn detects_early_exit_and_unsuccessful_process() {
    let mut process = NetworkProcess::spawn(worker("exit")).unwrap();
    assert!(process.channel().receive().unwrap().is_none());
    assert_eq!(process.finish().unwrap().code(), Some(7));
}

#[test]
fn child_descriptor_setup_preserves_exec_errors() {
    let error = NetworkProcess::spawn(Command::new("/dev/null")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
}

#[test]
fn worker_image_is_explicit_and_loader_overrides_do_not_reach_it() {
    let name = std::path::Path::new(env!("CARGO_BIN_EXE_channel-worker")).file_name().unwrap();
    let mut relative = Command::new(name);
    relative.arg("exchange").env("PATH", std::path::Path::new(env!("CARGO_BIN_EXE_channel-worker")).parent().unwrap());
    assert_eq!(NetworkProcess::spawn(relative).unwrap_err().kind(), std::io::ErrorKind::InvalidInput);

    let mut command = worker("environment");
    command.env("LD_LIBRARY_PATH", "/inherited/library/path").env("LD_PRELOAD", "/inherited/preload.so");
    let mut process = NetworkProcess::spawn(command).unwrap();
    assert_eq!(process.channel().receive().unwrap().unwrap(), b"system loader configuration");
    assert!(process.finish().unwrap().success());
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

#[test]
fn bootstrapped_launch_requires_the_network_greeting() {
    assert!(NetworkProcess::spawn_with_bootstrap(worker("exit"), b"anchor").is_err());
}

#[test]
fn maps_a_sealed_region_across_exec_and_reads_an_unaligned_subrange() {
    let payload: Vec<_> = (0..512 * 1024).map(|index| (index % 251) as u8).collect();
    let (offset, len) = (4093u32, 8192u32);
    let mut process = NetworkProcess::spawn_with_bootstrap(worker("mapped-bootstrap"), &payload).unwrap();
    let request = [offset.to_be_bytes(), len.to_be_bytes()].concat();
    process.channel().send(&request).unwrap();
    let response = process.channel().receive().unwrap().unwrap();
    assert_eq!(response, payload[offset as usize..(offset + len) as usize]);
    assert!(process.finish().unwrap().success());
}
