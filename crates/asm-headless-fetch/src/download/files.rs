use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustix::fs::{self as sys, AtFlags, Mode, OFlags};
use serde::{Deserialize, Serialize};

use crate::network_role::storage::{Client, Request};

#[derive(Clone)]
pub(crate) enum Destination {
    Local(PathBuf),
    Worker(Client),
}

pub(crate) enum Directory {
    Local(File),
    Worker(Client),
}

pub(crate) enum DownloadFile {
    Local(File),
    Worker(Arc<Handle>),
}

pub(crate) struct Handle {
    client: Client,
    id: u64,
}

impl Drop for Handle {
    fn drop(&mut self) {
        if let Err(error) = self.client.call(Request::Download(Operation::Close(self.id)), &[]) {
            eprintln!("closing worker download: {error}");
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Operation {
    Configure(Vec<u8>),
    Create(String),
    Partial(String),
    Publish(String, String),
    Remove(String),
    Identity(String),
    SyncDirectory,
    Metadata(u64),
    Read(u64, usize),
    Write(u64),
    Rewind(u64),
    Sync(u64),
    Close(u64),
}

#[derive(Serialize, Deserialize)]
pub(super) struct Metadata {
    pub(super) len: u64,
    pub(super) identity: (u64, u64),
}

fn metadata(file: &File) -> io::Result<Metadata> {
    let value = file.metadata()?;
    if !value.is_file() || value.nlink() != 1 { return Err(io::ErrorKind::InvalidData.into()); }
    Ok(Metadata { len: value.len(), identity: (value.dev(), value.ino()) })
}

const CREATE: OFlags = OFlags::RDWR.union(OFlags::CREATE).union(OFlags::EXCL).union(OFlags::CLOEXEC);
const PARTIAL: OFlags = OFlags::RDONLY.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC).union(OFlags::NONBLOCK);
const DIRECTORY: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC).union(OFlags::NOFOLLOW);

fn directory(path: &Path) -> io::Result<File> {
    Ok(sys::open(path, DIRECTORY, Mode::empty())?.into())
}

impl Destination {
    pub(crate) fn open(&self) -> io::Result<Directory> {
        match self {
            Self::Local(path) => Ok(Directory::Local(directory(path)?)),
            Self::Worker(client) => Ok(Directory::Worker(client.clone())),
        }
    }
}

impl Directory {
    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(match self {
            Self::Local(file) => Self::Local(file.try_clone()?),
            Self::Worker(client) => Self::Worker(client.clone()),
        })
    }

    pub(crate) fn sync_all(&self) -> io::Result<()> {
        match self {
            Self::Local(file) => file.sync_all(),
            Self::Worker(client) => client.download(Operation::SyncDirectory).map(drop),
        }
    }

    pub(crate) fn create(&self, name: &str) -> io::Result<DownloadFile> {
        match self {
            Self::Local(dir) => Ok(DownloadFile::Local(sys::openat(dir, name, CREATE, Mode::RUSR | Mode::WUSR)?.into())),
            Self::Worker(client) => client.open_download(Operation::Create(name.into())),
        }
    }

    pub(super) fn partial(&self, name: &str) -> io::Result<DownloadFile> {
        match self {
            Self::Local(dir) => {
                let file = File::from(sys::openat(dir, name, PARTIAL, Mode::empty())?);
                metadata(&file)?;
                Ok(DownloadFile::Local(file))
            }
            Self::Worker(client) => client.open_download(Operation::Partial(name.into())),
        }
    }

    pub(super) fn publish(&self, from: &str, to: &str) -> io::Result<()> {
        match self {
            Self::Local(dir) => Ok(sys::renameat(dir, from, dir, to)?),
            Self::Worker(client) => client.download(Operation::Publish(from.into(), to.into())).map(drop),
        }
    }

    pub(super) fn remove(&self, name: &str) -> io::Result<()> {
        match self {
            Self::Local(dir) => Ok(sys::unlinkat(dir, name, AtFlags::empty())?),
            Self::Worker(client) => client.download(Operation::Remove(name.into())).map(drop),
        }
    }

    pub(super) fn identity(&self, name: &str) -> io::Result<(u64, u64)> {
        match self {
            Self::Local(dir) => {
                let stat = sys::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
                Ok((stat.st_dev, stat.st_ino))
            }
            Self::Worker(client) => Ok(serde_json_lenient::from_slice(&client.download(Operation::Identity(name.into()))?)?),
        }
    }
}

impl Client {
    fn download(&self, op: Operation) -> io::Result<Vec<u8>> { self.call(Request::Download(op), &[]) }

    fn open_download(&self, op: Operation) -> io::Result<DownloadFile> {
        let id = serde_json_lenient::from_slice(&self.download(op)?)?;
        Ok(DownloadFile::Worker(Arc::new(Handle { id, client: self.clone() })))
    }
}

impl DownloadFile {
    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(match self {
            Self::Local(file) => Self::Local(file.try_clone()?),
            Self::Worker(handle) => Self::Worker(Arc::clone(handle)),
        })
    }

    pub(crate) fn sync_data(&self) -> io::Result<()> {
        match self {
            Self::Local(file) => file.sync_data(),
            Self::Worker(handle) => handle.client.download(Operation::Sync(handle.id)).map(drop),
        }
    }

    pub(super) fn metadata(&self) -> io::Result<Metadata> {
        match self {
            Self::Local(file) => metadata(file),
            Self::Worker(handle) => Ok(serde_json_lenient::from_slice(&handle.client.download(Operation::Metadata(handle.id))?)?),
        }
    }

    pub(super) fn rewind(&mut self) -> io::Result<()> {
        match self {
            Self::Local(file) => file.rewind(),
            Self::Worker(handle) => handle.client.download(Operation::Rewind(handle.id)).map(drop),
        }
    }
}

