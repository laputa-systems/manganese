use fastwebsockets::{Frame, OpCode, Payload, Role, WebSocketError, after_handshake_split};
use futures_lite::{future::block_on, io::Cursor};
use std::io;

fn frame_bytes() -> Vec<u8> {
  let mut frame = Frame::new(true, OpCode::Binary, Some([1, 2, 3, 4]), Payload::Owned(b"payload".to_vec()));
  frame.set_rsv1(true);
  let mut buffer = Vec::new();
  frame.write(&mut buffer).to_vec()
}

#[test]
fn a_frame_writes_the_reserved1_bit() {
  let bytes = frame_bytes();
  assert_eq!(bytes[0] & 0x40, 0x40);
  assert_eq!(bytes[0] & 0x30, 0);
}

#[test]
fn the_reader_returns_reserved1_only_when_the_extension_allows_it() {
  let (mut reader, _) = after_handshake_split(Cursor::new(frame_bytes()), Cursor::new(Vec::new()), Role::Client);
  let mut reply = |_frame: Frame<'_>| async { Ok::<(), io::Error>(()) };
  assert!(matches!(block_on(reader.read_frame(&mut reply)), Err(WebSocketError::ReservedBitsNotZero)));
}

#[test]
fn an_extension_reads_reserved1_frames_unchanged() {
  let (mut reader, _) = after_handshake_split(Cursor::new(frame_bytes()), Cursor::new(Vec::new()), Role::Client);
  reader.set_allow_rsv1(true);
  let mut reply = |_frame: Frame<'_>| async { Ok::<(), io::Error>(()) };
  let frame = block_on(reader.read_frame(&mut reply)).unwrap();
  assert!(frame.rsv1());
  assert_eq!(frame.opcode, OpCode::Binary);
  assert_eq!(&frame.payload[..], b"payload");
}

#[test]
fn reserved2_and_reserved3_stay_rejected_when_reserved1_is_allowed() {
  for byte in [0xa1, 0x91] {
    let mut bytes = frame_bytes();
    bytes[0] = byte;
    let (mut reader, _) = after_handshake_split(Cursor::new(bytes), Cursor::new(Vec::new()), Role::Client);
    reader.set_allow_rsv1(true);
    let mut reply = |_frame: Frame<'_>| async { Ok::<(), io::Error>(()) };
    assert!(matches!(block_on(reader.read_frame(&mut reply)), Err(WebSocketError::ReservedBitsNotZero)));
  }
}
