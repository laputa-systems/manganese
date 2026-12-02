use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU8, Ordering};

use rustix::fs::{SealFlags, fcntl_get_seals};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};

use super::{HEADER_BYTES, InlineParcel, RouterTransfer};
use crate::{DataFragment, NodeLinkMemory, RouterState};

const CAPACITY: usize = 2 * 1024 * 1024;

fn words(bytes: &[u8], expected: &[u32]) -> bool {
    bytes.len() == expected.len() * 4 && bytes.chunks_exact(4).zip(expected).all(|(field, value)| field == value.to_le_bytes())
}

fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "invalid document body pipe") }

/// A byte-element Mojo data pipe consumer. The owner sends the number of bytes
/// drained back to the producer on the transferred control portal.
#[derive(Debug)]
pub struct BodyPipe {
    mapping: PipeMapping,
    offset: usize,
    available: usize,
}

#[derive(Debug)]
struct PipeMapping(NonNull<u8>);

impl PipeMapping {
    fn from_grant(fd: BorrowedFd<'_>) -> io::Result<Self> {
        if !fcntl_get_seals(fd)?.contains(SealFlags::SHRINK | SealFlags::GROW) { return Err(invalid()); }
        let stat = rustix::fs::fstat(fd)?;
        if rustix::fs::FileType::from_raw_mode(stat.st_mode) != rustix::fs::FileType::RegularFile || stat.st_size != CAPACITY as i64 {
            return Err(invalid());
        }
        Self::map_fixed_region(fd)
    }

    fn map_fixed_region(fd: BorrowedFd<'_>) -> io::Result<Self> {
        // SAFETY: the descriptor has a fixed extent. This fresh shared mapping exposes no Rust slices.
        let address = unsafe { mmap(std::ptr::null_mut(), CAPACITY, ProtFlags::READ | ProtFlags::WRITE, MapFlags::SHARED, fd, 0)? };
        Ok(Self(NonNull::new(address.cast()).expect("Linux selected a nonzero mapping address")))
    }

    fn byte(&self, offset: usize) -> &AtomicU8 {
        assert!(offset < CAPACITY);
        let address = self.0.as_ptr().wrapping_add(offset);
        // SAFETY: the sealed extent contains this aligned, initialized byte in a live read/write mapping.
        unsafe { AtomicU8::from_ptr(address) }
    }
}

impl Drop for PipeMapping {
    fn drop(&mut self) {
        // SAFETY: this owner holds the complete mapping and exposes no borrowed views of it.
        unsafe { munmap(self.0.as_ptr().cast(), CAPACITY) }.expect("unmap document body pipe");
    }
}

impl BodyPipe {
    fn from_driver(driver: &[u8], descriptor: OwnedFd) -> io::Result<Self> {
        if driver.len() != 64 { return Err(invalid()); }
        let word = |at| u32::from_le_bytes(driver[at..at + 4].try_into().unwrap()) as usize;
        let (offset, available, capacity) = (word(24), word(28), word(36));
        if !words(&driver[..24], &[8, 5, 24, 1, 1, 0]) || word(32) != 32
            || word(40) != 2 || word(44) != 0 || driver[48..] == [0; 16]
            || capacity != CAPACITY || offset >= capacity || available > capacity {
            return Err(invalid());
        }
        Ok(Self { mapping: PipeMapping::from_grant(descriptor.as_fd())?, offset, available })
    }

    /// Adds the byte count carried by a producer control parcel.
    ///
    /// # Errors
    /// Rejects a zero write or a write larger than the remaining capacity.
    pub fn producer_update(&mut self, update: [u8; 4]) -> io::Result<()> {
        let count = u32::from_le_bytes(update) as usize;
        if count == 0 || count > CAPACITY - self.available { return Err(invalid()); }
        self.available += count;
        Ok(())
    }

