use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use crate::download::files::{Directory, DownloadFile};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use profile_downloads::{Checkpoint, DownloadRecord, DownloadStore, ReceiptContext};
use smol::channel::{Receiver, Sender};

use crate::DownloadResumeError;

const PROGRESS_WRITE_INTERVAL: Duration = Duration::from_secs(10);

pub(crate) struct DownloadCheckpoints {
    profile: PathBuf,
    store: RefCell<Option<DownloadStore>>,
    active: RefCell<HashMap<String, ActiveCheckpoint>>,
    next_write: Cell<Option<Instant>>,
    wake: Sender<()>,
}

struct ActiveCheckpoint {
    record: DownloadRecord,
    staging: Option<(DownloadFile, Directory)>,
    pending_bytes: Option<i64>,
    generation: u64,
}

impl DownloadCheckpoints {
    pub(crate) fn new(profile: PathBuf) -> (Rc<Self>, Receiver<()>) {
        let (wake, pending) = smol::channel::bounded(1);
        let checkpoints = Self { profile, store: RefCell::default(), active: RefCell::default(), next_write: Cell::default(), wake };
        (Rc::new(checkpoints), pending)
    }

    pub(crate) fn start(&self, checkpoint: Checkpoint, receipt: ReceiptContext) -> io::Result<()> {
        let mut record = DownloadRecord::new_with_context(checkpoint, receipt).map_err(io::Error::other)?;
        self.store(&mut record)?;
        self.track(record);
        Ok(())
    }

    pub(crate) fn track(&self, record: DownloadRecord) {
        let guid = record.checkpoint.guid.clone();
        self.active.borrow_mut().insert(guid, ActiveCheckpoint { record, staging: None, pending_bytes: None, generation: 0 });
    }

    pub(crate) fn retained(&self, guid: &str) -> Result<DownloadRecord, DownloadResumeError> {
        if self.active.borrow().contains_key(guid) { return Err(DownloadResumeError::AlreadyActive); }
        let mut store = self.store.borrow_mut();
        if store.is_none() {
            *store = DownloadStore::open_if_exists(&self.profile).map_err(|error| DownloadResumeError::Checkpoint(io::Error::other(error)))?;
        }
        let store = store.as_mut().ok_or(DownloadResumeError::NotFound)?;
        store.get(guid).map_err(|error| DownloadResumeError::Checkpoint(io::Error::other(error)))?.ok_or(DownloadResumeError::NotFound)
    }

    pub(crate) fn release(&self, guid: &str) { self.active.borrow_mut().remove(guid); }

    pub(crate) fn append_redirect(&self, guid: &str, url: &str) -> io::Result<()> {
        let mut active = self.active.borrow_mut();
        let download = active.get_mut(guid).expect("a tracked download owns its redirect chain");
        download.record.checkpoint.url_chain.push(url.to_owned());
        self.store(&mut download.record)
    }

    pub(crate) fn prepare_publication(&self, guid: &str, staging: PathBuf, bytes: u64, digest: [u8; 32]) -> io::Result<()> {
        let bytes = i64::try_from(bytes).map_err(io::Error::other)?;
        let mut active = self.active.borrow_mut();
        let download = active.get_mut(guid).expect("a tracked download owns its publication checkpoint");
        download.generation += 1;
        download.pending_bytes = None;
        download.record.checkpoint.current_path = staging;
        download.record.checkpoint.total_bytes = bytes;
        download.record.checkpoint.received_bytes = bytes;
        download.record.set_partial_hash(Some(digest));
        self.store(&mut download.record)
    }

    pub(crate) fn progress(&self, guid: &str, path: &Path, file: &DownloadFile, directory: &Directory, bytes: u64, now: Instant) -> io::Result<()> {
        let mut active = self.active.borrow_mut();
        let Some(download) = active.get_mut(guid) else { return Ok(()); };
        if download.staging.is_none() {
            let handles = (file.try_clone()?, directory.try_clone()?);
            download.record.checkpoint.current_path = path.to_path_buf();
            self.store(&mut download.record)?;
            download.staging = Some(handles);
        }
        download.pending_bytes = Some(i64::try_from(bytes).map_err(io::Error::other)?);
        if self.next_write.get().is_none() {
            self.next_write.set(Some(now + PROGRESS_WRITE_INTERVAL));
            let _ = self.wake.try_send(());
        }
        Ok(())
    }

    pub(crate) fn restart_body(&self, guid: &str, total: i64, etag: String, last_modified: String) -> io::Result<()> {
        let mut active = self.active.borrow_mut();
        let Some(download) = active.get_mut(guid) else { return Ok(()); };
        download.generation += 1;
        download.staging = None;
        download.pending_bytes = None;
        let checkpoint = &mut download.record.checkpoint;
        checkpoint.current_path.clear();
        checkpoint.received_bytes = 0;
        checkpoint.total_bytes = total;
        checkpoint.etag = etag;
        checkpoint.last_modified = last_modified;
        download.record.set_partial_hash(None);
        self.store(&mut download.record)
    }

    pub(crate) fn end(&self, guid: &str) -> io::Result<()> {
        if self.active.borrow_mut().remove(guid).is_some() {
            self.remove_retained(guid)?;
        }
        Ok(())
    }

    pub(crate) fn remove_retained(&self, guid: &str) -> io::Result<()> {
        let mut store = self.store.borrow_mut();
        store.as_mut().expect("a loaded checkpoint has an open store").remove(guid).map_err(io::Error::other)
    }

    pub(crate) async fn run(&self, pending: Receiver<()>) {
        while pending.recv().await.is_ok() {
            let deadline = self.next_write.get().expect("queued download progress has a deadline");
            smol::Timer::at(deadline).await;
            self.next_write.set(None);
            self.flush_progress().await;
        }
    }

    fn store(&self, record: &mut DownloadRecord) -> io::Result<()> {
        let mut store = self.store.borrow_mut();
        if store.is_none() { *store = Some(DownloadStore::open_or_create(&self.profile).map_err(io::Error::other)?); }
        store.as_mut().expect("the download checkpoint database is open").put(record).map_err(io::Error::other)
    }

    async fn flush_progress(&self) {
        let pending: Vec<_> = self.active.borrow_mut().iter_mut().filter_map(|(guid, download)| {
            let bytes = download.pending_bytes.take()?;
            let (file, directory) = download.staging.as_ref().expect("pending bytes have a staging file");
            let (file, directory) = match file.try_clone().and_then(|file| Ok((file, directory.try_clone()?))) {
                Ok(handles) => handles,
                Err(error) => { eprintln!("opening partial download for checkpoint: {error}"); return None; }
            };
            Some((guid.clone(), download.generation, bytes, file, directory))
        }).collect();
        for (guid, generation, bytes, file, directory) in pending {
            if let Err(error) = smol::unblock(move || file.sync_data().and_then(|()| directory.sync_all())).await {
                eprintln!("synchronizing partial download for checkpoint: {error}");
                continue;
            }
            let mut active = self.active.borrow_mut();
            if let Some(download) = active.get_mut(&guid).filter(|download| download.generation == generation) {
                download.record.checkpoint.received_bytes = bytes;
                if let Err(error) = self.store(&mut download.record) { eprintln!("writing download checkpoint: {error}"); }
            }
        }
    }
}

impl Drop for DownloadCheckpoints {
    fn drop(&mut self) {
        if let Some(store) = self.store.get_mut().take() && let Err(error) = store.close() {
            eprintln!("closing download checkpoints: {error}");
        }
    }
}