impl Read for DownloadFile {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Local(file) => file.read(bytes),
            Self::Worker(handle) => {
                let reply = handle.client.download(Operation::Read(handle.id, bytes.len().min(65536)))?;
                bytes.get_mut(..reply.len()).ok_or(io::ErrorKind::InvalidData)?.copy_from_slice(&reply);
                Ok(reply.len())
            }
        }
    }
}

impl Write for DownloadFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self {
            Self::Local(file) => file.write(bytes),
            Self::Worker(handle) => {
                let count = bytes.len().min(65536);
                handle.client.call(Request::Download(Operation::Write(handle.id)), &bytes[..count])?;
                Ok(count)
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

#[derive(Default)]
pub(crate) struct Downloads {
    root: Option<PathBuf>,
    next: u64,
    files: HashMap<u64, File>,
}

impl Downloads {
    fn file(&mut self, id: u64) -> io::Result<&mut File> {
        self.files.get_mut(&id).ok_or(io::ErrorKind::NotFound.into())
    }

    fn save(&mut self, file: File) -> io::Result<Vec<u8>> {
        self.next = self.next.checked_add(1).ok_or(io::ErrorKind::InvalidData)?;
        self.files.insert(self.next, file);
        Ok(serde_json_lenient::to_vec(&self.next)?)
    }

    pub(crate) fn execute(&mut self, op: Operation, data: &[u8]) -> io::Result<Vec<u8>> {
        use std::os::unix::ffi::OsStringExt;
        if matches!(op, Operation::Create(_) | Operation::Partial(_))
            && self.files.len() >= 3 * crate::network_role::MAX_ACTIVE_REQUESTS {
            return Err(io::Error::from_raw_os_error(libc::EMFILE));
        }
        if let Operation::Configure(bytes) = op {
            if self.root.is_some() { return Err(io::ErrorKind::AlreadyExists.into()); }
            let path = PathBuf::from(std::ffi::OsString::from_vec(bytes));
            directory(&path)?;
            self.root = Some(path);
            return Ok(Vec::new());
        }
        let root = self.root.as_ref().ok_or(io::ErrorKind::NotFound)?;
        let child = |name: &str| -> io::Result<PathBuf> {
            if Path::new(name).file_name() != Some(name.as_ref()) { return Err(io::ErrorKind::InvalidInput.into()); }
            Ok(root.join(name))
        };
        match op {
            Operation::Configure(_) => unreachable!(),
            Operation::Create(name) => return self.save(sys::open(child(&name)?, CREATE, Mode::RUSR | Mode::WUSR)?.into()),
            Operation::Partial(name) => {
                let file = File::from(sys::open(child(&name)?, PARTIAL, Mode::empty())?);
                metadata(&file)?;
                return self.save(file);
            }
            Operation::Publish(from, to) => fs::rename(child(&from)?, child(&to)?)?,
            Operation::Remove(name) => fs::remove_file(child(&name)?)?,
            Operation::Identity(name) => {
                let stat = fs::symlink_metadata(child(&name)?)?;
                return Ok(serde_json_lenient::to_vec(&(stat.dev(), stat.ino()))?);
            }
            Operation::SyncDirectory => directory(root)?.sync_all()?,
            Operation::Metadata(id) => return Ok(serde_json_lenient::to_vec(&metadata(self.file(id)?)?)?),
            Operation::Read(id, count) => {
                let mut bytes = vec![0; count.min(65536)];
                let read = self.file(id)?.read(&mut bytes)?;
                bytes.truncate(read);
                return Ok(bytes);
            }
            Operation::Write(id) => self.file(id)?.write_all(data)?,
            Operation::Rewind(id) => self.file(id)?.rewind()?,
            Operation::Sync(id) => self.file(id)?.sync_data()?,
            Operation::Close(id) => { self.files.remove(&id).ok_or(io::ErrorKind::NotFound)?; }
        }
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_role::NetworkRole;

    #[test]
    fn worker_holds_staging_file_until_last_checkpoint_releases_it() -> io::Result<()> {
        let root = std::env::temp_dir().canonicalize()?.join(format!("staging-{}", std::process::id()));
        fs::create_dir(&root)?;
        let mut command = std::process::Command::new(std::env::current_exe()?);
        command.args(["--ignored", "--exact", "process_documents::tests::resource_stream_child", "--nocapture"])
            .env("MANGANESE_RESOURCE_TEST_RELAY", "127.0.0.1:1");
        let mut role = NetworkRole::spawn(command)?;
        let directory = role.downloads(&root)?.open()?;
        let mut file = directory.create("pending")?;
        file.write_all(b"payload")?;
        let checkpoint = file.try_clone()?;
        drop(file);
        let path = root.join("pending");
        let holds = |pid| fs::read_dir(format!("/proc/{pid}/fd")).unwrap().flatten()
            .any(|entry| fs::read_link(entry.path()).ok().as_ref() == Some(&path));
        assert!(holds(role.pid()));
        assert!(!holds(std::process::id()));
        checkpoint.sync_data()?;
        drop(checkpoint);
        assert!(!holds(role.pid()));
        directory.publish("pending", "final")?;
        assert_eq!(fs::read(root.join("final"))?, b"payload");
        assert!(role.close()?.success());
        fs::remove_dir_all(root)
    }
}
