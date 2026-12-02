use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU8, Ordering};

use rustix::fs::{SealFlags, fcntl_get_seals};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};

use super::{InlineParcel, RouterTransfer};
use crate::NodeLinkMemory;

fn words(bytes: &[u8], expected: &[u32]) -> bool {
    bytes.len() == expected.len() * 4 && bytes.chunks_exact(4).zip(expected).all(|(field, value)| field == value.to_le_bytes())
}

fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "invalid document body pipe") }

/// A byte-element Mojo data pipe consumer. The owner sends the number of bytes
/// drained back to the producer on the transferred control portal.
#[derive(Debug)]
pub struct BodyPipe {
    mapping: NonNull<u8>,
    capacity: usize,
    offset: usize,
    available: usize,
}

impl Drop for BodyPipe {
    fn drop(&mut self) {
        // SAFETY: this owner holds the complete mapping and exposes no borrowed views of it.
        unsafe { munmap(self.mapping.as_ptr().cast(), self.capacity) }.expect("unmap document body pipe");
    }
}

impl BodyPipe {
    fn from_driver(driver: &[u8], descriptor: OwnedFd) -> io::Result<Self> {
        if driver.len() != 64 { return Err(invalid()); }
        let word = |at| u32::from_le_bytes(driver[at..at + 4].try_into().unwrap()) as usize;
        let (offset, available, capacity) = (word(24), word(28), word(36));
        if !words(&driver[..24], &[8, 5, 24, 1, 1, 0]) || word(32) != 32
            || word(40) != 2 || word(44) != 0 || driver[48..] == [0; 16]
            || capacity != 2 * 1024 * 1024 || offset >= capacity || available > capacity {
            return Err(invalid());
        }
        let file = File::from(descriptor);
        if !fcntl_get_seals(&file)?.contains(SealFlags::SHRINK | SealFlags::GROW) { return Err(invalid()); }
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != capacity as u64 { return Err(invalid()); }
        // SAFETY: the descriptor has a sealed fixed extent. The new shared mapping is not shared as a Rust slice.
        let address = unsafe { mmap(std::ptr::null_mut(), capacity, ProtFlags::READ | ProtFlags::WRITE, MapFlags::SHARED, &file, 0)? };
        Ok(Self { mapping: NonNull::new(address.cast()).expect("Linux selected a nonzero mapping address"), capacity, offset, available })
    }

    /// Adds the byte count carried by a producer control parcel.
    ///
    /// # Errors
    /// Rejects a zero write or a write larger than the remaining capacity.
    pub fn producer_update(&mut self, update: [u8; 4]) -> io::Result<()> {
        let count = u32::from_le_bytes(update) as usize;
        if count == 0 || count > self.capacity - self.available { return Err(invalid()); }
        self.available += count;
        Ok(())
    }

    /// Copies at most the published byte count, wrapping at the end of the ring.
    pub fn read(&mut self, output: &mut [u8]) -> usize {
        let count = output.len().min(self.available);
        let first = count.min(self.capacity - self.offset);
        for (start, slice) in [(self.offset, 0..first), (0, first..count)] {
            for (index, byte) in output[slice].iter_mut().enumerate() {
                let address = self.mapping.as_ptr().wrapping_add(start + index);
                // SAFETY: the sealed extent contains this aligned, initialized byte in a live read/write mapping.
                *byte = unsafe { AtomicU8::from_ptr(address) }.load(Ordering::Relaxed);
            }
        }
        self.available -= count;
        self.offset = (self.offset + count) % self.capacity;
        count
    }
}

/// The shared Mojo message, control portal and byte pipe delivered to a document client.
#[derive(Debug)]
pub struct BodyPipeParcel {
    pub routing: InlineParcel,
    pub payload: Vec<u8>,
    pub portal: RouterTransfer,
    pub body: BodyPipe,
}

impl BodyPipeParcel {
    /// Adopts one network-to-browser shared parcel carrying a byte pipe and its portal.
    ///
    /// # Errors
    /// Rejects unrecognized handle tables, driver objects, mappings and fragment descriptors.
    pub fn receive(frame: &[u8; 320], descriptor: OwnedFd, link: &NodeLinkMemory) -> io::Result<Self> {
        let word = |at| u32::from_le_bytes(frame[at..at + 4].try_into().unwrap());
        let wide = |at| u64::from_le_bytes(frame[at..at + 8].try_into().unwrap());
        let routing = InlineParcel { sublink: wide(48), node_sequence: wide(24), parcel_sequence: wide(56), payload_len: 0 };
        let mut header = routing.channel_header(320, wide(8) as i64);
        header[2] = 1;
        for (at, value) in [(32, 216u32), (80, word(80)), (84, word(84)), (92, 96), (96, 112), (108, 1)] {
            header[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        if frame[..112] != header[..112] || !words(&frame[112..136], &[16, 2, 1, 0, 104, 1])
            || !words(&frame[232..256], &[16, 1, 232, 1 << 16, 72, 64]) {
            return Err(invalid());
        }
        let portal = RouterTransfer::descriptor(frame[136..232].try_into().unwrap(), routing.sublink)?;
        let body = BodyPipe::from_driver(&frame[256..], descriptor)?;
        let payload = link.take_data(word(80), word(84))?;
        Ok(Self { routing: InlineParcel { payload_len: payload.len(), ..routing }, payload, portal, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;
    use std::os::unix::fs::FileExt;
    use std::os::unix::net::UnixStream;
    use rustix::fs::{MemfdFlags, fcntl_add_seals, ftruncate, memfd_create};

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
