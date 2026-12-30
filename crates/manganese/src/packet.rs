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
    // A new memfd is never in append mode. Use the filter's pwrite64
    // directly because dynamic musl can lower FileExt writes to pwritev2.
    let mut offset = 0;
    while offset < bytes.len() {
        let count = rustix::io::retry_on_intr(|| rustix::io::pwrite(&file, &bytes[offset..], offset as u64))?;
        if count == 0 { return Err(io::ErrorKind::WriteZero.into()); }
        offset += count;
    }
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

pub struct Budget {
    requests: usize,
    bytes: usize,
    last_serial: u64,
}

impl Budget {
    pub fn new() -> Self {
        Self { requests: web_page::MAX_REQUESTS, bytes: web_page::MAX_PAGE_BYTES, last_serial: 0 }
    }

    fn admit(&mut self) -> io::Result<()> {
        self.requests = self.requests.checked_sub(1).ok_or_else(invalid)?;
        Ok(())
    }

    pub fn charge(&mut self, len: usize) -> bool {
        let Some(bytes) = self.bytes.checked_sub(len) else { return false };
        self.bytes = bytes;
        true
    }

    fn take(&mut self, serial: std::num::NonZeroU64) -> io::Result<()> {
        if serial.get() <= self.last_serial { return Err(invalid()); }
        self.admit()?;
        self.last_serial = serial.get();
        Ok(())
    }
}

pub(crate) const COOKIE_OPERATIONS: u32 = (web_page::MAX_PAGE_BYTES / web_protocol::MAX_COOKIE) as u32;

fn cookie(
    parent: &ToPage, request: &FromPage, attachment: Option<OwnedFd>, serial: NonZeroU32,
    document: Option<&crate::network::Document>,
) -> io::Result<(ToPage, Option<Vec<u8>>)> {
    use web_protocol::CookieFailure;

    if serial.get() > COOKIE_OPERATIONS { return Err(invalid()); }
    request.validate_cookie(parent, serial).map_err(protocol)?;
    let data = read_attachment(attachment, request.attachment_len().map_err(protocol)?)?;
    let id = parent.id();
    let failed = |reason| (ToPage::CookieFailed { id, serial, reason }, None);
    let (response, body) = match request {
        FromPage::ReadCookie { .. } => match document {
            Some(document) => {
                let line = document.document_cookie()?;
                if line.len() > web_protocol::MAX_COOKIE {
                    failed(CookieFailure::Limit)
                } else {
                    (ToPage::CookieValue { id, serial, bytes: line.len() as u32 }, Some(line.into_bytes()))
                }
            }
            None => failed(CookieFailure::Denied),
        },
        FromPage::WriteCookie { .. } => {
            let line = request.cookie_text(data.as_deref().ok_or_else(invalid)?).map_err(protocol)?;
            if let Some(document) = document {
                document.set_document_cookie(line)?;
                (ToPage::CookieWritten { id, serial }, None)
            } else {
                failed(CookieFailure::Denied)
            }
        }
        _ => return Err(invalid()),
    };
    response.validate_cookie_reply(request).map_err(protocol)?;
    Ok((response, body))
}

pub(crate) const STORAGE_OPERATIONS: u32 = 16_384;

struct StorageTurn {
    serial: NonZeroU32,
    remaining: usize,
}

impl StorageTurn {
    fn new() -> Self {
        Self { serial: NonZeroU32::MIN, remaining: web_page::MAX_PAGE_BYTES }
    }

