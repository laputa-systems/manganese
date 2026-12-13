use std::cell::RefCell;
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use net_policy::hsts::{HstsPreloads, HstsState};
use rustix::fs::{self, AtFlags, Mode, OFlags};
use smol::channel::{Receiver, Sender};

const NAME: &str = "TransportSecurity";
static TEMPORARY: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(crate) struct TransportSecurity {
    state: RefCell<HstsState>,
    preloads: Option<HstsPreloads>,
    changes: Option<Sender<()>>,
}

impl TransportSecurity {
    pub(crate) fn open(directory: &Path, preloads: Option<HstsPreloads>) -> io::Result<(Self, Writer)> {
        let result = (|| -> io::Result<_> {
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
            let directory_fd = File::from(fs::openat(fs::CWD, directory, flags, Mode::empty())?);
            let state = read_state(directory, &directory_fd)?;
            let (changes, pending) = smol::channel::bounded(1);
            Ok((Self { state: RefCell::new(state), preloads, changes: Some(changes) },
                Writer { directory: Arc::new(directory_fd), path: directory.join(NAME), pending }))
        })();
        result.map_err(|error| ProfileFileError::from_io(directory.join(NAME), error))
    }

    pub(crate) fn upgrade(&self, url: &url::Url) -> Option<url::Url> {
        self.state.borrow_mut().upgrade(url, Instant::now())
            .or_else(|| self.preloads.as_ref()?.upgrade(url, SystemTime::now()))
    }

    pub(crate) fn authenticated_head(&self, url: &str, headers: &[(&[u8], &[u8])]) {
        let Some((_, value)) = headers.iter().find(|(name, _)| name.eq_ignore_ascii_case(b"strict-transport-security")) else { return; };
        let (Ok(url), Ok(value)) = (url::Url::parse(url), std::str::from_utf8(value)) else { return; };
        if self.state.borrow_mut().observe_authenticated_https(&url, value, Instant::now()) && let Some(changes) = &self.changes {
            let _ = changes.try_send(());
        }
    }

    pub(crate) fn close(&self) {
        if let Some(changes) = &self.changes { changes.close(); }
    }
}

pub(crate) struct Writer {
    directory: Arc<File>,
    path: PathBuf,
    pending: Receiver<()>,
}

impl Writer {
    pub(crate) async fn run(self, security: &TransportSecurity) -> io::Result<()> {
        let mut result = Ok(());
        while self.pending.recv().await.is_ok() {
            result = self.save(security).await.map_err(|error| ProfileFileError::from_io(self.path.clone(), error));
            if let Err(error) = &result { eprintln!("{error}"); }
        }
        result
    }

    async fn save(&self, security: &TransportSecurity) -> io::Result<()> {
        let bytes = security.state.borrow().to_transport_security(Instant::now(), unix_seconds()?)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let directory = Arc::clone(&self.directory);
        smol::unblock(move || replace(&directory, &bytes)).await
    }
}

fn unix_seconds() -> io::Result<f64> {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|time| time.as_secs_f64()).map_err(io::Error::other)
}

fn read_state(path: &Path, directory: &File) -> io::Result<HstsState> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let mut file = match services::file_task::Parent::new(path, directory.as_fd())?.open(c"TransportSecurity", flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(HstsState::default()),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() { return Err(io::Error::new(io::ErrorKind::InvalidData, "expected a regular file")); }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    HstsState::from_transport_security(&bytes, Instant::now(), unix_seconds()?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn replace(directory: &File, bytes: &[u8]) -> io::Result<()> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
    let (mut file, temporary) = loop {
        let sequence = TEMPORARY.fetch_add(1, Ordering::Relaxed);
        let name = format!(".{NAME}.{}.{}", std::process::id(), sequence);
        match fs::openat(directory, name.as_str(), flags, Mode::RUSR | Mode::WUSR) {
            Ok(fd) => break (File::from(fd), name),
            Err(rustix::io::Errno::EXIST) => continue,
            Err(error) => return Err(error.into()),
        }
    };
    let written = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::renameat(directory, temporary.as_str(), directory, NAME)?;
        Ok(())
    })();
    if let Err(error) = written {
        if let Err(cleanup) = fs::unlinkat(directory, temporary.as_str(), AtFlags::empty()) {
            eprintln!("removing a temporary {NAME} file: {cleanup}");
        }
        return Err(error);
    }
    directory.sync_all()
}

#[derive(Debug)]
struct ProfileFileError {
    path: PathBuf,
    source: io::Error,
}

impl ProfileFileError {
    fn from_io(path: PathBuf, source: io::Error) -> io::Error {
        io::Error::new(source.kind(), Self { path, source })
    }
}

impl fmt::Display for ProfileFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.source)
    }
}

impl std::error::Error for ProfileFileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> { Some(&self.source) }
}
