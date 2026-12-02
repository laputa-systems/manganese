use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::sync::{Arc, Mutex};

use smol::channel::{Receiver, Sender};

/// Coordinates cancellation from a debugger with publication by the download manager.
pub struct DownloadCancellation {
    publication: Mutex<Publication>,
    sender: Sender<()>,
    receiver: Receiver<()>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Publication {
    Pending,
    Published,
    Canceled,
    CanceledOnShutdown,
    Abandoned,
}

impl Default for DownloadCancellation {
    fn default() -> Self {
        let (sender, receiver) = smol::channel::bounded(1);
        Self { publication: Mutex::new(Publication::Pending), sender, receiver }
    }
}

impl DownloadCancellation {
    /// Stops pending network and file work unless the final rename already committed.
    pub fn cancel(&self) {
        self.cancel_before_publication(Publication::Canceled);
    }

    pub(crate) fn cancel_for_shutdown(&self) {
        self.cancel_before_publication(Publication::CanceledOnShutdown);
    }

    /// Stops a caller-abandoned recovery while leaving the partial and checkpoint available.
    pub fn abandon(&self) {
        self.cancel_before_publication(Publication::Abandoned);
    }

    /// Whether an explicit cancellation ends the retained download.
    pub fn discards_partial(&self) -> bool {
        matches!(*self.publication.lock().expect("download publication is not poisoned"), Publication::Canceled | Publication::CanceledOnShutdown)
    }

    fn cancel_before_publication(&self, outcome: Publication) {
        let mut publication = self.publication.lock().expect("download publication is not poisoned");
        if *publication == Publication::Pending {
            *publication = outcome;
            self.sender.close();
        }
    }

    /// Whether browser shutdown canceled the download before its final rename.
    pub fn was_canceled_on_shutdown(&self) -> bool {
        *self.publication.lock().expect("download publication is not poisoned") == Publication::CanceledOnShutdown
    }

    /// Wakes a pending network read when a debugger cancels this item.
    pub async fn wait_canceled(&self) { let _ = self.receiver.recv().await; }

    /// Checks whether the browser has canceled an outstanding write.
    pub fn is_canceled(&self) -> bool { self.receiver.is_closed() }

    /// Atomically orders the final filesystem rename against debugger cancellation.
    pub fn publish(&self, rename: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let mut publication = self.publication.lock().expect("download publication is not poisoned");
        if self.is_canceled() { return Err(io::ErrorKind::Interrupted.into()); }
        rename()?;
        *publication = Publication::Published;
        Ok(())
    }
}

pub(crate) enum DownloadItem {
    Active(Arc<DownloadCancellation>),
    Finished,
}

#[derive(Default)]
pub(crate) struct DownloadItems {
    active: HashMap<String, Arc<DownloadCancellation>>,
    recent: VecDeque<String>,
    saved: HashSet<String>,
}

impl DownloadItems {
    pub(crate) fn restore(&mut self, guids: impl IntoIterator<Item = String>) { self.saved.extend(guids); }

    pub(crate) fn active(&self) -> Vec<Arc<DownloadCancellation>> { self.active.values().cloned().collect() }

    pub(crate) fn start(&mut self, guid: &str, cancellation: Arc<DownloadCancellation>) {
        self.active.insert(guid.to_owned(), cancellation);
    }

    pub(crate) fn finish(&mut self, guid: &str) {
        if let Some((guid, _)) = self.active.remove_entry(guid) {
            if self.recent.len() == 1024 { self.recent.pop_front(); }
            self.recent.push_back(guid);
        }
    }

    pub(crate) fn lookup(&self, guid: &str) -> Option<DownloadItem> {
        if let Some(active) = self.active.get(guid) { return Some(DownloadItem::Active(Arc::clone(active))); }
        (self.saved.contains(guid) || self.recent.iter().any(|recent| recent == guid)).then_some(DownloadItem::Finished)
    }
}
