use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

const RECORDS: [&str; 8] = ["host0-alpn0", "host7-alpn0", "host9-alpn1", "alpn-count8", "proto-len32", "random37", "random95", "random96"];

fn exchange(requests: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tls-handshake")).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("the candidate starts");
    let mut stdin = child.stdin.take().expect("a candidate stdin");
    let mut stdout = child.stdout.take().expect("a candidate stdout");
    stdin.write_all(b"MGB1").expect("the protocol header is sent");
    let mut magic = [0u8; 4];
    stdout.read_exact(&mut magic).expect("the candidate answers the header");
    assert_eq!(&magic, b"MGB1");
    let mut responses = Vec::new();
    for request in requests {
        stdin.write_all(&(request.len() as u32).to_be_bytes()).and_then(|()| stdin.write_all(request)).expect("the record is sent");
        let mut size = [0u8; 4];
        stdout.read_exact(&mut size).expect("a response length");
        let mut response = vec![0u8; u32::from_be_bytes(size) as usize];
        stdout.read_exact(&mut response).expect("a response");
        responses.push(response);
    }
    drop(stdin);
    assert!(child.wait().expect("the candidate exits").success());
    responses
}

#[test]
fn engine_client_hellos_match_the_qualified_records() {
    let records = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/records");
    let requests: Vec<Vec<u8>> = RECORDS.iter().map(|name| std::fs::read(records.join(format!("{name}.in"))).expect("a recorded input")).collect();
    let responses = exchange(&requests);
    for (name, response) in RECORDS.iter().zip(responses) {
        let golden = std::fs::read(records.join(format!("{name}.out"))).expect("a recorded BoringSSL output");
        assert_eq!(response, golden, "record {name}");
    }
}

#[test]
fn a_host_starting_with_nul_is_an_invalid_record() {
    let mut request = vec![1, 0, 3, 0, b'a', b'b', 1, 2];
    request.extend_from_slice(b"h2");
    assert_eq!(exchange(&[request]), [b"invalid record".to_vec()]);
}