    fn answer(
        &mut self, parent: &ToPage, message: &FromPage, attachment: Option<OwnedFd>,
        target: Option<&crate::browser::Target>,
    ) -> io::Result<(ToPage, Option<Vec<u8>>)> {
        use crate::storage::PageReply;
        use web_protocol::{StorageResult, Utf16};

        let serial = self.serial;
        if serial.get() > STORAGE_OPERATIONS { return Err(invalid()); }
        message.validate_storage(parent, serial).map_err(protocol)?;
        let FromPage::LocalStorage { request, .. } = message else { return Err(invalid()); };
        let size = message.attachment_len().map_err(protocol)?;
        self.remaining = self.remaining.checked_sub(size.unwrap_or(0)).ok_or_else(invalid)?;
        let data = read_attachment(attachment, size)?;
        let text = match data {
            Some(bytes) => Utf16::Storage.decode(&bytes).map_err(protocol)?,
            None => Vec::new(),
        };
        let area = target.and_then(|target| {
            let url = &target.base.as_ref()?.url;
            matches!(url.scheme(), "https" | "http").then(|| (target, url.origin().ascii_serialization()))
        });
        let reply = match area {
            None => Err(StorageResult::Denied),
            Some((target, origin)) => {
                if target.closed() { return Err(io::ErrorKind::ConnectionAborted.into()); }
                let result = target.storage.borrow_mut().page(&origin, *request, text);
                if let Ok(PageReply::Done(Some(event))) = &result {
                    target.events.publish_local_storage(&origin, event);
                }
                result
            }
        };
        let (result, body) = match reply {
            Err(reason) => (reason, None),
            Ok(PageReply::Length(count)) => (StorageResult::Length(count), None),
            Ok(PageReply::Done(_)) => (StorageResult::Done, None),
            Ok(PageReply::Text(None)) => (StorageResult::Missing, None),
            Ok(PageReply::Text(Some(text))) if text.len() > self.remaining / 2 => (StorageResult::Limit, None),
            Ok(PageReply::Text(Some(text))) => {
                let data = Utf16::Storage.encode(&text).map_err(protocol)?;
                self.remaining -= data.len();
                (StorageResult::Text { bytes: data.len() as u32 }, Some(data))
            }
        };
        let response = ToPage::StorageResult { id: parent.id(), serial, result };
        response.validate_storage_reply(message).map_err(protocol)?;
        self.serial = serial.checked_add(1).ok_or_else(invalid)?;
        Ok((response, body))
    }
}

