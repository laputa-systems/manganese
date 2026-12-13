//! Bounded Linux shared-memory regions carried by owned IPC descriptors.

use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt;

use rustix::fs::{FileType, MemfdFlags, OFlags, SealFlags, fcntl_add_seals, fcntl_getfl, fstat, ftruncate, memfd_create};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};

use crate::MAX_FRAME_SIZE;

const FIXED_EXTENT: SealFlags = SealFlags::SHRINK.union(SealFlags::GROW);

fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "invalid shared-memory region") }

fn checked_range(size: usize, offset: usize, len: usize) -> Option<Range<usize>> {
    let end = offset.checked_add(len)?;
    (end <= size).then_some(offset..end)
}

#[derive(Debug)]
struct Region {
    fd: OwnedFd,
    size: usize,
}

impl Region {
    fn receive(fd: OwnedFd, access: OFlags) -> io::Result<Self> {
        let mode = fcntl_getfl(&fd).map_err(|_| invalid())?;
        if mode.intersects(OFlags::PATH | OFlags::APPEND) || (mode & OFlags::ACCMODE) != access {
            return Err(invalid());
        }
        let stat = fstat(&fd)?;
        let size = usize::try_from(stat.st_size).map_err(|_| invalid())?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || !(1..=MAX_FRAME_SIZE).contains(&size) {
            return Err(invalid());
        }
        Ok(Self { fd, size })
    }
}

/// An exclusively owned writable region before it is shared or sealed.
#[derive(Debug)]
pub struct WritableRegion {
    file: File,
    size: usize,
}

impl WritableRegion {
    /// Creates a zero-filled region in `1..=MAX_FRAME_SIZE`.
    pub fn new(size: usize) -> io::Result<Self> {
        if !(1..=MAX_FRAME_SIZE).contains(&size) { return Err(io::ErrorKind::InvalidInput.into()); }
        let fd = memfd_create("shared-memory-region", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | MemfdFlags::NOEXEC_SEAL)?;
        ftruncate(&fd, size as u64)?;
        Ok(Self { file: File::from(fd), size })
    }

    /// Initializes a byte range within the region.
    pub fn write(&mut self, offset: usize, bytes: &[u8]) -> io::Result<()> {
        checked_range(self.size, offset, bytes.len()).ok_or(io::ErrorKind::InvalidInput)?;
        self.file.write_all_at(bytes, offset as u64)
    }

    /// Consumes the writable capability and returns an extent-sealed read-only descriptor.
    pub fn into_read_only(self) -> io::Result<ReadOnlyRegion> {
        fcntl_add_seals(&self.file, FIXED_EXTENT | SealFlags::SEAL)?;
        let fd = File::open(format!("/proc/self/fd/{}", self.file.as_raw_fd()))?.into();
        Ok(ReadOnlyRegion(Region { fd, size: self.size }))
    }

    pub(crate) fn into_shared(self) -> io::Result<UnsafeRegion> {
        fcntl_add_seals(&self.file, FIXED_EXTENT | SealFlags::SEAL)?;
        Ok(UnsafeRegion(Region { fd: self.file.into(), size: self.size }))
    }
}

/// A transferable read-only descriptor whose sender may retain a writer.
#[derive(Debug)]
pub struct ReadOnlyRegion(Region);

impl ReadOnlyRegion {
    /// Takes ownership of a received descriptor after checking access mode and extent.
    pub fn receive(fd: OwnedFd) -> io::Result<Self> {
        Region::receive(fd, OFlags::RDONLY).map(Self)
    }

    /// Consumes the region and returns its descriptor for transfer.
    pub fn into_descriptor(self) -> OwnedFd { self.0.fd }

    /// Maps the whole bounded region. Use `ReadOnlyMapping::get` for a checked subrange.
    pub fn map(self) -> io::Result<ReadOnlyMapping> {
        let Region { fd, size } = self.0;
        let mut bytes = vec![0; size];
        // SAFETY: the checked regular file is readable and the mapping is fresh.
        let address = unsafe { mmap(std::ptr::null_mut(), size, ProtFlags::READ, MapFlags::SHARED, &fd, 0)? };
        for (offset, byte) in bytes.iter_mut().enumerate() {
            // SAFETY: the offset is in bounds. Never borrow memory a sender can still write.
            *byte = unsafe { address.cast::<u8>().add(offset).read_volatile() };
        }
        // SAFETY: no pointers to this mapping escape the copy.
        unsafe { munmap(address, size)? };
        Ok(ReadOnlyMapping { bytes })
    }
}