    /// Copies at most the published byte count, wrapping at the end of the ring.
    pub fn read(&mut self, output: &mut [u8]) -> usize {
        let count = output.len().min(self.available);
        let first = count.min(CAPACITY - self.offset);
        for (start, slice) in [(self.offset, 0..first), (0, first..count)] {
            for (index, byte) in output[slice].iter_mut().enumerate() {
                *byte = self.mapping.byte(start + index).load(Ordering::Relaxed);
            }
        }
        self.available -= count;
        self.offset = (self.offset + count) % CAPACITY;
        count
    }
}

/// The writing end of a document response body pipe.
#[derive(Debug)]
pub struct BodyPipeProducer {
    mapping: PipeMapping,
    next: usize,
    outstanding: usize,
}

/// The fresh consumer endpoint to attach to the initial URLLoaderClient response.
#[derive(Debug)]
pub struct BodyPipeGrant {
    descriptor: OwnedFd,
    guid: [u8; 16],
}

impl BodyPipeProducer {
    /// Creates the fixed-size byte pipe and the consumer grant for the browser.
    ///
    /// # Errors
    /// Returns an error if Linux cannot create or map the region or generate its identity.
    pub fn create() -> io::Result<(Self, BodyPipeGrant)> {
        let descriptor = crate::node_link::shared_region(CAPACITY)?;
        let mapping = PipeMapping::map_fixed_region(descriptor.as_fd())?;
        let guid = crate::node_link::random_name()?;
        if guid == [0; 16] { return Err(invalid()); }
        Ok((Self { mapping, next: 0, outstanding: 0 }, BodyPipeGrant { descriptor, guid }))
    }

    /// Copies bytes into the ring. Send the returned nonzero count on the control portal.
    /// A full ring accepts zero bytes until a read acknowledgment arrives.
    pub fn write(&mut self, bytes: &[u8]) -> usize {
        let count = bytes.len().min(CAPACITY - self.outstanding);
        let first = count.min(CAPACITY - self.next);
        for (start, slice) in [(self.next, &bytes[..first]), (0, &bytes[first..count])] {
            for (index, byte) in slice.iter().enumerate() {
                self.mapping.byte(start + index).store(*byte, Ordering::Relaxed);
            }
        }
        self.next = (self.next + count) % CAPACITY;
        self.outstanding += count;
        count
    }

    /// Releases space covered by a consumer control parcel.
    ///
    /// # Errors
    /// Rejects a zero read or an acknowledgment exceeding the outstanding writes.
    pub fn consumer_update(&mut self, update: [u8; 4]) -> io::Result<()> {
        let count = u32::from_le_bytes(update) as usize;
        if count == 0 || count > self.outstanding { return Err(invalid()); }
        self.outstanding -= count;
        Ok(())
    }
}

