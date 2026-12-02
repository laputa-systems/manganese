mod router_state;
pub use router_state::{RouterState, RouterTransferReservation};

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::ptr::NonNull;
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{MemfdFlags, OFlags, SealFlags, fcntl_add_seals, fcntl_getfl, ftruncate, memfd_create};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use rustix::rand::{GetRandomFlags, getrandom};

const PRIMARY_BYTES: usize = 128 * 1024;
const INVITATION_BYTES: usize = 184;
const MAX_INITIAL_PORTALS: u64 = 12;
const BROKER_PORTALS: u32 = 3;
const INITIAL_STATES_OFFSET: usize = 256;
const ROUTER_STATE_BYTES: usize = 64;
const STATUS_OFFSET: usize = 4;
const BLOCK_REGIONS: [(usize, i16); 6] = [(64, 1484), (256, 9), (512, 8), (1024, 4), (2048, 4), (4096, 4)];

pub(super) fn router_block_offset(offset: u32) -> bool {
    let start = INITIAL_STATES_OFFSET + MAX_INITIAL_PORTALS as usize * ROUTER_STATE_BYTES;
    let (stride, blocks) = BLOCK_REGIONS[0];
    let offset = offset as usize;
    offset % stride == 0 && (start + stride..start + stride * blocks as usize).contains(&offset)
}

#[derive(Debug)]
pub(super) struct Mapping(NonNull<libc::c_void>);

// SAFETY: ownership of the mapping can move between threads. No shared bytes are exposed as Rust references.
unsafe impl Send for Mapping {}
// SAFETY: shared references access the published mapping through aligned atomic words. Only its final owner unmaps it.
unsafe impl Sync for Mapping {}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: this owner releases its exact live mapping once, with no outstanding references.
        unsafe { munmap(self.0.as_ptr(), PRIMARY_BYTES) }.expect("unmap node-link memory");
    }
}

impl Mapping {
    fn map(fd: BorrowedFd<'_>) -> io::Result<Self> {
        // SAFETY: mmap creates a new shared mapping and does not overwrite another mapping.
        let address = unsafe { mmap(std::ptr::null_mut(), PRIMARY_BYTES, ProtFlags::READ | ProtFlags::WRITE,
            MapFlags::SHARED, fd, 0)? };
        Ok(Self(NonNull::new(address).expect("Linux selected a nonzero mapping address")))
    }
}

/// Negotiated initial portal ownership and its shared router states.
#[derive(Debug)]
pub struct NodeLinkMemory {
    mapping: Arc<Mapping>,
    local_portals: u32,
    paired_portals: u32,
}

impl NodeLinkMemory {
    /// Reserves consecutive sublinks from the shared primary buffer and returns the first ID.
    ///
    /// # Errors
    /// Returns an error for an empty reservation, an invalid counter, or exhausted IDs.
    pub fn allocate_sublinks(&self, count: u64) -> io::Result<u64> {
        if count == 0 { return Err(io::ErrorKind::InvalidInput.into()); }
        // SAFETY: the live page-aligned mapping contains the ipcz atomic u64 ID generator at offset 8.
        let counter = unsafe { AtomicU64::from_ptr(self.mapping.0.as_ptr().cast::<u64>().add(1)) };
        counter.try_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
            if next < MAX_INITIAL_PORTALS { return None; }
            next.checked_add(count)
        }).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid shared sublink counter"))
    }

    /// Returns the central sublink for a local initial portal.
    ///
    /// # Errors
    /// A surplus portal returns `BrokenPipe`. An index outside the local offer returns `InvalidInput`.
    pub fn initial_sublink(&self, portal: u32) -> io::Result<u64> {
        if portal >= self.local_portals { return Err(io::ErrorKind::InvalidInput.into()); }
        if portal >= self.paired_portals { return Err(io::ErrorKind::BrokenPipe.into()); }
        Ok(u64::from(portal))
    }
}

impl Mapping {
    fn establish(self, local_portals: u32, remote_portals: u32, stable_bit: u32) -> NodeLinkMemory {
        let paired_portals = local_portals.min(remote_portals);
        for index in 0..paired_portals {
            let offset = INITIAL_STATES_OFFSET + index as usize * ROUTER_STATE_BYTES + STATUS_OFFSET;
            self.word(offset).fetch_or(stable_bit, Ordering::Relaxed);
        }
        NodeLinkMemory { mapping: Arc::new(self), local_portals, paired_portals }
    }

    pub(super) fn connect_broker(self, remote_portals: u32) -> NodeLinkMemory {
        self.establish(BROKER_PORTALS, remote_portals, 1)
    }
}

