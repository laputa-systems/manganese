#![forbid(unsafe_code)]

use std::io::{self, ErrorKind, Read, Write};
use std::process::Command;
use std::time::Duration;

use asm_headless_fetch::network_role::NetworkRole;
use services::parcel::{HEADER_BYTES, InlineParcel};

fn network_peer(case: &str) {
    let (channel, _invitation) = services::Channel::attach_stdin_with_bootstrap().unwrap();
    let _broker = channel.receive_file_broker().unwrap();
    let (mut socket, _link) = channel.into_linked_stream();
    socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut replies = Vec::new();
    while replies.len() < 2 {
        let mut prefix = [0; 8];
        socket.read_exact(&mut prefix).unwrap();
        let length = u32::from_le_bytes(prefix[4..].try_into().unwrap()) as usize;
        assert!((8..=services::MAX_FRAME_SIZE + HEADER_BYTES).contains(&length));
        let mut frame = vec![0; length];
        frame[..8].copy_from_slice(&prefix);
        socket.read_exact(&mut frame[8..]).unwrap();
        if length != HEADER_BYTES + 88 { continue; }
        let (header, payload) = frame.split_at(HEADER_BYTES);
        if payload[12..20] != [255, 255, 255, 255, 1, 0, 0, 0] { continue; }
        let query = InlineParcel::decode(header.try_into().unwrap()).unwrap();
        let reply = InlineParcel {
            sublink: query.sublink,
            node_sequence: replies.len() as u64,
            parcel_sequence: 0,
            payload_len: 96,
        };
        let mut body = payload.to_vec();
        body[16..20].copy_from_slice(&2u32.to_le_bytes());
        body[80..88].copy_from_slice(&16u64.to_le_bytes());
        body.extend_from_slice(&0u64.to_le_bytes());
        replies.push((reply, body));
    }
    let (first, body) = replies.remove(0);
    socket.write_all(&first.header().unwrap()).unwrap();
    socket.write_all(&body).unwrap();
    let (mut reply, mut body) = replies.pop().unwrap();
    if case == "replay" { reply.node_sequence = first.node_sequence; }
    let mut header = reply.header().unwrap();
    match case {
        "malformed" => header[16] = 0,
        "oversize" => header[4..8].copy_from_slice(&(HEADER_BYTES as u32 + services::MAX_FRAME_SIZE as u32 + 8).to_le_bytes()),
        "unknown" => body[12..16].copy_from_slice(&123u32.to_le_bytes()),
        "replay" => (),
        _ => panic!("unexpected peer case"),
    }
    socket.write_all(&[header.as_slice(), &body].concat()).unwrap();
    io::copy(&mut socket, &mut io::sink()).unwrap();
}

#[test]
fn browser_refuses_invalid_network_replies() {
    if let Ok(case) = std::env::var("PROCESS_HOST_PEER") {
        return network_peer(&case);
    }
    for (case, reason) in [
        ("malformed", "unsupported inline parcel header"),
        ("oversize", "invalid inline parcel extent or handle count"),
        ("replay", "missing native interface version response"),
        ("unknown", "invalid native interface version response"),
    ] {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "browser_refuses_invalid_network_replies"]).env("PROCESS_HOST_PEER", case);
        let Err(error) = NetworkRole::spawn_with_trust_anchor(command, include_bytes!("../data/root.der")) else {
            panic!("browser accepted {case}");
        };
        assert_eq!(error.kind(), ErrorKind::InvalidData, "{case}: {error}");
        assert_eq!(error.to_string(), reason, "{case}");
        eprintln!("browser rejected {case}: {error}");
    }
}
