use std::fs::File;
use std::io::{self, IoSlice};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::ptr;

use rustix::fs::{MemfdFlags, OFlags, SealFlags, fcntl_add_seals, fcntl_getfl, ftruncate, memfd_create};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use rustix::net::{
    AncillaryDrain, RecvAncillaryMessage, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, send, sendmsg,
};

use crate::MAX_FRAME_SIZE;

const VERSION: u8 = 1;

#[repr(C)]
struct ControlSpace {
    alignment: [libc::cmsghdr; 0],
    bytes: [u8; rustix::cmsg_space!(ScmRights(1))],
}

pub(crate) fn queue(stream: &UnixStream, bytes: &[u8]) -> io::Result<()> {
    if bytes.is_empty() || bytes.len() > MAX_FRAME_SIZE {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid bootstrap size"));
    }
    let memory = memfd_create("manganese-bootstrap",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | MemfdFlags::NOEXEC_SEAL)?;
    let length = bytes.len();
    ftruncate(&memory, length as u64)?;
    fcntl_add_seals(&memory, SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL)?;
    // SAFETY: the fresh memfd has a fixed extent and the mapping has no preexisting references.
    let mapping = unsafe { mmap(ptr::null_mut(), length, ProtFlags::READ | ProtFlags::WRITE,
        MapFlags::SHARED, &memory, 0)? };
    // SAFETY: the new writable mapping has length bytes and cannot overlap the source slice.
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), mapping.cast::<u8>(), length) };
    // SAFETY: this exact mapping has no live references and has not been unmapped.
    unsafe { munmap(mapping, length)? };

    let readonly = File::open(format!("/proc/self/fd/{}", memory.as_raw_fd()))?;
    drop(memory);
    send_descriptor(stream, &[VERSION], readonly.as_fd())
}

pub(super) fn send_descriptor(stream: &UnixStream, bytes: &[u8], fd: BorrowedFd<'_>) -> io::Result<()> {
    let sent = send_chunk(stream, bytes, fd)?;
    let mut tail = &bytes[sent..];
    while !tail.is_empty() {
        let count = rustix::io::retry_on_intr(|| send(stream, tail, SendFlags::DONTWAIT | SendFlags::NOSIGNAL))?;
        if count == 0 { return Err(io::ErrorKind::WriteZero.into()); }
        tail = &tail[count..];
    }
    Ok(())
}

/// Sends the initial bytes of a frame together with one descriptor, without blocking.
///
/// # Errors
/// A caller may retry WouldBlock. After a successful send, write the unsent suffix without a descriptor.
pub fn send_chunk(stream: &UnixStream, bytes: &[u8], fd: BorrowedFd<'_>) -> io::Result<usize> {
    let handles = [fd];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !control.push(SendAncillaryMessage::ScmRights(&handles)) {
        return Err(io::Error::other("could not encode bootstrap descriptor"));
    }
    let sent = loop {
        match sendmsg(stream, &[IoSlice::new(bytes)], &mut control, SendFlags::DONTWAIT | SendFlags::NOSIGNAL) {
            Err(rustix::io::Errno::INTR) => continue,
            result => break result?,
        }
    };
    if sent == 0 { return Err(io::ErrorKind::WriteZero.into()); }
    Ok(sent)
}

pub(crate) fn receive(stream: &UnixStream) -> io::Result<Vec<u8>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid bootstrap descriptor");
    let mut version = [0];
    let descriptor = receive_descriptor(stream, &mut version)?;
    if version != [VERSION] { return Err(invalid()); }
    let mode = fcntl_getfl(&descriptor)?;
    if mode.intersects(OFlags::WRONLY | OFlags::RDWR | OFlags::PATH) { return Err(invalid()); }
    let file = File::from(descriptor);
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_FRAME_SIZE as u64 {
        return Err(invalid());
    }
    let mut bytes = vec![0; metadata.len() as usize];
    file.read_exact_at(&mut bytes, 0)?;
    Ok(bytes)
}

pub(super) fn receive_descriptor(stream: &UnixStream, bytes: &mut [u8]) -> io::Result<OwnedFd> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid launch descriptor record");
    let mut pending = bytes;
    let mut descriptor = None;
    while !pending.is_empty() {
        let (count, handle) = receive_chunk(stream, pending).map_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock { invalid() } else { error }
        })?;
        if count == 0 { return Err(invalid()); }
        match (&descriptor, handle) {
            (None, Some(fd)) => descriptor = Some(fd),
            (Some(_), None) => (),
            _ => return Err(invalid()),
        }
        pending = &mut pending[count..];
    }
    descriptor.ok_or_else(invalid)
}