/// An owned snapshot of a read-only mapping. Validate its contents before use.
#[derive(Debug)]
pub struct ReadOnlyMapping {
    bytes: Vec<u8>,
}

impl ReadOnlyMapping {
    /// Borrows all copied bytes.
    pub fn as_bytes(&self) -> &[u8] { &self.bytes }

    /// Borrows a subrange after checking overflow and the mapped extent.
    pub fn get(&self, offset: usize, len: usize) -> Option<&[u8]> {
        Some(&self.as_bytes()[checked_range(self.bytes.len(), offset, len)?])
    }
}

/// Shared writable memory. Retained aliases are allowed, so consumers must use
/// atomics or their protocol's synchronization and cannot borrow plain shared slices.
#[derive(Debug)]
pub(crate) struct UnsafeRegion(Region);

impl UnsafeRegion {
    pub(crate) fn receive(fd: OwnedFd, size: usize) -> io::Result<Self> {
        let region = Region::receive(fd, OFlags::RDWR)?;
        if region.size != size { return Err(invalid()); }
        Ok(Self(region))
    }

    pub(crate) fn as_fd(&self) -> BorrowedFd<'_> { self.0.fd.as_fd() }

    pub(crate) fn into_descriptor(self) -> OwnedFd { self.0.fd }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_validation_agrees_with_wide_arithmetic() {
        let edges = [0, 1, 4095, 4096, MAX_FRAME_SIZE - 1, MAX_FRAME_SIZE, MAX_FRAME_SIZE + 1, usize::MAX - 1, usize::MAX];
        for size in edges.into_iter().take(6) {
            for offset in edges {
                for len in edges {
                    let end = offset as u128 + len as u128;
                    assert_eq!(checked_range(size, offset, len), (end <= size as u128).then(|| offset..end as usize));
                }
            }
        }
        let mut state = 0x6d67_5f73_686d_0001_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as usize
        };
        for _ in 0..20_000 {
            let size = next() % (MAX_FRAME_SIZE + 1);
            let offset = next() >> (next() % usize::BITS as usize);
            let len = next() >> (next() % usize::BITS as usize);
            let end = offset as u128 + len as u128;
            assert_eq!(checked_range(size, offset, len), (end <= size as u128).then(|| offset..end as usize));
        }
    }

    #[test]
    fn read_only_snapshot_survives_a_retained_writer() -> io::Result<()> {
        let mut writable = WritableRegion::new(5)?;
        assert!(writable.write(usize::MAX, b"x").is_err());
        assert!(writable.write(4, b"xx").is_err());
        writable.write(0, b"trust")?;
        let alias = writable.file.try_clone()?;
        let fd = writable.into_read_only()?.into_descriptor();
        assert_eq!(ftruncate(&alias, 0), Err(rustix::io::Errno::PERM));
        assert!(ReadOnlyRegion::receive(alias.try_clone()?.into()).is_err());
        let mapping = ReadOnlyRegion::receive(fd)?.map()?;
        alias.write_all_at(b"other", 0)?;
        assert_eq!(mapping.as_bytes(), b"trust");
        assert_eq!(mapping.get(1, 3), Some(&b"rus"[..]));
        assert_eq!(mapping.get(5, 0), Some(&b""[..]));
        assert_eq!(mapping.get(1, usize::MAX), None);
        Ok(())
    }

    #[test]
    fn shared_adoption_checks_mode_and_size() -> io::Result<()> {
        for size in [0, 15, 17, MAX_FRAME_SIZE + 1] {
            let region = WritableRegion::new(16)?;
            ftruncate(&region.file, size as u64)?;
            fcntl_add_seals(&region.file, FIXED_EXTENT)?;
            assert!(UnsafeRegion::receive(region.file.into(), 16).is_err(), "{size}");
        }
        let region = WritableRegion::new(16)?.into_shared()?;
        let readonly = File::open(format!("/proc/self/fd/{}", region.as_fd().as_raw_fd()))?;
        assert!(UnsafeRegion::receive(readonly.into(), 16).is_err());
        assert!(UnsafeRegion::receive(region.into_descriptor(), 16).is_ok());
        Ok(())
    }
}
