use std::fs::File;
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::num::NonZeroU32;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileExt;

use rustix::fs::{FileType, MemfdFlags, SealFlags, fcntl_add_seals, fcntl_get_seals, fstat, memfd_create};
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use web_protocol::{FromPage, MAX_PACKET, ToPage};

const SEALS: SealFlags = SealFlags::SHRINK.union(SealFlags::GROW)
    .union(SealFlags::WRITE).union(SealFlags::EXEC).union(SealFlags::SEAL);

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid packet or attachment")
}

fn protocol(error: web_protocol::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

fn seal(bytes: &[u8]) -> io::Result<File> {
    let flags = MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | MemfdFlags::NOEXEC_SEAL;
    let file = File::from(memfd_create("manganese-page", flags)?);
    file.write_all_at(bytes, 0)?;
    fcntl_add_seals(&file, SEALS)?;
    Ok(file)
}

pub(crate) fn read_attachment(fd: Option<OwnedFd>, expected: Option<usize>) -> io::Result<Option<Vec<u8>>> {
    let (fd, len) = match (fd, expected) {
        (None, None) => return Ok(None),
        (Some(fd), Some(len)) => (fd, len),
        _ => return Err(invalid()),
    };
    if !fcntl_get_seals(&fd)?.contains(SEALS) { return Err(invalid()); }
    let stat = fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_mode & 0o111 != 0 || usize::try_from(stat.st_size).ok() != Some(len) {
        return Err(invalid());
    }
    let mut bytes = vec![0; len];
    File::from(fd).read_exact_at(&mut bytes, 0)?;
    Ok(Some(bytes))
}

pub(crate) fn send(socket: &impl AsFd, packet: &[u8], expected: Option<usize>, body: Option<&[u8]>) -> io::Result<()> {
    if body.map(<[u8]>::len) != expected { return Err(invalid()); }
    let file = body.map(seal).transpose()?;
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    let handles;
    if let Some(file) = &file {
        handles = [file.as_fd()];
        if !control.push(SendAncillaryMessage::ScmRights(&handles)) { return Err(invalid()); }
    }
    let sent = rustix::io::retry_on_intr(|| {
        sendmsg(socket, &[IoSlice::new(packet)], &mut control, SendFlags::NOSIGNAL)
    })?;
    if sent != packet.len() { return Err(io::ErrorKind::WriteZero.into()); }
    Ok(())
}

pub(crate) fn receive(socket: &impl AsFd, packet: &mut [u8; MAX_PACKET]) -> io::Result<(usize, Option<OwnedFd>)> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let msg = rustix::io::retry_on_intr(|| {
        recvmsg(socket, &mut [IoSliceMut::new(packet)], &mut control, RecvFlags::CMSG_CLOEXEC)
    })?;
    if msg.flags.intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC) { return Err(invalid()); }
    if msg.bytes == 0 { return Err(io::ErrorKind::UnexpectedEof.into()); }
    let mut attachment = None;
    for item in control.drain() {
        let RecvAncillaryMessage::ScmRights(rights) = item else { return Err(invalid()) };
        for fd in rights {
            if attachment.replace(fd).is_some() { return Err(invalid()); }
        }
    }
    Ok((msg.bytes, attachment))
}