pub fn exchange(
    socket: &impl AsFd,
    request: &ToPage,
    body: Option<&[u8]>,
    deadline: std::time::Instant,
    target: Option<&crate::browser::Target>,
    budget: &mut Budget,
) -> io::Result<(FromPage, Option<Vec<u8>>)> {
    let cancelled = || target.is_some_and(crate::browser::Target::closed);
    crate::interrupt::wait(socket, rustix::event::PollFlags::OUT, Some(deadline), &cancelled)?;
    send(socket, &request.encode().map_err(protocol)?, request.attachment_len().map_err(protocol)?, body)?;
    let mut serial = NonZeroU32::MIN;
    let mut cookie_serial = NonZeroU32::MIN;
    let mut storage = StorageTurn::new();
    if let ToPage::Commit { bytes, .. } = request {
        budget.admit()?;
        if !budget.charge(*bytes as usize) { return Err(invalid()); }
    }
    let mut packet = [0; MAX_PACKET];
    loop {
        crate::interrupt::wait(socket, rustix::event::PollFlags::IN, Some(deadline), &cancelled)?;
        let (len, attachment) = receive(socket, &mut packet)?;
        let reply = FromPage::decode(&packet[..len]).map_err(protocol)?;
        if matches!(reply, FromPage::ReadCookie { .. } | FromPage::WriteCookie { .. } | FromPage::LocalStorage { .. }) {
            let (response, data) = if matches!(reply, FromPage::LocalStorage { .. }) {
                storage.answer(request, &reply, attachment, target)?
            } else {
                let document = target.and_then(|target| target.base.as_ref());
                let result = cookie(request, &reply, attachment, cookie_serial, document)?;
                cookie_serial = cookie_serial.checked_add(1).ok_or_else(invalid)?;
                result
            };
            crate::interrupt::wait(socket, rustix::event::PollFlags::OUT, Some(deadline), &cancelled)?;
            send(socket, &response.encode().map_err(protocol)?, response.attachment_len().map_err(protocol)?, data.as_deref())?;
            continue;
        }
        let FromPage::Fetch { id, destination, ref reference, .. } = reply else {
            reply.validate_reply(request).map_err(protocol)?;
            let data = read_attachment(attachment, reply.attachment_len().map_err(protocol)?)?;
            if let FromPage::Request { serial, .. } = reply { budget.take(serial)?; }
            return Ok((reply, data));
        };
        reply.validate_fetch(request, serial).map_err(protocol)?;
        if attachment.is_some() { return Err(invalid()); }
        budget.admit()?;
        let resource = match target.and_then(|target| target.base.as_ref()) {
            Some(base) if !reference.starts_with("data:") => {
                use web_protocol::FetchFailure;
                let loading = target.and_then(|t| t.loading.as_ref()).ok_or_else(invalid)?;
                match crate::network::resource(loading, base, reference, destination, deadline, cancelled) {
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
            Ok((path, bytes)) if budget.charge(bytes.len()) => {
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
    fn storage_requires_a_matching_turn_and_a_sealed_attachment_even_on_denial() {
        use web_protocol::{StorageRequest, StorageResult};
        let mut turn = StorageTurn::new();
        let id = NonZeroU64::MIN;
        let serial = NonZeroU32::MIN;
        let script = ToPage::Evaluate { id, bytes: 4 };
        let request = FromPage::LocalStorage { id, serial, request: StorageRequest::Set { key_bytes: 0, value_bytes: 0 } };
        let empty = || Some(seal(&[]).unwrap().into());
        assert!(turn.answer(&ToPage::Stop { id }, &request, empty(), None).is_err());
        assert!(turn.answer(&script, &request, None, None).is_err());
        assert!(turn.answer(&script, &request, Some(seal(&[0, 0]).unwrap().into()), None).is_err());
        assert_eq!(turn.answer(&script, &request, empty(), None).unwrap(),
            (ToPage::StorageResult { id, serial, result: StorageResult::Denied }, None));
        assert!(turn.answer(&script, &request, empty(), None).is_err());
        let request = FromPage::LocalStorage { id, serial: turn.serial, request: StorageRequest::Remove { key_bytes: 2 } };
        turn.remaining = 1;
        assert!(turn.answer(&script, &request, Some(seal(&[0, 0]).unwrap().into()), None).is_err());
        turn.serial = NonZeroU32::new(STORAGE_OPERATIONS + 1).unwrap();
        let request = FromPage::LocalStorage { id, serial: turn.serial, request: StorageRequest::Clear };
        assert!(turn.answer(&script, &request, None, None).is_err());
    }

    #[test]
    fn expired_page_operation_does_not_wait_for_a_reply() {
        let (a, _b) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        let stop = ToPage::Stop { id: NonZeroU64::MIN };
        let error = exchange(&a, &stop, None, std::time::Instant::now(), None, &mut Budget::new()).unwrap_err();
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
        let result = exchange(&a, &commit, Some(b"x"), deadline, None, &mut Budget::new());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(request(&b).unwrap(), (commit.clone(), Some(vec![b'x'])));
        let (response, data) = request(&b).unwrap();
        response.validate_fetch_reply(&fetch).unwrap();
        assert_eq!(data.as_deref(), Some(b"body{}".as_slice()));

        let (a, b) = sockets();
        let title = ToPage::Title { id };
        reply(&b, &fetch, None).unwrap();
        assert!(exchange(&a, &title, None, deadline, None, &mut Budget::new()).is_err());
        send(&b, &fetch.encode().unwrap(), Some(0), Some(b"")).unwrap();
        assert!(exchange(&a, &commit, Some(b"x"), deadline, None, &mut Budget::new()).is_err());
    }

    #[test]
    fn cookie_writes_require_authority_a_fresh_serial_and_one_valid_attachment() {
        use crate::network::Session;
        use devtools_endpoint::endpoint::CachePolicy;
        use url_parser::Url;

        let id = NonZeroU64::MIN;
        let serial = NonZeroU32::MIN;
        let parent = ToPage::Evaluate { id, bytes: 2 };
        let url = Url::parse("https://example.test/list/1").unwrap();
        let session = Session::new();
        let document = session.bind(url, CachePolicy::Default);
        let read = FromPage::ReadCookie { id, serial };
        let empty = ToPage::CookieValue { id, serial, bytes: 0 };
        assert_eq!(cookie(&parent, &read, None, serial, Some(&document)).unwrap(), (empty, Some(vec![])));
        let write = FromPage::WriteCookie { id, serial, bytes: 3 };
        let value = || Some(seal(b"n=1").unwrap().into());
        let denied = ToPage::CookieFailed { id, serial, reason: web_protocol::CookieFailure::Denied };
        assert_eq!(cookie(&parent, &write, value(), serial, None).unwrap(), (denied, None));
        assert!(cookie(&parent, &write, None, serial, Some(&document)).is_err());
        for bad in [b"n=".as_slice(), b"n=x2", b"n=\xff"] {
            assert!(cookie(&parent, &write, Some(seal(bad).unwrap().into()), serial, Some(&document)).is_err());
        }
        assert!(cookie(&parent, &read, value(), serial, Some(&document)).is_err());
        assert!(cookie(&parent, &write, value(), serial.checked_add(1).unwrap(), Some(&document)).is_err());
        assert!(cookie(&ToPage::Title { id }, &write, value(), serial, Some(&document)).is_err());
        let excess = NonZeroU32::new(COOKIE_OPERATIONS + 1).unwrap();
        let last = FromPage::WriteCookie { id, serial: excess, bytes: 3 };
        assert!(cookie(&parent, &last, value(), excess, Some(&document)).is_err());
        assert_eq!(document.document_cookie().unwrap(), "");
        let ack = (ToPage::CookieWritten { id, serial }, None);
        assert_eq!(cookie(&parent, &write, value(), serial, Some(&document)).unwrap(), ack);
        assert_eq!(document.document_cookie().unwrap(), "n=1");
        for address in ["https://example.test/other", "https://other.test/list/1"] {
            let other = session.bind(Url::parse(address).unwrap(), CachePolicy::Default);
            assert_eq!(other.document_cookie().unwrap(), "");
        }
        let rejected = FromPage::WriteCookie { id, serial, bytes: 13 };
        let body = Some(seal(b"x=2; HttpOnly").unwrap().into());
        assert_eq!(cookie(&parent, &rejected, body, serial, Some(&document)).unwrap(), ack);
        assert_eq!(document.document_cookie().unwrap(), "n=1");
        for n in 0..18 { document.set_document_cookie(&format!("c{n}={}", "x".repeat(3900))).unwrap(); }
        let limit = ToPage::CookieFailed { id, serial, reason: web_protocol::CookieFailure::Limit };
        assert_eq!(cookie(&parent, &read, None, serial, Some(&document)).unwrap(), (limit, None));
    }

    #[test]
    fn nested_cookies_do_not_consume_the_fetch_serial_or_complete_a_load() {
        let (a, b) = sockets();
        let id = NonZeroU64::MIN;
        let serial = NonZeroU32::MIN;
        let commit = ToPage::Commit { id, path: "/".into(), bytes: 1 };
        let fetch = FromPage::Fetch {
            id, serial, destination: web_protocol::Destination::Style, reference: "data:text/css,body%7B%7D".into(),
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let read = FromPage::ReadCookie { id, serial };
        let write = FromPage::WriteCookie { id, serial: serial.checked_add(1).unwrap(), bytes: 0 };
        reply(&b, &read, None).unwrap();
        reply(&b, &fetch, None).unwrap();
        reply(&b, &write, Some(b"")).unwrap();
        reply(&b, &read, None).unwrap();
        let result = exchange(&a, &commit, Some(b"x"), deadline, None, &mut Budget::new());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(request(&b).unwrap(), (commit, Some(vec![b'x'])));
        let denied = |serial| (ToPage::CookieFailed { id, serial, reason: web_protocol::CookieFailure::Denied }, None);
        assert_eq!(request(&b).unwrap(), denied(serial));
        let (response, data) = request(&b).unwrap();
        response.validate_fetch_reply(&fetch).unwrap();
        assert_eq!(data.as_deref(), Some(b"body{}".as_slice()));
        assert_eq!(request(&b).unwrap(), denied(serial.checked_add(1).unwrap()));
    }

    #[test]
    fn queued_requests_share_the_parser_budget_and_reject_replays() {
        let id = NonZeroU64::MIN;
        let mut budget = Budget { bytes: 4, requests: 2, last_serial: 0 };
        budget.admit().unwrap();
        assert!(budget.charge(1));
        budget.take(id).unwrap();
        assert!(!budget.charge(4));
        assert!(budget.charge(3));
        assert!(budget.take(id.checked_add(1).unwrap()).is_err());

        let (a, b) = sockets();
        let mut budget = Budget::new();
        for n in [1, 2] {
            let id = NonZeroU64::new(n).unwrap();
            let command = ToPage::TakeRequest { id };
            let request = FromPage::Request { id, serial: NonZeroU64::MIN, reference: "/tea".into() };
            reply(&b, &request, None).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
            let result = exchange(&a, &command, None, deadline, None, &mut budget);
            if n == 1 { assert_eq!(result.unwrap().0, request); }
            else { assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData); }
        }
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
            assert!(exchange(&a, &render, None, deadline, None, &mut Budget::new()).is_err());
            assert_eq!(request(&b).unwrap(), (render.clone(), None));
        }
    }
}
