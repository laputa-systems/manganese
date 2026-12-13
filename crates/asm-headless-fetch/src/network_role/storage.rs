pub(crate) mod cache;

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use smol::Async;
use smol::io::{AsyncReadExt, AsyncWriteExt};

use crate::download::files::{Destination, Downloads, Operation};
use super::native_service::{FileLog, LogOutput};
use super::{NetworkRole, protocol};

const LIMIT: usize = services::MAX_FRAME_SIZE;

#[derive(Debug, Clone)]
pub(crate) struct Client(Arc<Mutex<Option<UnixStream>>>);

#[derive(Serialize, Deserialize)]
pub(crate) enum Request {
    Cache(cache::Operation),
    Download(Operation),
    NetLog(Vec<u8>, BTreeMap<String, String>),
    VerifierEvent,
}

impl Client {
    pub(crate) fn new(stream: UnixStream) -> io::Result<Self> {
        rustix::fs::fcntl_setfl(&stream, rustix::fs::fcntl_getfl(&stream)? | rustix::fs::OFlags::NONBLOCK)?;
        Ok(Self(Arc::new(Mutex::new(Some(stream)))))
    }

    /// Moves `replacement`'s connection into this client, which every holder of a clone then uses.
    fn reconnect(&self, replacement: &Self) -> io::Result<()> {
        let stream = replacement.0.lock().map_err(|_| protocol("network storage stopped"))?.take()
            .ok_or(io::ErrorKind::BrokenPipe)?;
        *self.0.lock().map_err(|_| protocol("network storage stopped"))? = Some(stream);
        Ok(())
    }

    pub(crate) fn call(&self, request: Request, data: &[u8]) -> io::Result<Vec<u8>> {
        let bytes = serde_json_lenient::to_vec(&request)?;
        if bytes.len() > LIMIT || data.len() > LIMIT { return Err(io::ErrorKind::InvalidInput.into()); }
        let mut slot = self.0.lock().map_err(|_| protocol("network storage stopped"))?;
        let stream = slot.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        send_all(&stream, &(bytes.len() as u32).to_le_bytes(), deadline)?;
        send_all(&stream, &(data.len() as u32).to_le_bytes(), deadline)?;
        send_all(&stream, &bytes, deadline)?;
        send_all(&stream, data, deadline)?;
        let mut header = [0; 4];
        receive_all(&stream, &mut header, deadline)?;
        let length = i32::from_le_bytes(header);
        if length < 0 {
            *slot = Some(stream);
            return Err(io::Error::from_raw_os_error(length.saturating_neg()));
        }
        if length as usize > LIMIT { return Err(protocol("oversized storage reply")); }
        let mut reply = vec![0; length as usize];
        receive_all(&stream, &mut reply, deadline)?;
        *slot = Some(stream);
        Ok(reply)
    }
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline.checked_duration_since(Instant::now()).ok_or(io::ErrorKind::TimedOut.into())
}

