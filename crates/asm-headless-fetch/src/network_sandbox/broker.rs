use std::ffi::{CStr, CString, OsStr};
use std::fs::File;
use std::io::{self, IoSlice, Read};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use rustix::fs::{self, AtFlags, Mode, OFlags};
use rustix::io::{Errno, retry_on_intr};
use rustix::net::{AddressFamily, AncillaryDrain, RecvAncillaryMessage, RecvFlags,
    SendAncillaryBuffer, SendAncillaryMessage, SendFlags, Shutdown, SocketFlags, SocketType,
    sendmsg, shutdown, socketpair};
use services::file_task::{Parent, RetainedDirectory, walk};
use services::shared_memory::{ReadOnlyMapping, ReadOnlyRegion, WritableRegion};

const PATH: usize = libc::PATH_MAX as usize;
const HEADER: usize = 8;
const INVITATION: &[u8] = b"MGB1";
const SEALED_INVITATION: &[u8] = b"MGB2";
const WATCH: u32 = libc::IN_ATTRIB | libc::IN_CREATE | libc::IN_DELETE | libc::IN_CLOSE_WRITE | libc::IN_MOVE | libc::IN_ONLYDIR;
static CLIENT: OnceLock<OwnedFd> = OnceLock::new();

fn pair() -> rustix::io::Result<(OwnedFd, OwnedFd)> {
    socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)
}

fn send(socket: &OwnedFd, bytes: &[u8], handles: &[BorrowedFd<'_>]) -> rustix::io::Result<()> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !handles.is_empty() && !control.push(SendAncillaryMessage::ScmRights(handles)) {
        return Err(Errno::INVAL);
    }
    let count = retry_on_intr(|| sendmsg(socket, &[IoSlice::new(bytes)], &mut control,
        SendFlags::NOSIGNAL | SendFlags::DONTWAIT))?;
    if count != bytes.len() { return Err(Errno::IO); }
    Ok(())
}

fn receive(socket: &OwnedFd, bytes: &mut [u8], handles: &mut [Option<OwnedFd>], flags: RecvFlags) -> rustix::io::Result<usize> {
    use rustix::event::{PollFd, PollFlags, poll};
    #[repr(C)]
    struct Control {
        alignment: [libc::cmsghdr; 0],
        bytes: [u8; rustix::cmsg_space!(ScmRights(2))],
    }
    let mut control = Control { alignment: [], bytes: [0; rustix::cmsg_space!(ScmRights(2))] };
    let mut vector = libc::iovec { iov_base: bytes.as_mut_ptr().cast(), iov_len: bytes.len() };
    // SAFETY: the optional name and all other msghdr fields admit zero.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &raw mut vector;
    msg.msg_iovlen = 1;
    msg.msg_control = control.bytes.as_mut_ptr().cast();
    let count = loop {
        retry_on_intr(|| poll(&mut [PollFd::new(socket, PollFlags::IN)], None))?;
        msg.msg_controllen = control.bytes.len() as _;
        // SAFETY: both buffers are writable for their declared lengths until recvmsg returns.
        let count = unsafe { libc::recvmsg(socket.as_raw_fd(), &raw mut msg, flags.bits() as i32 | libc::MSG_DONTWAIT) };
        if count >= 0 { break count as usize; }
        let error = last_error();
        if !matches!(error, Errno::INTR | Errno::AGAIN) { return Err(error); }
    };
    // SAFETY: recvmsg initialized this aligned prefix. Drain even rejected records to close all rights.
    let records = unsafe { AncillaryDrain::parse(&mut control.bytes[..msg.msg_controllen as usize]) };
    let mut slots = handles.iter_mut();
    for record in records {
        let RecvAncillaryMessage::ScmRights(fds) = record else { return Err(Errno::IO); };
        for fd in fds { *slots.next().ok_or(Errno::IO)? = Some(fd); }
    }
    if msg.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) != 0 { return Err(Errno::IO); }
    Ok(count)
}