pub fn exchange(
    socket: &impl AsFd,
    request: &ToPage,
    body: Option<&[u8]>,
    deadline: std::time::Instant,
    target: Option<&crate::browser::Target>,
) -> io::Result<(FromPage, Option<Vec<u8>>)> {
    let cancelled = || target.is_some_and(crate::browser::Target::closed);
    crate::interrupt::wait(socket, rustix::event::PollFlags::OUT, Some(deadline), &cancelled)?;
    send(socket, &request.encode().map_err(protocol)?, request.attachment_len().map_err(protocol)?, body)?;
    let mut serial = NonZeroU32::MIN;
    let mut remaining = web_page::MAX_PAGE_BYTES.checked_sub(body.map_or(0, <[u8]>::len)).ok_or_else(invalid)?;
    let mut packet = [0; MAX_PACKET];
    loop {
        crate::interrupt::wait(socket, rustix::event::PollFlags::IN, Some(deadline), &cancelled)?;
        let (len, attachment) = receive(socket, &mut packet)?;
        let reply = FromPage::decode(&packet[..len]).map_err(protocol)?;
        let FromPage::Fetch { id, destination, ref reference, .. } = reply else {
            reply.validate_reply(request).map_err(protocol)?;
            let data = read_attachment(attachment, reply.attachment_len().map_err(protocol)?)?;
            return Ok((reply, data));
        };
        reply.validate_fetch(request, serial).map_err(protocol)?;
        if attachment.is_some() || serial.get() as usize >= web_page::MAX_REQUESTS {
            return Err(invalid());
        }
        let resource = match target.and_then(|target| target.base.as_ref()) {
            Some(base) if !reference.starts_with("data:") => {
                use web_protocol::FetchFailure;
                match crate::network::resource(base, reference, destination, deadline, cancelled) {
                    Ok(resource) => Ok(resource),
                    Err(error) => match error.kind() {
                        io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted => return Err(error),
                        io::ErrorKind::FileTooLarge => Err(FetchFailure::Limit),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported => Err(FetchFailure::Unsupported),
                        _ => Err(FetchFailure::Resource),
                    },
                }
            }
            _ => crate::resources::load(reference, destination).map(|body| ("/".to_owned(), body)),
        };
        let (response, data) = match resource {
            Ok((path, bytes)) if bytes.len() <= remaining => {
                remaining -= bytes.len();
                (ToPage::Fetched { id, serial, path, bytes: bytes.len() as u32 }, Some(bytes))
            }
            Ok(_) => (ToPage::FetchFailed { id, serial, reason: web_protocol::FetchFailure::Limit }, None),
            Err(reason) => (ToPage::FetchFailed { id, serial, reason }, None),
        };
        response.validate_fetch_reply(&reply).map_err(protocol)?;
        crate::interrupt::wait(socket, rustix::event::PollFlags::OUT, Some(deadline), &cancelled)?;
        send(socket, &response.encode().map_err(protocol)?, response.attachment_len().map_err(protocol)?, data.as_deref())?;
        serial = serial.checked_add(1).ok_or_else(invalid)?;
    }
}

pub fn request(socket: &impl AsFd) -> io::Result<(ToPage, Option<Vec<u8>>)> {
    let mut packet = [0; MAX_PACKET];
    let (len, attachment) = receive(socket, &mut packet)?;
    let request = ToPage::decode(&packet[..len]).map_err(protocol)?;
    let data = read_attachment(attachment, request.attachment_len().map_err(protocol)?)?;
    Ok((request, data))
}