fn random_name() -> io::Result<[u8; 16]> {
    let mut bytes = [0; 16];
    let mut remaining = &mut bytes[..];
    while !remaining.is_empty() {
        let count = rustix::io::retry_on_intr(|| getrandom(&mut *remaining, GetRandomFlags::empty()))?;
        if count == 0 { return Err(io::ErrorKind::UnexpectedEof.into()); }
        remaining = &mut remaining[count..];
    }
    Ok(bytes)
}

fn invitation(ticks: i64, portals: u32, broker: &[u8], receiver: &[u8], guid: &[u8]) -> [u8; INVITATION_BYTES] {
    let mut data = [0; INVITATION_BYTES];
    crate::network_greeting::write_channel_header(&mut data, ticks, 1);

    let node = &mut data[16..];
    node[0] = 24;
    node[16..20].copy_from_slice(&104u32.to_le_bytes());
    let params = &mut node[24..88];
    params[..4].copy_from_slice(&64u32.to_le_bytes());
    params[8..24].copy_from_slice(broker);
    params[24..40].copy_from_slice(receiver);
    params[44..48].copy_from_slice(&portals.to_le_bytes());
    params[56..60].copy_from_slice(&88u32.to_le_bytes());

    let features = &mut node[88..104];
    features[..4].copy_from_slice(&16u32.to_le_bytes());
    features[4..8].copy_from_slice(&1u32.to_le_bytes());
    let objects = &mut node[104..120];
    objects[..4].copy_from_slice(&16u32.to_le_bytes());
    objects[4..8].copy_from_slice(&1u32.to_le_bytes());
    objects[8..12].copy_from_slice(&120u32.to_le_bytes());
    objects[14..16].copy_from_slice(&1u16.to_le_bytes());

    let object_data = &mut node[120..];
    object_data[..4].copy_from_slice(&48u32.to_le_bytes());
    object_data[4..8].copy_from_slice(&40u32.to_le_bytes());
    object_data[8..12].copy_from_slice(&8u32.to_le_bytes());
    object_data[12..16].copy_from_slice(&1u32.to_le_bytes());
    let buffer = &mut object_data[16..];
    buffer[..4].copy_from_slice(&32u32.to_le_bytes());
    buffer[4..8].copy_from_slice(&(PRIMARY_BYTES as u32).to_le_bytes());
    buffer[8..12].copy_from_slice(&2u32.to_le_bytes());
    buffer[16..].copy_from_slice(guid);
    data
}

pub(super) fn offer(stream: &UnixStream) -> io::Result<Mapping> {
    static BROKER: OnceLock<[u8; 16]> = OnceLock::new();
    let broker = match BROKER.get() {
        Some(broker) => broker,
        None => {
            let name = random_name()?;
            BROKER.get_or_init(|| name)
        }
    };
    let frame = invitation(crate::network_greeting::ticks_us(), BROKER_PORTALS, broker, &random_name()?, &random_name()?);
    let fd = memfd_create("shared-memory-region", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | MemfdFlags::NOEXEC_SEAL)?;
    ftruncate(&fd, PRIMARY_BYTES as u64)?;
    fcntl_add_seals(&fd, SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL)?;
    let mapping = Mapping::map(fd.as_fd())?;
    // SAFETY: only this process owns the new, fixed-size, zero-filled region until descriptor transfer.
    let bytes = unsafe { std::slice::from_raw_parts_mut(mapping.0.as_ptr().cast::<u8>(), PRIMARY_BYTES) };
    bytes[..8].copy_from_slice(&1u64.to_le_bytes());
    bytes[8..16].copy_from_slice(&MAX_INITIAL_PORTALS.to_le_bytes());
    let mut offset = INITIAL_STATES_OFFSET + MAX_INITIAL_PORTALS as usize * ROUTER_STATE_BYTES;
    for (stride, count) in BLOCK_REGIONS {
        offset += stride * count as usize;
        let last_next = offset - stride + 2;
        bytes[last_next..last_next + 2].copy_from_slice(&(-count).to_le_bytes());
    }
    crate::bootstrap::send_descriptor(stream, &frame, fd.as_fd())?;
    Ok(mapping)
}