#[derive(Debug)]
pub(crate) struct Broker {
    policy: Arc<Policy>,
    pub(crate) storage: crate::network_role::storage::Client,
    stop: OwnedFd,
    stopping: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for Broker {
    fn drop(&mut self) {
        if let Some(worker) = self.stop_worker() { let _ = worker.join(); }
    }
}

pub(crate) enum Anchor<'a> {
    Bytes(&'a [u8]),
    Path(&'a Path),
}

impl Broker {
    fn stop_worker(&mut self) -> Option<JoinHandle<()>> {
        let worker = self.worker.take()?;
        self.stopping.store(true, Ordering::Release);
        let _ = shutdown(&self.stop, Shutdown::Both);
        Some(worker)
    }

    pub(crate) async fn close(mut self) -> io::Result<()> {
        smol::unblock(move || {
            self.stop_worker().expect("the browser owns the broker worker").join()
        }).await.map_err(|_| io::Error::other("network file broker panicked"))
    }

    pub(crate) fn grant_cache(&self, root: &Path) -> io::Result<PathBuf> {
        std::fs::create_dir_all(root)?;
        let mut path = root.canonicalize()?;
        let mut parent = walk(None, &path)?;
        for name in Path::new(crate::document_cache::PROFILE_CACHE) {
            let pinned = Parent::new(&path, parent.as_fd())?;
            let component = CString::new(name.as_bytes())?;
            match pinned.mkdir(&component, Mode::RWXU) {
                Ok(()) | Err(Errno::EXIST) => (),
                Err(error) => return Err(error.into()),
            }
            parent = walk(Some(pinned), Path::new(name))?;
            path.push(name);
        }
        let directory = RetainedDirectory::new(Parent::new(&path, parent.as_fd())?)?;
        let grant = Grant { path: path.clone(), parent, file: false };
        self.policy.cache.set(CacheGrant { grant, directory }).map_err(|_| io::ErrorKind::AlreadyExists)?;
        Ok(path)
    }

    pub(crate) fn grant_downloads(&self, path: &Path) -> io::Result<()> {
        self.policy.downloads.set(Grant::pin(path, false)?).map_err(|_| io::ErrorKind::AlreadyExists.into())
    }

    pub(crate) fn grant_log(&self, path: &Path) -> io::Result<()> {
        self.policy.log.set(Grant::pin(path, true)?).map_err(|_| io::ErrorKind::AlreadyExists.into())
    }

    pub(crate) fn attach(socket: &UnixStream) -> io::Result<Self> {
        let (broker, client) = Self::start(Policy::new(None, &[])?)?;
        services::send_with_descriptor(socket, &[0xff], client.as_fd())?;
        Ok(broker)
    }

    fn start(policy: Policy) -> io::Result<(Self, OwnedFd)> {
        let (server, client) = pair()?;
        let (browser, child) = services::role_stream_pair()?;
        let mut storage_fd = Some(child);
        let storage = crate::network_role::storage::Client::new(browser)?;
        let policy = Arc::new(policy);
        let rules = Arc::clone(&policy);
        let stop = server.try_clone()?;
        let stopping = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::clone(&stopping);
        let worker = std::thread::Builder::new().name("network-file-broker".into()).spawn(move || {
            let mut request = [0; HEADER + PATH * 2];
            while !cancelled.load(Ordering::Acquire) {
                let Ok((reply, reader)) = pair() else { break };
                if send(&server, b"R", &[reader.as_fd()]).is_err() { break; }
                drop(reader);
                let mut handles = [None];
                let Ok(size) = receive(&server, &mut request, &mut handles, RecvFlags::CMSG_CLOEXEC) else { break };
                if size == 0 || cancelled.load(Ordering::Acquire) { break; }
                let [watch] = handles;
                if &request[..size] == b"F" && watch.is_none() {
                    let Some(fd) = storage_fd.take() else { break };
                    if send(&reply, b"F", &[fd.as_fd()]).is_err() { break; }
                    continue;
                }
                let mut response = [0; 4 + PATH];
                let mut opened = None;
                let (status, length) = rules.execute(&request[..size], watch, &mut response[4..], &mut opened)
                    .unwrap_or_else(|error| (-error.raw_os_error(), 0));
                response[..4].copy_from_slice(&status.to_ne_bytes());
                let descriptor = opened.as_ref().map(AsFd::as_fd);
                if send(&reply, &response[..4 + length], descriptor.as_slice()).is_err() { break; }
            }
            let _ = shutdown(&server, Shutdown::Both);
        })?;
        Ok((Self { policy, storage, stop, stopping, worker: Some(worker) }, client))
    }

    pub(crate) fn launch(command: std::process::Command, source: Anchor<'_>, parents: &[PathBuf]) -> io::Result<(Self, services::NetworkProcess)> {
        let (marker, anchor) = match source {
            Anchor::Path(path) => {
                let file = File::from(fs::open(path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?);
                if !file.metadata()?.is_file() { return Err(io::ErrorKind::InvalidInput.into()); }
                (INVITATION, file)
            }
            Anchor::Bytes(bytes) => {
                let mut region = WritableRegion::new(bytes.len())?;
                region.write(0, bytes)?;
                (SEALED_INVITATION, File::from(region.into_read_only()?.into_descriptor()))
            }
        };
        let invitation = [marker, format!("/proc/self/fd/{}", anchor.as_raw_fd()).as_bytes()].concat();
        let policy = Policy::new(Some(anchor), parents)?;
        let (broker, client) = Self::start(policy)?;
        let process = services::NetworkProcess::spawn_with_file_broker(command, &invitation, client.as_fd())?;
        Ok((broker, process))
    }
}

pub(crate) enum AnchorData {
    Mapped(ReadOnlyMapping),
    FileBytes(Vec<u8>),
}

pub(crate) fn load_anchor(channel: &services::Channel, payload: ReadOnlyMapping) -> io::Result<AnchorData> {
    let (path, sealed) = if let Some(path) = payload.as_bytes().strip_prefix(SEALED_INVITATION) {
        (path, true)
    } else if let Some(path) = payload.as_bytes().strip_prefix(INVITATION) {
        (path, false)
    } else {
        return Ok(AnchorData::Mapped(payload));
    };
    CLIENT.set(channel.receive_file_broker()?).map_err(|_| io::ErrorKind::AlreadyExists)?;
    let path = Path::new(OsStr::from_bytes(path));
    let mut file = File::open(path)?;
    if sealed {
        return Ok(AnchorData::Mapped(ReadOnlyRegion::receive(file.into())?.map()?));
    }
    let size = file.metadata()?.len();
    if size == 0 || size > services::MAX_FRAME_SIZE as u64 { return Err(io::ErrorKind::InvalidData.into()); }
    let mut bytes = vec![0; size as usize];
    file.read_exact(&mut bytes)?;
    Ok(AnchorData::FileBytes(bytes))
}

pub(crate) fn connected() -> bool { CLIENT.get().is_some() }

pub(crate) fn storage_channel() -> io::Result<Option<UnixStream>> {
    let Some(client) = CLIENT.get() else { return Ok(None) };
    let mut handles = [None];
    let mut tag = [0];
    let reader = request(client, b"F", &[])?;
    if receive(&reader, &mut tag, &mut handles, RecvFlags::CMSG_CLOEXEC)? != 1 || tag != *b"F" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(UnixStream::from(handles[0].take().ok_or(io::ErrorKind::InvalidData)?)))
}

pub(crate) fn attach_plain() -> io::Result<()> {
    use std::os::fd::AsFd;
    let socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut tag = [0];
    if rustix::net::recv(&socket, &mut tag, RecvFlags::PEEK)?.0 == 1 && tag == [0xff] {
        let (_, fd) = services::receive_with_descriptor(&socket, &mut tag)?;
        CLIENT.set(fd.ok_or(io::ErrorKind::InvalidData)?).map_err(|_| io::ErrorKind::AlreadyExists)?;
    }
    Ok(())
}

#[derive(Debug)]
struct Grant {
    path: PathBuf,
    parent: OwnedFd,
    file: bool,
}

impl Grant {
    fn pin(path: &Path, file: bool) -> io::Result<Self> {
        let parent = if file { path.parent().ok_or(io::ErrorKind::InvalidInput)? } else { path };
        if !parent.is_absolute() || !file && parent.parent().is_none()
            || parent.canonicalize()?.as_os_str() != parent.as_os_str() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let parent = walk(None, parent)?;
        Ok(Self { path: path.to_owned(), parent, file })
    }
}

#[derive(Debug)]
struct CacheGrant {
    grant: Grant,
    directory: RetainedDirectory,
}

#[derive(Debug)]
struct Policy {
    system: Vec<PathBuf>,
    grants: Vec<Grant>,
    downloads: OnceLock<Grant>,
    cache: OnceLock<CacheGrant>,
    log: OnceLock<Grant>,
    anchor: Option<File>,
}

impl Policy {
    fn new(anchor: Option<File>, parents: &[PathBuf]) -> io::Result<Self> {
        let mut system = Vec::new();
        for name in ["/etc/hosts", "/etc/resolv.conf", "/etc/nsswitch.conf", "/etc/host.conf", "/etc/gai.conf"] {
            let path = Path::new(name);
            system.push(path.to_owned());
            if let Ok(target) = std::fs::read_link(path) {
                let mut absolute = PathBuf::from("/etc");
                for part in target.components() {
                    use std::path::Component;
                    match part {
                        Component::ParentDir => { absolute.pop(); }
                        Component::CurDir => (),
                        _ => absolute.push(part),
                    }
                }
                system.push(absolute);
            }
        }
        let grants = parents.iter().map(|path| Grant::pin(path, false)).collect::<io::Result<_>>()?;
        Ok(Self { system, grants, anchor, downloads: OnceLock::new(), cache: OnceLock::new(), log: OnceLock::new() })
    }

    fn grants(&self) -> impl Iterator<Item = &Grant> {
        self.cache.get().map(|cache| &cache.grant).into_iter().chain(&self.grants).chain(self.downloads.get()).chain(self.log.get())
    }

    fn context<'a>(&self, path: &'a Path) -> Option<(&OwnedFd, &'a Path)> {
        self.grants().find_map(|grant| {
            if grant.file {
                return (grant.path == path).then_some((&grant.parent, Path::new(path.file_name()?)));
            }
            let relative = path.strip_prefix(&grant.path).ok()?;
            (!relative.as_os_str().is_empty()).then_some((&grant.parent, relative))
        })
    }

    fn execute(&self, request: &[u8], watch: Option<OwnedFd>, data: &mut [u8], opened: &mut Option<OwnedFd>) -> rustix::io::Result<(i32, usize)> {
        if data.len() < PATH { return Err(Errno::INVAL); }
        let (header, names) = request.split_at_checked(HEADER).ok_or(Errno::INVAL)?;
        let op = i64::from(word(header));
        let arg = word(&header[4..]);
        let name = CStr::from_bytes_until_nul(names).map_err(|_| Errno::INVAL)?;
        let path = validated(name)?;
        let context = self.context(path);
        let writable = context.is_some();
        if self.log.get().is_some_and(|grant| grant.path == path)
            && (op != libc::SYS_open || arg & libc::O_ACCMODE != libc::O_WRONLY || arg & libc::O_TRUNC != 0) {
            return Err(Errno::ACCESS);
        }
        let system = self.system.iter().any(|file| file.as_os_str() == path.as_os_str());
        let readable = writable || system || self.anchor.as_ref().is_some_and(|anchor|
            path.as_os_str().as_bytes() == format!("/proc/self/fd/{}", anchor.as_raw_fd()).as_bytes());
        let root = self.grants().find(|grant| !grant.file && grant.path == path);
        let mut length = 0;
        let cache = self.cache.get().filter(|cache| context.is_some_and(|(root, relative)|
            root.as_raw_fd() == cache.grant.parent.as_raw_fd() && relative.components().count() == 1));
        let parent = context.map(|item| context_parent(item, path, self.cache.get())).transpose()?;
        let (dir, file) = match &parent {
            Some((fd, leaf)) => (fd.as_fd(), leaf.as_c_str()),
            None => root.map_or((fs::CWD, name), |grant| (grant.parent.as_fd(), c".")),
        };
        let rc = match op {
            libc::SYS_access if readable && arg & !(libc::R_OK | if writable { libc::W_OK } else { 0 }) == 0 => {
                fs::accessat(dir, file, fs::Access::from_bits_retain(arg as u32),
                    if writable { AtFlags::SYMLINK_NOFOLLOW } else { AtFlags::empty() })?;
                0
            }
            libc::SYS_open if (readable || root.is_some() && arg & libc::O_DIRECTORY != 0) && permitted_open(arg, writable) => {
                let flags = OFlags::from_bits_retain(arg as u32) | OFlags::CLOEXEC;
                let mode = if flags.contains(OFlags::CREATE) { Mode::RUSR | Mode::WUSR } else { Mode::empty() };
                *opened = Some(if writable {
                    let flags = if flags & OFlags::ACCMODE == OFlags::RDONLY {
                        flags - OFlags::NONBLOCK
                    } else { flags };
                    if let Some(cache) = cache {
                        cache.directory.open(file, flags, mode)?
                    } else {
                        Parent::new(path.parent().ok_or(Errno::ACCESS)?, dir)?.open(file, flags, mode)?
                    }
                } else if file.to_bytes().starts_with(b"/") {
                    fs::open(file, flags, mode)?
                } else {
                    fs::openat(dir, file, flags, mode)?
                });
                0
            }
            libc::SYS_stat | libc::SYS_lstat if readable || self.grants().any(|grant| !grant.file && grant.path.starts_with(path)) => {
                length = size_of::<libc::stat>();
                let flags = if writable || op == libc::SYS_lstat { libc::AT_SYMLINK_NOFOLLOW } else { 0 };
                // SAFETY: the kernel writes an x86-64 stat into the initialized PATH_MAX buffer.
                unsafe { libc::syscall(libc::SYS_newfstatat, dir.as_raw_fd(), file.as_ptr(), data.as_mut_ptr(), flags) as i32 }
            }
            libc::SYS_readlink if writable || system => {
                // SAFETY: file is NUL-terminated and data is writable for the supplied length.
                let count = unsafe { libc::readlinkat(dir.as_raw_fd(), file.as_ptr(), data.as_mut_ptr().cast(), data.len()) };
                if count < 0 { return Err(last_error()); }
                length = count as usize;
                count as i32
            }
            libc::SYS_inotify_add_watch if arg as u32 == WATCH && self.system.iter().any(|file| file.starts_with(path)) =>
                fs::inotify::add_watch(watch.ok_or(Errno::BADF)?, name, fs::inotify::WatchFlags::from_bits_retain(WATCH))?,
            libc::SYS_mkdir if writable => {
                Parent::new(path.parent().ok_or(Errno::ACCESS)?, dir)?.mkdir(file, Mode::from_bits_truncate(arg as u32))?;
                0
            }
            libc::SYS_unlink | libc::SYS_rmdir if writable => {
                fs::unlinkat(dir, file, if op == libc::SYS_rmdir { AtFlags::REMOVEDIR } else { AtFlags::empty() })?;
                0
            }
            libc::SYS_rename if writable => {
                let dest = CStr::from_bytes_with_nul(&names[name.to_bytes_with_nul().len()..]).map_err(|_| Errno::INVAL)?;
                let dest = validated(dest)?;
                let target = self.context(dest).ok_or(Errno::ACCESS)?;
                if context.map(|(root, _)| root.as_raw_fd()) != Some(target.0.as_raw_fd()) { return Err(Errno::ACCESS); }
                let source = path.parent().ok_or(Errno::ACCESS)?;
                if dest.parent() == Some(source) {
                    let leaf = CString::new(dest.file_name().ok_or(Errno::ACCESS)?.as_bytes()).map_err(|_| Errno::INVAL)?;
                    if let Some(cache) = cache {
                        cache.directory.rename(file, &leaf)?;
                    } else {
                        Parent::new(source, dir)?.rename(file, &leaf)?;
                    }
                } else {
                    let (to, leaf) = context_parent(target, dest, self.cache.get())?;
                    fs::renameat(dir, file, to, leaf.as_c_str())?;
                }
                0
            }
            _ => return Err(Errno::ACCESS),
        };
        if rc < 0 { Err(last_error()) } else { Ok((rc, length)) }
    }
}

fn context_parent((root, relative): (&OwnedFd, &Path), path: &Path, cache: Option<&CacheGrant>) -> rustix::io::Result<(OwnedFd, CString)> {
    let parent = relative.parent().ok_or(Errno::ACCESS)?;
    let dir = if parent.as_os_str().is_empty() {
        rustix::io::fcntl_dupfd_cloexec(root, 0)?
    } else if let Some(cache) = cache.filter(|cache| cache.grant.parent.as_raw_fd() == root.as_raw_fd() && parent.components().count() == 1) {
        let component = CString::new(parent.as_os_str().as_bytes()).map_err(|_| Errno::INVAL)?;
        cache.directory.open_directory(&component)?
    } else {
        let base = path.ancestors().nth(relative.components().count()).ok_or(Errno::ACCESS)?;
        walk(Some(Parent::new(base, root.as_fd())?), parent)?
    };
    let leaf = CString::new(relative.file_name().ok_or(Errno::ACCESS)?.as_bytes()).map_err(|_| Errno::INVAL)?;
    Ok((dir, leaf))
}

fn validated(name: &CStr) -> rustix::io::Result<&Path> {
    let bytes = name.to_bytes();
    if !bytes.starts_with(b"/") || bytes.len() >= PATH || bytes.len() > 1 && bytes.ends_with(b"/")
        || bytes.windows(2).any(|pair| pair == b"//")
        || bytes.split(|&b| b == b'/').any(|part| matches!(part, b"." | b"..")) {
        return Err(Errno::ACCESS);
    }
    Ok(Path::new(OsStr::from_bytes(bytes)))
}

fn permitted_open(flags: i32, writable: bool) -> bool {
    let known = libc::O_ACCMODE | libc::O_APPEND | libc::O_ASYNC | libc::O_CLOEXEC | libc::O_CREAT | libc::O_DIRECT |
        libc::O_DIRECTORY | libc::O_EXCL | libc::O_LARGEFILE | libc::O_NOATIME | libc::O_NOCTTY | libc::O_NOFOLLOW |
        libc::O_NONBLOCK | libc::O_SYNC | libc::O_TRUNC;
    let mode = flags & libc::O_ACCMODE;
    flags & !known == 0 && mode != libc::O_ACCMODE && (writable || mode == libc::O_RDONLY && flags & libc::O_CREAT == 0)
        && (mode != libc::O_RDONLY || flags & libc::O_TRUNC == 0)
}

fn word(bytes: &[u8]) -> i32 {
    i32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn last_error() -> Errno {
    // SAFETY: the calling thread has a live musl errno slot.
    Errno::from_raw_os_error(unsafe { *libc::__errno_location() })
}

fn transfer(op: i64, fd: &OwnedFd, address: i64, size: usize) -> rustix::io::Result<usize> {
    retry_on_intr(|| {
        // SAFETY: Linux copies to or from the interrupted syscall's address.
        // No Rust reference is formed to caller-supplied memory.
        let count = unsafe { libc::syscall(op, fd.as_raw_fd(), address, size) };
        if count < 0 { Err(last_error()) } else { Ok(count as usize) }
    })
}

fn copy_name(address: i64, bytes: &mut [u8]) -> rustix::io::Result<usize> {
    let (reader, writer) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?;
    let mut offset = 0;
    while offset < PATH {
        let source = address.wrapping_add(offset as i64);
        let count = transfer(libc::SYS_write, &writer, source, (PATH - offset).min(4096 - (source as usize & 4095)))?;
        let chunk = &mut bytes[offset..offset + count];
        if count == 0 || retry_on_intr(|| rustix::io::read(&reader, &mut *chunk))? != count { return Err(Errno::FAULT); }
        if let Some(end) = chunk.iter().position(|&b| b == 0) { return Ok(offset + end + 1); }
        offset += count;
    }
    Err(Errno::NAMETOOLONG)
}

fn copy_result(address: i64, bytes: &[u8]) -> rustix::io::Result<()> {
    let (reader, writer) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?;
    if retry_on_intr(|| rustix::io::write(&writer, bytes))? != bytes.len()
        || transfer(libc::SYS_read, &reader, address, bytes.len())? != bytes.len() {
        return Err(Errno::FAULT);
    }
    Ok(())
}

fn request(client: &OwnedFd, packet: &[u8], handles: &[BorrowedFd<'_>]) -> rustix::io::Result<OwnedFd> {
    let mut tag = [0];
    let mut response = [None];
    if receive(client, &mut tag, &mut response, RecvFlags::CMSG_CLOEXEC)? != 1 || tag != *b"R" {
        return Err(Errno::IO);
    }
    let reader = response[0].take().ok_or(Errno::IO)?;
    if let Err(error) = send(client, packet, handles) {
        let _ = shutdown(client, Shutdown::Both);
        return Err(error);
    }
    Ok(reader)
}

pub(super) fn dispatch(regs: &[i64]) -> rustix::io::Result<i64> {
    let client = CLIENT.get().ok_or(Errno::ACCESS)?;
    let a = regs[libc::REG_RDI as usize];
    let b = regs[libc::REG_RSI as usize];
    let c = regs[libc::REG_RDX as usize];
    let d = regs[libc::REG_R10 as usize];
    let (op, name, arg, dest, limit) = match regs[libc::REG_RAX as usize] {
        libc::SYS_openat => (libc::SYS_open, b, c, 0, 0),
        libc::SYS_faccessat | libc::SYS_faccessat2 => (libc::SYS_access, b, c, 0, 0),
        libc::SYS_mkdirat => (libc::SYS_mkdir, b, c, 0, 0),
        libc::SYS_unlinkat => (if c as i32 == 0 { libc::SYS_unlink } else { libc::SYS_rmdir }, b, 0, 0, 0),
        libc::SYS_renameat | libc::SYS_renameat2 => (libc::SYS_rename, b, 0, d, 0),
        libc::SYS_rename => (libc::SYS_rename, a, 0, b, 0),
        libc::SYS_readlinkat => (libc::SYS_readlink, b, 0, c, d),
        libc::SYS_readlink => (libc::SYS_readlink, a, 0, b, c),
        libc::SYS_newfstatat => (if d as i32 == 0 { libc::SYS_stat } else { libc::SYS_lstat }, b, 0, c, 0),
        op @ (libc::SYS_stat | libc::SYS_lstat) => (op, a, 0, b, 0),
        libc::SYS_inotify_add_watch => (libc::SYS_inotify_add_watch, b, c, 0, 0),
        op => (op, a, b, 0, 0),
    };
    let mut packet = [0; HEADER + PATH * 2];
    packet[..4].copy_from_slice(&(op as i32).to_ne_bytes());
    packet[4..HEADER].copy_from_slice(&(arg as i32).to_ne_bytes());
    let mut length = HEADER + copy_name(name, &mut packet[HEADER..])?;
    if op == libc::SYS_rename { length += copy_name(dest, &mut packet[length..])?; }
    let reader = if op == libc::SYS_inotify_add_watch {
        // SAFETY: fcntl validates the untrusted descriptor and returns a fresh duplicate.
        let duplicate = unsafe { libc::fcntl(a as i32, libc::F_DUPFD_CLOEXEC, 0) };
        if duplicate < 0 { return Err(last_error()); }
        // SAFETY: the successful duplicate is uniquely owned.
        let watch = unsafe { OwnedFd::from_raw_fd(duplicate) };
        request(client, &packet[..length], &[watch.as_fd()])?
    } else {
        request(client, &packet[..length], &[])?
    };
    let flags = if op == libc::SYS_open && arg as i32 & libc::O_CLOEXEC == 0 {
        RecvFlags::empty()
    } else { RecvFlags::CMSG_CLOEXEC };
    let mut handles = [None];
    let size = receive(&reader, &mut packet, &mut handles, flags)?;
    if size < 4 { return Err(Errno::IO); }
    let result = word(&packet);
    if result < 0 { return Ok(i64::from(result)); }
    let data = &packet[4..size];
    match op {
        libc::SYS_open => return Ok(i64::from(handles[0].take().ok_or(Errno::IO)?.into_raw_fd())),
        libc::SYS_stat | libc::SYS_lstat => {
            if data.len() != size_of::<libc::stat>() { return Err(Errno::IO); }
            copy_result(dest, data)?;
        }
        libc::SYS_readlink => {
            if limit == 0 { return Err(Errno::INVAL); }
            let count = data.len().min(limit as usize);
            copy_result(dest, &data[..count])?;
            return Ok(count as i64);
        }
        _ => (),
    }
    Ok(i64::from(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};

    #[test]
    fn broker_rejects_truncation_and_surplus_rights() -> io::Result<()> {
        let (sender, receiver) = pair()?;
        let flags = RecvFlags::CMSG_CLOEXEC;
        send(&sender, b"ab", &[])?;
        assert_eq!(receive(&receiver, &mut [0], &mut [], flags), Err(Errno::IO));
        send(&sender, b"a", &[sender.as_fd(), sender.as_fd()])?;
        let mut handles = [None];
        assert_eq!(receive(&receiver, &mut [0], &mut handles, flags), Err(Errno::IO));
        assert!(rustix::io::fcntl_getfd(handles[0].as_ref().unwrap())?.contains(rustix::io::FdFlags::CLOEXEC));
        Ok(())
    }

    #[test]
    fn concurrent_requests_receive_their_own_opened_file() -> io::Result<()> {
        let (broker, client) = Broker::start(Policy::new(None, &[])?)?;
        std::thread::scope(|scope| {
            for name in [c"/etc/hosts", c"/etc/resolv.conf"] {
                let client = &client;
                scope.spawn(move || {
                    let mut packet = [0; HEADER + PATH];
                    packet[..4].copy_from_slice(&(libc::SYS_open as i32).to_ne_bytes());
                    let end = HEADER + name.to_bytes_with_nul().len();
                    packet[HEADER..end].copy_from_slice(name.to_bytes_with_nul());
                    let expected = fs::read(Path::new(OsStr::from_bytes(name.to_bytes()))).unwrap();
                    for _ in 0..8 {
                        let reader = request(client, &packet[..end], &[]).unwrap();
                        let mut handles = [None];
                        let mut status = [0; 4];
                        assert_eq!(receive(&reader, &mut status, &mut handles, RecvFlags::CMSG_CLOEXEC), Ok(4));
                        assert_eq!(word(&status), 0);
                        let mut bytes = Vec::new();
                        File::from(handles[0].take().unwrap()).read_to_end(&mut bytes).unwrap();
                        assert_eq!(bytes, expected);
                    }
                });
            }
        });
        drop(broker);
        Ok(())
    }

    #[test]
    fn network_file_grants() -> io::Result<()> {
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
        }
        let path = std::env::temp_dir().canonicalize()?.join(format!("broker-{}", std::process::id()));
        fs::create_dir(&path)?;
        let scratch = Scratch(path);
        let root = scratch.0.join("downloads");
        fs::create_dir(&root)?;
        std::os::unix::fs::symlink("/etc", root.join("link"))?;
        let policy = Policy::new(Some(File::open("/etc/hosts")?), &[])?;
        let (broker, client) = Broker::start(policy)?;
        broker.grant_downloads(&root)?;
        let cache = broker.grant_cache(&scratch.0)?;
        fs::write(scratch.0.join("the-real-index"), b"keep")?;
        std::os::unix::fs::symlink(&scratch.0, cache.join("index-dir"))?;
        broker.grant_log(&scratch.0.join("events.json"))?;
        let child = Command::new(std::env::current_exe()?)
            .args(["--exact", "network_sandbox::broker::tests::broker_probe", "--ignored"])
            .env("NETWORK_CONTEXT_DIR", &root).stdin(Stdio::from(client)).output()?;
        assert!(child.status.success(), "{} {}", String::from_utf8_lossy(&child.stdout), String::from_utf8_lossy(&child.stderr));
        assert_eq!(fs::read(root.join("renamed"))?, b"worker");
        assert_eq!(fs::read(scratch.0.join("the-real-index"))?, b"keep");
        assert_eq!(fs::read(scratch.0.join("events.json"))?, b"event");
        Ok(())
    }

    #[test]
    #[ignore = "runs in the sandboxed child of network_file_grants"]
    fn broker_probe() -> io::Result<()> {
        let root = PathBuf::from(std::env::var_os("NETWORK_CONTEXT_DIR").unwrap());
        let hosts = fs::read("/etc/hosts")?;
        let fd = io::stdin().as_fd().try_clone_to_owned()?;
        CLIENT.set(fd).unwrap();
        super::super::install()?;
        let file = File::open("/etc/hosts")?;
        assert_eq!(rustix::fs::fcntl_getfl(&file)?.bits() & libc::O_ACCMODE as u32, 0);
        assert!(rustix::io::fcntl_getfd(&file)?.contains(rustix::io::FdFlags::CLOEXEC));
        assert_eq!(fs::metadata("/etc/hosts")?.len(), hosts.len() as u64);
        assert_eq!(fs::read("/etc/hosts")?, hosts);
        let plain = rustix::fs::open("/etc/hosts", OFlags::RDONLY, Mode::empty())?;
        assert!(rustix::io::fcntl_getfd(&plain)?.is_empty());
        rustix::fs::access("/etc/hosts", rustix::fs::Access::READ_OK)?;
        assert_eq!(rustix::fs::access("/etc/hosts", rustix::fs::Access::WRITE_OK).unwrap_err(), Errno::ACCESS);
        assert_eq!(fs::read_link(root.join("link"))?, Path::new("/etc"));
        assert_eq!(fs::read_link("/proc/self/exe").unwrap_err().raw_os_error(), Some(libc::EACCES));
        let long = "/".repeat(PATH);
        assert_eq!(File::open(long).unwrap_err().raw_os_error(), Some(libc::ENAMETOOLONG));
        assert_eq!(File::open("").unwrap_err().raw_os_error(), Some(libc::EACCES));
        // SAFETY: the kernel validates this invalid user address during the broker copy.
        assert_eq!(unsafe { libc::syscall(libc::SYS_stat, 0usize, 0usize) }, -1);
        assert_eq!(last_error(), Errno::FAULT);
        for path in ["/etc/passwd", "/etc/./hosts", "/etc/hosts/", "relative"] {
            assert_eq!(File::open(path).unwrap_err().raw_os_error(), Some(libc::EACCES));
            assert_eq!(fs::metadata(path).unwrap_err().raw_os_error(), Some(libc::EACCES));
        }
        for flags in [libc::O_WRONLY, libc::O_PATH, libc::O_RDWR, libc::O_CREAT] {
            assert_eq!(rustix::fs::open("/etc/hosts", rustix::fs::OFlags::from_bits_retain(flags as u32),
                rustix::fs::Mode::empty()).unwrap_err(), Errno::ACCESS);
        }
        assert!(fs::metadata(&root)?.is_dir());
        let parent = root.parent().unwrap();
        let cache = http_cache::simple::SimpleCache::brokered(parent.join(crate::document_cache::PROFILE_CACHE))?;
        assert!(cache.clear().is_err());
        let log = parent.join("events.json");
        let mut output = fs::OpenOptions::new().write(true).create_new(true).open(&log)?;
        output.write_all(b"event")?;
        assert_eq!(fs::read(&log).unwrap_err().raw_os_error(), Some(libc::EACCES));
        assert_eq!(fs::write(parent.join("sibling"), b"").unwrap_err().raw_os_error(), Some(libc::EACCES));
        assert_eq!(fs::write(parent.join("downloads-other"), b"").unwrap_err().raw_os_error(), Some(libc::EACCES));
        assert!(fs::metadata("/")?.is_dir());
        assert!(fs::metadata(root.parent().unwrap())?.is_dir());
        for path in ["//", "/etc//hosts", "/etc/passwd", "/proc"] {
            assert_eq!(fs::metadata(path).unwrap_err().raw_os_error(), Some(libc::EACCES), "{path}");
        }
        assert_eq!(File::open(root.join("link/hosts")).unwrap_err().raw_os_error(), Some(libc::ELOOP));
        fs::create_dir(root.join("cache"))?;
        let entry = root.join("cache/entry");
        fs::write(&entry, b"worker")?;
        assert_eq!(fs::rename(&entry, &log).unwrap_err().raw_os_error(), Some(libc::EACCES));
        assert_eq!(fs::metadata(&entry)?.permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::rename(&entry, root.join("../outside")).unwrap_err().raw_os_error(), Some(libc::EACCES));
        fs::rename(entry, root.join("renamed"))?;
        let other = root.join(OsStr::from_bytes(b"cache/\xff"));
        fs::write(&other, b"other")?;
        fs::remove_file(other)?;
        fs::remove_dir(root.join("cache"))?;
        let watch = rustix::fs::inotify::init(rustix::fs::inotify::CreateFlags::CLOEXEC)?;
        assert_eq!(rustix::fs::inotify::add_watch(&watch, "/etc", rustix::fs::inotify::WatchFlags::ATTRIB).unwrap_err(), Errno::ACCESS);
        let mask = rustix::fs::inotify::WatchFlags::from_bits_retain(WATCH);
        for path in ["/", "/etc"] { rustix::fs::inotify::add_watch(&watch, path, mask)?; }
        for path in ["//etc", "/et", "/etc/passwd", "/proc"] {
            assert_eq!(rustix::fs::inotify::add_watch(&watch, path, mask).unwrap_err(), Errno::ACCESS, "{path}");
        }
        Ok(())
    }
}