/// Receives a nonblocking stream chunk and takes ownership of at most one attached descriptor.
///
/// # Errors
/// Returns WouldBlock if no bytes are ready, or InvalidData for truncated or excess ancillary records.
pub fn receive_chunk(stream: &UnixStream, bytes: &mut [u8]) -> io::Result<(usize, Option<OwnedFd>)> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid launch descriptor record");
    let mut control = ControlSpace { alignment: [], bytes: [0; rustix::cmsg_space!(ScmRights(1))] };
    let mut iov = libc::iovec { iov_base: bytes.as_mut_ptr().cast(), iov_len: bytes.len() };
    // SAFETY: all-zero integers and null raw pointers are valid in libc's msghdr.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &raw mut iov;
    message.msg_iovlen = 1;
    message.msg_control = control.bytes.as_mut_ptr().cast();
    let received = loop {
        message.msg_controllen = control.bytes.len().try_into().expect("control buffer fits msghdr");
        // SAFETY: iov points to the live payload buffer and msg_control points
        // to the aligned, writable buffer of the advertised length.
        let received = unsafe {
            libc::recvmsg(stream.as_raw_fd(), &raw mut message, libc::MSG_CMSG_CLOEXEC | libc::MSG_DONTWAIT)
        };
        if received >= 0 { break received; }
        let error = io::Error::last_os_error();
        match error.kind() {
            io::ErrorKind::Interrupted => continue,
            _ => return Err(error),
        }
    };
    // SAFETY: successful recvmsg initialized this aligned prefix with kernel
    // ancillary records. Drain it even when the marker or record is invalid.
    let ancillary = unsafe { AncillaryDrain::parse(&mut control.bytes[..message.msg_controllen as usize]) };
    let mut descriptor = None;
    let mut unexpected = false;
    for message in ancillary {
        match message {
            RecvAncillaryMessage::ScmRights(rights) => {
                for fd in rights {
                    unexpected |= descriptor.replace(fd).is_some();
                }
            }
            _ => unexpected = true,
        }
    }
    if message.msg_flags & libc::MSG_CTRUNC != 0 || unexpected {
        return Err(invalid());
    }
    Ok((received as usize, descriptor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::fd::BorrowedFd;
    use crate::Channel;

    fn send_test_record(stream: &UnixStream, version: u8, descriptors: &[BorrowedFd<'_>]) -> io::Result<()> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(3))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !descriptors.is_empty() {
            assert!(control.push(SendAncillaryMessage::ScmRights(descriptors)));
        }
        assert_eq!(sendmsg(stream, &[IoSlice::new(&[version])], &mut control, SendFlags::NOSIGNAL)?, 1);
        Ok(())
    }

    #[test]
    fn bootstrap_leaves_the_following_frame_queued() -> io::Result<()> {
        let (parent, child) = UnixStream::pair()?;
        for invalid in [&[][..], &vec![0; MAX_FRAME_SIZE + 1]] {
            assert_eq!(queue(&parent, invalid).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
        queue(&parent, b"trust bytes")?;
        Channel::from_stream(parent).send(b"request")?;
        assert_eq!(receive(&child)?, b"trust bytes");
        assert_eq!(Channel::from_stream(child).receive()?, Some(b"request".to_vec()));
        Ok(())
    }

    #[test]
    fn rejects_absent_malformed_and_excess_descriptors() -> io::Result<()> {
        let file = File::open("/dev/null")?;
        let (parent, child) = UnixStream::pair()?;
        assert_eq!(receive(&child).unwrap_err().kind(), io::ErrorKind::InvalidData);
        for (marker, count) in [(VERSION, 0), (VERSION + 1, 1), (VERSION, 2), (VERSION, 3)] {
            let descriptors = [file.as_fd(); 3];
            send_test_record(&parent, marker, &descriptors[..count])?;
            assert_eq!(receive(&child).unwrap_err().kind(), io::ErrorKind::InvalidData);
        }
        send_test_record(&parent, VERSION, &[file.as_fd()])?;
        assert_eq!(receive(&child).unwrap_err().kind(), io::ErrorKind::InvalidData);
        let memory = memfd_create("test-bootstrap", MemfdFlags::CLOEXEC)?;
        ftruncate(&memory, 7)?;
        send_test_record(&parent, VERSION, &[memory.as_fd()])?;
        assert_eq!(receive(&child).unwrap_err().kind(), io::ErrorKind::InvalidData);
        ftruncate(&memory, MAX_FRAME_SIZE as u64 + 1)?;
        let readonly = File::open(format!("/proc/self/fd/{}", memory.as_raw_fd()))?;
        send_test_record(&parent, VERSION, &[readonly.as_fd()])?;
        assert_eq!(receive(&child).unwrap_err().kind(), io::ErrorKind::InvalidData);
        (&parent).write_all(&[VERSION])?;
        assert_eq!(receive(&child).unwrap_err().kind(), io::ErrorKind::InvalidData);
        Ok(())
    }
}