impl BodyPipeGrant {
    /// Encodes the consumer transfer with its payload fragment and control portal.
    /// Reserve the router transfer before sending and commit both reservations after the write.
    ///
    /// # Errors
    /// Rejects invalid routes or a payload length inconsistent with the reserved fragment.
    pub fn into_frame(self, routing: InlineParcel, fragment: &DataFragment<'_>, portal: (u64, u64, &RouterState))
        -> io::Result<([u8; 320], OwnedFd)> {
        let transfer = RouterTransfer::shared_frame(routing, fragment, &[portal])?;
        let (frame, descriptor) = self.attach(transfer)?;
        Ok((frame.try_into().map_err(|_| invalid())?, descriptor))
    }

    /// Encodes a response whose Mojo payload travels inline with the consumer descriptor.
    ///
    /// # Errors
    /// Rejects invalid routes, inconsistent payload lengths and frames above the channel bound.
    pub fn into_inline_frame(self, routing: InlineParcel, payload: &[u8], portal: (u64, u64, &RouterState))
        -> io::Result<(Vec<u8>, OwnedFd)> {
        self.attach(RouterTransfer::frame(routing, payload, &[portal])?)
    }

    fn attach(self, mut frame: Vec<u8>) -> io::Result<(Vec<u8>, OwnedFd)> {
        let driver = frame.len();
        let length = driver + 88;
        if length > HEADER_BYTES + crate::MAX_FRAME_SIZE { return Err(invalid()); }
        let handles = driver - 120;
        frame.resize(length, 0);
        frame[2] = 1;
        for (at, value) in [(4, length as u32), (32, (driver - 16) as u32), (108, 1), (handles + 4, 2), (handles + 8, 1),
            (driver, 16), (driver + 4, 1), (driver + 8, driver as u32), (driver + 12, 1 << 16), (driver + 16, 72), (driver + 20, 64),
            (driver + 24, 8), (driver + 28, 5), (driver + 32, 24), (driver + 36, 1), (driver + 40, 1), (driver + 56, 32),
            (driver + 60, CAPACITY as u32), (driver + 64, 2)] {
            frame[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        frame[driver + 72..].copy_from_slice(&self.guid);
        Ok((frame, self.descriptor))
    }
}

/// The Mojo message, control portal and byte pipe delivered to a document client.
#[derive(Debug)]
pub struct BodyPipeParcel {
    pub routing: InlineParcel,
    pub payload: Vec<u8>,
    pub portal: RouterTransfer,
    pub body: BodyPipe,
}

impl BodyPipeParcel {
    /// Adopts a network-to-browser parcel carrying a byte pipe, its portal and an inline or shared payload.
    ///
    /// # Errors
    /// Rejects unrecognized handle tables, driver objects, mappings and fragment descriptors.
    pub fn receive(frame: &[u8], descriptor: OwnedFd, link: &NodeLinkMemory) -> io::Result<Self> {
        if !(320..=HEADER_BYTES + crate::MAX_FRAME_SIZE).contains(&frame.len()) { return Err(invalid()); }
        let handles = frame.len() - 208;
        let driver = handles + 120;
        let word = |at| u32::from_le_bytes(frame[at..at + 4].try_into().unwrap());
        let wide = |at| u64::from_le_bytes(frame[at..at + 8].try_into().unwrap());
        let shared = word(88) == 0;
        let payload_len = if shared { 0 } else { word(116) as usize };
        let routing = InlineParcel { sublink: wide(48), node_sequence: wide(24), parcel_sequence: wide(56), payload_len };
        let (mut header, header_size) = if shared {
            if handles != 112 { return Err(invalid()); }
            let mut header = routing.channel_header(frame.len(), wide(8) as i64);
            header[80..88].copy_from_slice(&frame[80..88]);
            (header, 112)
        } else {
            if handles != HEADER_BYTES + payload_len + routing.padding() { return Err(invalid()); }
            (routing.encode(wide(8) as i64).map_err(|_| invalid())?, HEADER_BYTES)
        };
        header[2] = 1;
        for (at, value) in [(4, frame.len() as u32), (32, (driver - 16) as u32), (92, (handles - 16) as u32),
            (96, handles as u32), (108, 1)] {
            header[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        if frame[..header_size] != header[..header_size] || !words(&frame[handles..handles + 24], &[16, 2, 1, 0, 104, 1])
            || !words(&frame[driver..driver + 24], &[16, 1, driver as u32, 1 << 16, 72, 64]) {
            return Err(invalid());
        }
        let portal = RouterTransfer::descriptor(frame[handles + 24..driver].try_into().unwrap(), routing.sublink)?;
        let body = BodyPipe::from_driver(&frame[driver + 24..], descriptor)?;
        let payload = if shared { link.take_data(word(80), word(84))? } else {
            frame[HEADER_BYTES..HEADER_BYTES + payload_len].to_vec()
        };
        Ok(Self { routing: InlineParcel { payload_len: payload.len(), ..routing }, payload, portal, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::os::fd::AsFd;
    use std::os::unix::fs::FileExt;
    use std::os::unix::net::UnixStream;
    use rustix::fs::{MemfdFlags, fcntl_add_seals, ftruncate, memfd_create};

    #[test]
    fn transferred_producer_stalls_at_capacity_and_reuses_only_acknowledged_bytes() -> io::Result<()> {
        let (local, remote) = UnixStream::pair()?;
        let browser = crate::node_link::offer(&local)?.connect_broker(8);
        let worker = crate::node_link::accept(&remote)?;
        let (mut producer, grant) = BodyPipeProducer::create()?;
        let payload = vec![36; 2272];
        let fragment = worker.allocate_data(&payload)?.unwrap();
        let state = worker.allocate_router_state()?;
        let portal = worker.allocate_sublinks(2)?;
        let frozen = include_bytes!("../../tests/data/hydrogen-document-client-head.bin");
        let wide = |at| u64::from_le_bytes(frozen[at..at + 8].try_into().unwrap());
        let routing = InlineParcel { sublink: wide(48), node_sequence: wide(24), parcel_sequence: wide(56), payload_len: payload.len() };
        let (frame, fd) = grant.into_frame(routing, &fragment, (portal, portal + 1, &state))?;
        let mut expected = *frozen;
        for dynamic in [8..16, 80..84, 144..152, 160..164, 168..176, 304..320] {
            expected[dynamic.clone()].copy_from_slice(&frame[dynamic]);
        }
        assert_eq!(frame, expected);

        let reservation = state.reserve_transfer()?;
        crate::bootstrap::send_descriptor(&remote, &frame, fd.as_fd())?;
        reservation.sent();
        fragment.sent();
        drop(fd);
        let mut received = [0; 320];
        let received_fd = crate::bootstrap::receive_descriptor(&local, &mut received)?;
        let parcel = BodyPipeParcel::receive(&received, received_fd, &browser)?;
        assert_eq!(parcel.payload, payload);
        let RouterTransfer::Bypassed { state_offset, .. } = parcel.portal else { panic!("expected a live body portal") };
        let _receiver = browser.adopt_router_state(state_offset)?;
        let mut body = parcel.body;
        let original: Vec<_> = (0..CAPACITY - 1).map(|i| (i % 251) as u8).collect();
        let count = producer.write(&original);
        assert_eq!(count, original.len());
        body.producer_update((count as u32).to_le_bytes())?;
        let mut first = [0; 3];
        assert_eq!(body.read(&mut first), 3);
        assert_eq!(first, original[..3]);
        assert!(producer.consumer_update((CAPACITY as u32).to_le_bytes()).is_err());
        assert!(producer.consumer_update(0u32.to_le_bytes()).is_err());
        assert_eq!(producer.write(b"x"), 1);
        body.producer_update(1u32.to_le_bytes())?;
        assert_eq!(producer.write(b"abc"), 0);
        producer.consumer_update(3u32.to_le_bytes())?;
        assert_eq!(producer.write(b"abcd"), 3);
        body.producer_update(3u32.to_le_bytes())?;
        let mut result = vec![0; CAPACITY];
        assert_eq!(body.read(&mut result), CAPACITY);
        assert_eq!(result[..CAPACITY - 4], original[3..]);
        assert_eq!(&result[CAPACITY - 4..], b"xabc");
        Ok(())
    }

    #[test]
    fn inline_document_response_transfers_its_head_and_live_body_handle() -> io::Result<()> {
        let frozen = include_bytes!("../../tests/data/hydrogen-document-client-inline-head.bin");
        let wide = |at| u64::from_le_bytes(frozen[at..at + 8].try_into().unwrap());
        let length = u32::from_le_bytes(frozen[116..120].try_into().unwrap()) as usize;
        let payload = &frozen[HEADER_BYTES..HEADER_BYTES + length];
        let (local, remote) = UnixStream::pair()?;
        let browser = crate::node_link::offer(&local)?.connect_broker(8);
        let worker = crate::node_link::accept(&remote)?;
        assert!(worker.allocate_data(payload)?.is_none());
        let state = worker.allocate_router_state()?;
        let portal = worker.allocate_sublinks(2)?;
        let routing = InlineParcel { sublink: wide(48), node_sequence: wide(24), parcel_sequence: wide(56), payload_len: length };
        let (mut producer, grant) = BodyPipeProducer::create()?;
        let (frame, fd) = grant.into_inline_frame(routing, payload, (portal, portal + 1, &state))?;
        let handles = frozen.len() - 208;
        let mut expected = frozen.to_vec();
        for dynamic in [8..16, handles + 32..handles + 40, handles + 48..handles + 52,
                        handles + 56..handles + 64, frozen.len() - 16..frozen.len()] {
            expected[dynamic.clone()].copy_from_slice(&frame[dynamic]);
        }
        assert_eq!(frame, expected);
        let reservation = state.reserve_transfer()?;
        crate::bootstrap::send_descriptor(&remote, &frame, fd.as_fd())?;
        reservation.sent();
        let mut received = vec![0; frame.len()];
        let received_fd = crate::bootstrap::receive_descriptor(&local, &mut received)?;
        for field in [4, 32, 72, 80, 88, 92, 96, 112, 116, handles + 4, handles + 128] {
            let mut corrupt = received.clone();
            corrupt[field] ^= 1;
            assert!(BodyPipeParcel::receive(&corrupt, received_fd.try_clone()?, &browser).is_err(), "field {field}");
        }
        let parcel = BodyPipeParcel::receive(&received, received_fd, &browser)?;
        assert_eq!(parcel.payload, payload);
        assert_eq!(parcel.routing, routing);
        let RouterTransfer::Bypassed { state_offset, .. } = parcel.portal else { panic!("missing body portal") };
        let _receiver = browser.adopt_router_state(state_offset)?;
        let mut body = parcel.body;
        let count = producer.write(b"document");
        body.producer_update((count as u32).to_le_bytes())?;
        let mut output = [0; 8];
        assert_eq!(body.read(&mut output), 8);
        assert_eq!(&output, b"document");
        Ok(())
    }

    #[test]
    fn document_pipe_consumes_published_bytes_and_wraps_after_the_last_slot() -> io::Result<()> {
        let (local, remote) = UnixStream::pair()?;
        let browser = crate::node_link::offer(&local)?.connect_broker(8);
        let worker = crate::node_link::accept(&remote)?;
        let mut frame = *include_bytes!("../../tests/data/hydrogen-document-client-head.bin");
        let head = vec![47; 2272];
        let fragment = worker.allocate_data(&head)?.unwrap();
        let (offset, stride) = fragment.descriptor();
        assert_eq!(frame[84..88], stride.to_le_bytes());
        frame[80..84].copy_from_slice(&offset.to_le_bytes());
        let capacity = u32::from_le_bytes(frame[292..296].try_into().unwrap());
        let offset = capacity - 3;
        frame[280..284].copy_from_slice(&offset.to_le_bytes());
        frame[284..288].copy_from_slice(&2u32.to_le_bytes());
        let fd = memfd_create("shared-memory-region", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
        ftruncate(&fd, u64::from(capacity))?;
        fcntl_add_seals(&fd, SealFlags::SHRINK | SealFlags::GROW)?;
        let producer = File::from(fd);
        producer.write_all_at(b"abc", u64::from(offset))?;
        producer.write_all_at(b"def", 0)?;
        crate::bootstrap::send_descriptor(&remote, &frame, producer.as_fd())?;
        fragment.sent();
        let mut received = [0; 320];
        let fd = crate::bootstrap::receive_descriptor(&local, &mut received)?;
        for field in [2, 32, 92, 108, 120, 132, 248, 260, 268, 272, 292] {
            let mut invalid = received;
            invalid[field] ^= 1;
            assert!(BodyPipeParcel::receive(&invalid, fd.try_clone()?, &browser).is_err(), "invalid body pipe field {field}");
        }
        let parcel = BodyPipeParcel::receive(&received, fd, &browser)?;
        assert_eq!(parcel.payload, head);
        let mut body = parcel.body;
        let mut result = [0; 8];
        assert_eq!(body.read(&mut result), 2);
        assert_eq!(body.read(&mut result[2..]), 0);
        assert!(body.producer_update(0u32.to_le_bytes()).is_err());
        assert!(body.producer_update((capacity + 1).to_le_bytes()).is_err());
        body.producer_update(4u32.to_le_bytes())?;
        assert_eq!(body.read(&mut result[2..5]), 3);
        assert_eq!(body.read(&mut result[5..]), 1);
        assert_eq!(&result, b"abcdef\0\0");
        Ok(())
    }
}