pub fn reply(socket: &impl AsFd, message: &FromPage, body: Option<&[u8]>) -> io::Result<()> {
    send(socket, &message.encode().map_err(protocol)?, message.attachment_len().map_err(protocol)?, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
    use std::num::NonZeroU64;

    #[test]
    fn expired_page_operation_does_not_wait_for_a_reply() {
        let (a, _b) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        let stop = ToPage::Stop { id: NonZeroU64::MIN };
        let error = exchange(&a, &stop, None, std::time::Instant::now(), None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    fn sockets() -> (OwnedFd, OwnedFd) {
        socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap()
    }

    #[test]
    fn immutable_extent_and_contents_are_both_required() {
        let file = seal(b"hello").unwrap();
        assert!(file.write_all_at(b"x", 0).is_err());
        assert!(file.set_len(0).is_err());
        assert!(read_attachment(Some(file.try_clone().unwrap().into()), Some(4)).is_err());
        assert_eq!(read_attachment(Some(file.into()), Some(5)).unwrap().unwrap(), b"hello");

        let writable = memfd_create("still-writable",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | MemfdFlags::NOEXEC_SEAL).unwrap();
        fcntl_add_seals(&writable, SEALS.difference(SealFlags::WRITE)).unwrap();
        assert!(read_attachment(Some(writable), Some(0)).is_err());
        assert!(read_attachment(None, Some(0)).is_err());
        assert!(read_attachment(Some(seal(b"").unwrap().into()), None).is_err());
        assert!(read_attachment(Some(sockets().0), Some(0)).is_err());
    }

    #[test]
    fn empty_document_still_carries_one_handle() {
        let commit = ToPage::Commit { id: NonZeroU64::MIN, path: "/".into(), bytes: 0 };
        let packet = commit.encode().unwrap();
        let (a, b) = sockets();
        assert!(send(&a, &packet, Some(0), None).is_err());
        send(&a, &packet, Some(0), Some(b"")).unwrap();
        assert_eq!(request(&b).unwrap(), (commit, Some(vec![])));
        send(&a, &packet, None, None).unwrap();
        assert!(request(&b).is_err());
        let stop = ToPage::Stop { id: NonZeroU64::MIN }.encode().unwrap();
        send(&a, &stop, Some(0), Some(b"")).unwrap();
        assert!(request(&b).is_err());
    }

    #[test]
    fn oversized_packet_and_extra_descriptors_fail_closed() {
        let (a, b) = sockets();
        send(&a, &[0; MAX_PACKET + 1], None, None).unwrap();
        assert!(receive(&b, &mut [0; MAX_PACKET]).is_err());
        let file = seal(b"x").unwrap();
        let handles = [file.as_fd(); 4];
        for count in [2, 4] {
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
            let mut control = SendAncillaryBuffer::new(&mut space);
            assert!(control.push(SendAncillaryMessage::ScmRights(&handles[..count])));
            sendmsg(&a, &[IoSlice::new(b"x")], &mut control, SendFlags::NOSIGNAL).unwrap();
            assert!(receive(&b, &mut [0; MAX_PACKET]).is_err());
        }
    }

    #[test]
    fn a_resource_is_bound_to_one_commit_and_serial() {
        let (a, b) = sockets();
        let id = NonZeroU64::MIN;
        let serial = NonZeroU32::MIN;
        let commit = ToPage::Commit { id, path: "/".into(), bytes: 1 };
        let fetch = FromPage::Fetch {
            id, serial, destination: web_protocol::Destination::Style, reference: "data:text/css,body%7B%7D".into(),
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        reply(&b, &fetch, None).unwrap();
        reply(&b, &fetch, None).unwrap();
        let result = exchange(&a, &commit, Some(b"x"), deadline, None);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(request(&b).unwrap(), (commit.clone(), Some(vec![b'x'])));
        let (response, data) = request(&b).unwrap();
        response.validate_fetch_reply(&fetch).unwrap();
        assert_eq!(data.as_deref(), Some(b"body{}".as_slice()));

        let (a, b) = sockets();
        let title = ToPage::Title { id };
        reply(&b, &fetch, None).unwrap();
        assert!(exchange(&a, &title, None, deadline, None).is_err());
        send(&b, &fetch.encode().unwrap(), Some(0), Some(b"")).unwrap();
        assert!(exchange(&a, &commit, Some(b"x"), deadline, None).is_err());
    }

    #[test]
    fn stale_or_impossible_replies_do_not_satisfy_a_request() {
        let id = NonZeroU64::MIN;
        let render = ToPage::Render { id, width: 1, height: 1 };
        let (a, b) = sockets();
        for response in [
            FromPage::Frame { id: id.checked_add(1).unwrap(), width: 1, height: 1 },
            FromPage::Frame { id, width: 2, height: 1 },
            FromPage::Loaded { id, bytes: 4 },
        ] {
            let bytes = [255; 8];
            let len = response.attachment_len().unwrap().unwrap();
            reply(&b, &response, Some(&bytes[..len])).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
            assert!(exchange(&a, &render, None, deadline, None).is_err());
            assert_eq!(request(&b).unwrap(), (render.clone(), None));
        }
    }
}
