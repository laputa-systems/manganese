use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::time::{ClockId, clock_gettime};

const GREETING_BYTES: usize = 80;
const CHANNEL_HEADER: u16 = 16;
const NODE_HEADER: u8 = 24;
const CONNECT_FROM_NON_BROKER: u8 = 1;
pub(super) const NETWORK_PORTALS: u32 = 8;

fn encode(ticks_us: i64, portals: u32) -> [u8; GREETING_BYTES] {
    let mut data = [0; GREETING_BYTES];
    write_channel_header(&mut data, ticks_us, 0);
    let node = &mut data[usize::from(CHANNEL_HEADER)..];
    node[0] = NODE_HEADER;
    node[2] = CONNECT_FROM_NON_BROKER;
    let params = &mut node[usize::from(NODE_HEADER)..];
    params[..4].copy_from_slice(&24u32.to_le_bytes());
    params[12..16].copy_from_slice(&portals.to_le_bytes());
    params[16..20].copy_from_slice(&48u32.to_le_bytes());
    let features = &mut params[24..];
    features[..4].copy_from_slice(&16u32.to_le_bytes());
    features[4..8].copy_from_slice(&1u32.to_le_bytes());
    data
}

pub(super) fn write_channel_header(frame: &mut [u8], ticks_us: i64, handles: u16) {
    let length = u32::try_from(frame.len()).expect("bounded ipcz greeting");
    frame[..2].copy_from_slice(&CHANNEL_HEADER.to_le_bytes());
    frame[2..4].copy_from_slice(&handles.to_le_bytes());
    frame[4..8].copy_from_slice(&length.to_le_bytes());
    frame[8..16].copy_from_slice(&ticks_us.to_le_bytes());
}

pub(super) fn ticks_us() -> i64 {
    let time = clock_gettime(ClockId::Monotonic);
    time.tv_sec * 1_000_000 + time.tv_nsec / 1_000
}

pub(super) fn send(mut stream: &UnixStream) -> io::Result<()> {
    stream.write_all(&encode(ticks_us(), NETWORK_PORTALS))
}

pub(super) fn receive(stream: &UnixStream, timeout: Duration) -> io::Result<u32> {
    let deadline = Instant::now() + timeout;
    let mut data = [0; GREETING_BYTES];
    let mut pending = &mut data[..];
    while !pending.is_empty() {
        let remaining = deadline.checked_duration_since(Instant::now()).ok_or(io::ErrorKind::TimedOut)?;
        let timeout = remaining.try_into().map_err(io::Error::other)?;
        match poll(&mut [PollFd::new(stream, PollFlags::IN)], Some(&timeout)) {
            Err(rustix::io::Errno::INTR) => continue,
            Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
            result => { result?; }
        }
        let (count, handle) = match crate::bootstrap::receive_chunk(stream, pending) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
            result => result?,
        };
        if handle.is_some() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected handle on network greeting"));
        }
        if count == 0 { return Err(io::ErrorKind::UnexpectedEof.into()); }
        pending = &mut pending[count..];
    }
    let ticks = i64::from_le_bytes(data[8..16].try_into().expect("channel header timestamp"));
    let portals = u32::from_le_bytes(data[52..56].try_into().expect("initial portal count"));
    if data != encode(ticks, portals) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unsupported network greeting"));
    }
    Ok(portals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{IoSlice, Read};
    use std::mem::MaybeUninit;
    use std::os::fd::AsFd;
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};

    const FROZEN: &[u8; 80] = include_bytes!("../tests/data/hydrogen-network-greeting.bin");

    #[test]
    fn child_greeting_matches_hydrogen_and_preserves_the_next_frame() {
        let (mut child, mut broker) = UnixStream::pair().unwrap();
        send(&child).unwrap();
        let mut actual = [0; GREETING_BYTES];
        broker.read_exact(&mut actual).unwrap();
        assert!(i64::from_le_bytes(actual[8..16].try_into().unwrap()) > 0);
        actual[8..16].copy_from_slice(&FROZEN[8..16]);
        assert_eq!(&actual, FROZEN);
        child.write_all(FROZEN).unwrap();
        child.write_all(b"next").unwrap();
        receive(&broker, Duration::from_secs(1)).unwrap();
        let mut next = [0; 4];
        broker.read_exact(&mut next).unwrap();
        assert_eq!(&next, b"next");
    }

    #[test]
    fn incomplete_greeting_times_out_with_the_socket_still_open() {
        let (mut child, broker) = UnixStream::pair().unwrap();
        child.write_all(&FROZEN[..40]).unwrap();
        assert_eq!(receive(&broker, Duration::from_millis(50)).unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn rejects_excess_descriptors_without_consuming_the_next_greeting() {
        let (mut child, broker) = UnixStream::pair().unwrap();
        let handles = [child.as_fd(); 3];
        let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(3))];
        let mut control = SendAncillaryBuffer::new(&mut storage);
        assert!(control.push(SendAncillaryMessage::ScmRights(&handles)));
        assert_eq!(sendmsg(&child, &[IoSlice::new(FROZEN)], &mut control, SendFlags::NOSIGNAL).unwrap(), FROZEN.len());
        child.write_all(FROZEN).unwrap();
        assert_eq!(receive(&broker, Duration::from_secs(1)).unwrap_err().kind(), io::ErrorKind::InvalidData);
        receive(&broker, Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn broker_rejects_unexpected_greeting_handles_and_message_types() {
        let (mut child, broker) = UnixStream::pair().unwrap();
        let handles = [child.as_fd()];
        let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = SendAncillaryBuffer::new(&mut storage);
        assert!(control.push(SendAncillaryMessage::ScmRights(&handles)));
        assert_eq!(sendmsg(&child, &[IoSlice::new(FROZEN)], &mut control, SendFlags::NOSIGNAL).unwrap(), FROZEN.len());
        assert_eq!(receive(&broker, Duration::from_secs(1)).unwrap_err().kind(), io::ErrorKind::InvalidData);
        let mut wrong_direction = *FROZEN;
        wrong_direction[18] = 0;
        child.write_all(&wrong_direction).unwrap();
        assert_eq!(receive(&broker, Duration::from_secs(1)).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}