pub(super) fn accept(stream: &UnixStream) -> io::Result<NodeLinkMemory> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid network node-link invitation");
    let mut frame = [0; INVITATION_BYTES];
    let fd = crate::bootstrap::receive_descriptor(stream, &mut frame)?;
    let ticks = i64::from_le_bytes(frame[8..16].try_into().expect("channel timestamp"));
    let portals = u32::from_le_bytes(frame[84..88].try_into().expect("initial portal count"));
    if frame != invitation(ticks, portals, &frame[48..64], &frame[64..80], &frame[168..184]) {
        return Err(invalid());
    }
    let mode = fcntl_getfl(&fd)?;
    if (mode & OFlags::ACCMODE) != OFlags::RDWR || mode.contains(OFlags::PATH) { return Err(invalid()); }
    let file = File::from(fd);
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != PRIMARY_BYTES as u64 { return Err(invalid()); }
    Ok(Mapping::map(file.as_fd())?.establish(crate::network_greeting::NETWORK_PORTALS, portals, 2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::FileExt;

    const FROZEN: &[u8; INVITATION_BYTES] = include_bytes!("../tests/data/hydrogen-broker-invitation.bin");

    #[test]
    fn browser_sends_the_frozen_invitation_and_initializes_the_link_memory() -> io::Result<()> {
        let (browser, child) = UnixStream::pair()?;
        let owner = offer(&browser)?;
        let mut frame = [0; INVITATION_BYTES];
        let file = File::from(crate::bootstrap::receive_descriptor(&child, &mut frame)?);
        for field in [8..16, 48..64, 64..80, 168..184] {
            assert!(frame[field.clone()].iter().any(|byte| *byte != 0));
            frame[field.clone()].copy_from_slice(&FROZEN[field]);
        }
        assert_eq!(&frame, FROZEN);
        let mut snapshot = vec![0; PRIMARY_BYTES];
        file.read_exact_at(&mut snapshot, 0)?;
        assert_eq!(u64::from_le_bytes(snapshot[..8].try_into().unwrap()), 1);
        assert_eq!(u64::from_le_bytes(snapshot[8..16].try_into().unwrap()), 12);
        assert!(snapshot[16..1024].iter().all(|byte| *byte == 0));
        let mut base = 1024;
        for (stride, count) in BLOCK_REGIONS {
            let mut index = 0;
            for step in 1..=count {
                let next = base + index * stride + 2;
                let relative = i16::from_le_bytes(snapshot[next..next + 2].try_into().unwrap());
                index = (index as isize + 1 + relative as isize).try_into().unwrap();
                assert_eq!(index, (step % count) as usize);
            }
            base += stride * count as usize;
        }

        use std::io::Write;
        crate::bootstrap::send_descriptor(&browser, &FROZEN[..16], file.as_fd())?;
        (&browser).write_all(&FROZEN[16..])?;
        let peer = accept(&child)?;
        let owner = owner.connect_broker(crate::network_greeting::NETWORK_PORTALS);
        for index in 0..3 {
            assert_eq!(owner.initial_sublink(index)?, u64::from(index));
            assert_eq!(peer.initial_sublink(index)?, u64::from(index));
        }
        for index in 3..8 {
            assert_eq!(peer.initial_sublink(index).unwrap_err().kind(), io::ErrorKind::BrokenPipe);
            assert_eq!(owner.initial_sublink(index).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
        assert_eq!(peer.initial_sublink(8).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        file.read_exact_at(&mut snapshot, 0)?;
        for index in 0..12 {
            let start = 256 + 64 * index + 4;
            let status = u32::from_le_bytes(snapshot[start..start + 4].try_into().unwrap());
            assert_eq!(status, if index < 3 { 3 } else { 0 });
        }
        drop(file);
        assert_eq!(peer.allocate_sublinks(2)?, 12);
        assert_eq!(owner.allocate_sublinks(u64::MAX).unwrap_err().kind(), io::ErrorKind::InvalidData);
        drop(peer);
        assert_eq!(owner.allocate_sublinks(1)?, 14);
        Ok(())
    }

    #[test]
    fn rejects_mismatched_invitation_and_buffer() -> io::Result<()> {
        let (browser, child) = UnixStream::pair()?;
        let fd = memfd_create("test-link", MemfdFlags::CLOEXEC)?;
        ftruncate(&fd, (PRIMARY_BYTES - 1) as u64)?;
        crate::bootstrap::send_descriptor(&browser, FROZEN, fd.as_fd())?;
        assert_eq!(accept(&child).unwrap_err().kind(), io::ErrorKind::InvalidData);
        ftruncate(&fd, PRIMARY_BYTES as u64)?;
        let mut invalid = *FROZEN;
        invalid[132..136].fill(0);
        crate::bootstrap::send_descriptor(&browser, &invalid, fd.as_fd())?;
        assert_eq!(accept(&child).unwrap_err().kind(), io::ErrorKind::InvalidData);
        Ok(())
    }
}