fn receive_all(stream: &UnixStream, mut bytes: &mut [u8], deadline: Instant) -> io::Result<()> {
    use rustix::event::{PollFd, PollFlags, poll};
    while !bytes.is_empty() {
        let timeout = remaining(deadline)?.try_into().map_err(io::Error::other)?;
        match rustix::io::read(stream, &mut *bytes) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => bytes = &mut bytes[count..],
            Err(rustix::io::Errno::INTR) => continue,
            Err(rustix::io::Errno::AGAIN) => match poll(&mut [PollFd::new(stream, PollFlags::IN)], Some(&timeout)) {
                Err(rustix::io::Errno::INTR) => continue,
                result => { result?; }
            },
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn send_all(mut stream: &UnixStream, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
    use rustix::event::epoll;
    let mut writable = None;
    while !bytes.is_empty() {
        let timeout = remaining(deadline)?;
        match stream.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => bytes = &bytes[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let fd = match &writable {
                    Some(fd) => fd,
                    None => {
                        let fd = epoll::create(epoll::CreateFlags::empty())?;
                        rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
                        epoll::add(&fd, stream, epoll::EventData::new_u64(0), epoll::EventFlags::OUT)?;
                        writable.insert(fd)
                    }
                }.as_raw_fd();
                let mut event = libc::epoll_event { events: 0, u64: 0 };
                // SAFETY: one writable event and no signal mask are supplied for the bounded wait.
                if unsafe { libc::epoll_pwait(fd, &raw mut event, 1, timeout.as_millis() as i32, std::ptr::null()) } < 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted { return Err(error); }
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

impl NetworkRole {
    fn storage_broker(&mut self) -> io::Result<&super::Broker> {
        if self.file_broker.is_none() {
            if self.sequence != 0 { return Err(protocol("storage broker requires a fresh worker")); }
            self.file_broker = Some(super::Broker::attach(self.socket.stream.get_ref())?);
        }
        self.file_broker.as_ref().ok_or_else(|| protocol("missing network broker"))
    }

    /// Makes this fresh worker serve the storage channel that a dead worker's clients still hold.
    pub(super) fn adopt_storage(&mut self, existing: Client) -> io::Result<()> {
        self.storage_broker()?;
        let broker = self.file_broker.as_mut().ok_or_else(|| protocol("missing network broker"))?;
        existing.reconnect(&broker.storage)?;
        broker.storage = existing;
        Ok(())
    }

    pub(crate) fn disk_cache(&mut self, root: &Path) -> io::Result<cache::Disk> {
        let broker = self.storage_broker()?;
        let directory = broker.grant_cache(root)?;
        broker.storage.call(Request::Cache(cache::Operation::Configure(directory.into_os_string().into_vec())), &[])?;
        let disk = cache::Disk::Worker(broker.storage.clone());
        self.supervision.disk_cache_root = Some(root.to_owned());
        Ok(disk)
    }

    pub(crate) fn downloads(&mut self, path: &Path) -> io::Result<Destination> {
        let broker = self.storage_broker()?;
        match path.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() => {
                let path = path.canonicalize()?;
                broker.grant_downloads(&path)?;
                broker.storage.call(Request::Download(Operation::Configure(path.as_os_str().as_bytes().to_vec())), &[])?;
            }
            Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let destination = Destination::Worker(broker.storage.clone());
        self.supervision.download_directory = Some(path.to_owned());
        Ok(destination)
    }

    /// Starts the network service's verifier event log at an exact file path.
    /// The directory must exist. A regular file at the path is replaced in place.
    ///
    /// # Errors
    /// Reports missing broker, duplicate logging, invalid paths or worker I/O failure.
    pub fn start_net_log(&mut self, path: &Path, info: BTreeMap<String, String>) -> io::Result<()> {
        let broker = self.file_broker.as_ref().ok_or_else(|| protocol("missing network broker"))?;
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let path = std::path::absolute(parent)?.canonicalize()?.join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        broker.grant_log(&path)?;
        broker.storage.call(Request::NetLog(path.as_os_str().as_bytes().to_vec(), info), &[])?;
        Ok(())
    }

    /// Forwards one native AddEntry payload to the worker's active NetLog.
    ///
    /// # Errors
    /// Rejects unsupported verifier events, missing log output and worker I/O failures.
    pub fn log_verifier_event(&mut self, payload: &[u8]) -> io::Result<()> {
        let broker = self.file_broker.as_ref().ok_or_else(|| protocol("missing network broker"))?;
        broker.storage.call(Request::VerifierEvent, payload).map(drop)
    }
}

fn path(bytes: Vec<u8>) -> PathBuf { std::ffi::OsString::from_vec(bytes).into() }

fn execute(request: Request, output: &LogOutput, downloads: &mut Downloads,
    disk: &mut Option<http_cache::simple::SimpleCache>, data: &[u8]) -> io::Result<Vec<u8>> {
    match request {
        Request::Cache(op) => cache::execute(disk, op, data),
        Request::Download(op) => downloads.execute(op, data),
        Request::VerifierEvent => {
            let mut log = output.lock().map_err(|_| protocol("NetLog stopped"))?;
            let file = log.as_mut().ok_or_else(|| protocol("NetLog inactive"))?;
            super::native_service::add_entry(&crate::NetLog::disabled(), Some(file), data)?;
            Ok(Vec::new())
        }
        Request::NetLog(name, info) => {
            let mut log = output.lock().map_err(|_| protocol("NetLog stopped"))?;
            if log.is_some() { return Err(io::ErrorKind::AlreadyExists.into()); }
            let file = OpenOptions::new().write(true).create(true).open(path(name))?;
            use std::os::unix::fs::MetadataExt;
            let metadata = file.metadata()?;
            if !metadata.is_file() || metadata.nlink() != 1 { return Err(io::ErrorKind::InvalidInput.into()); }
            file.set_len(0)?;
            *log = Some(FileLog::new(file, info)?);
            Ok(Vec::new())
        }
    }
}

pub(super) async fn serve(socket: Option<UnixStream>, output: LogOutput) -> io::Result<()> {
    let Some(socket) = socket else { return std::future::pending().await };
    let flags = rustix::fs::fcntl_getfl(&socket)?;
    rustix::fs::fcntl_setfl(&socket, flags | rustix::fs::OFlags::NONBLOCK)?;
    let mut downloads = Downloads::default();
    let mut disk = None;
    let mut stream = Async::new_nonblocking(socket)?;
    loop {
        let mut header = [0; 4];
        let mut reader = crate::socket_io::SocketReader(&stream);
        if reader.read(&mut header[..1]).await? == 0 { return std::future::pending().await; }
        reader.read_exact(&mut header[1..]).await?;
        let size = u32::from_le_bytes(header) as usize;
        reader.read_exact(&mut header).await?;
        let length = u32::from_le_bytes(header) as usize;
        if size > LIMIT || length > LIMIT { return Err(protocol("oversized storage request")); }
        let mut bytes = vec![0; size];
        let mut data = vec![0; length];
        reader.read_exact(&mut bytes).await?;
        reader.read_exact(&mut data).await?;
        let request = serde_json_lenient::from_slice(&bytes)?;
        match execute(request, &output, &mut downloads, &mut disk, &data) {
            Ok(reply) if reply.len() <= LIMIT => {
                stream.write_all(&(reply.len() as i32).to_le_bytes()).await?;
                stream.write_all(&reply).await?;
            }
            Ok(_) => return Err(protocol("oversized storage response")),
            Err(error) => stream.write_all(&(-error.raw_os_error().unwrap_or(libc::EIO)).to_le_bytes()).await?,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalled_storage_peer_bounds_both_directions() -> io::Result<()> {
        let (socket, _idle) = services::role_stream_pair()?;
        let client = Client::new(socket)?;
        let slot = client.0.lock().unwrap();
        let stream = slot.as_ref().unwrap();
        assert!(rustix::fs::fcntl_getfl(stream)?.contains(rustix::fs::OFlags::NONBLOCK));
        let deadline = || Instant::now() + Duration::from_millis(25);
        assert_eq!(receive_all(stream, &mut [0], deadline()).unwrap_err().kind(), io::ErrorKind::TimedOut);
        let bytes = vec![0; LIMIT];
        assert_eq!(send_all(stream, &bytes, deadline()).unwrap_err().kind(), io::ErrorKind::TimedOut);
        Ok(())
    }
}
