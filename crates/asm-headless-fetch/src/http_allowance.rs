use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use net_policy::https_upgrades::{Decision, HttpsUpgrades};
use profile_preferences::Preferences;
use smol::channel::{Receiver, Sender};
use url::Url;

#[derive(Default)]
pub(crate) struct HttpAllowance {
    policy: RefCell<HttpsUpgrades>,
    changes: Option<Changes>,
}

struct Change {
    observed: SystemTime,
    expires: SystemTime,
}

struct Changes {
    entries: RefCell<HashMap<String, Change>>,
    notify: Sender<()>,
}

impl HttpAllowance {
    pub(crate) fn open(root: PathBuf) -> io::Result<(Self, Writer)> {
        let preferences = Preferences::load(&root).map_err(io::Error::other)?;
        let policy = HttpsUpgrades::from_allowances(preferences.http_allowances());
        let (notify, pending) = smol::channel::bounded(1);
        Ok((Self { policy: RefCell::new(policy), changes: Some(Changes { entries: RefCell::default(), notify }) },
            Writer { root, pending }))
    }

    pub(crate) fn destination(&self, url: &Url) -> Option<Url> {
        let observed = SystemTime::now();
        match self.policy.borrow_mut().decide(url, observed) {
            Decision::Upgrade(https) => Some(https),
            Decision::AllowHttpUntil(expires) => {
                self.record(url, Change { observed, expires });
                None
            }
            Decision::Exempt => None,
        }
    }

    pub(crate) fn allow_fallback(&self, url: &Url) {
        let observed = SystemTime::now();
        if let Some(expires) = self.policy.borrow_mut().allow_fallback(url, observed) {
            self.record(url, Change { observed, expires });
        }
    }

    fn record(&self, url: &Url, change: Change) {
        if let (Some(changes), Some(host)) = (&self.changes, url.host_str()) {
            changes.entries.borrow_mut().insert(host.to_owned(), change);
            let _ = changes.notify.try_send(());
        }
    }

    pub(crate) fn close(&self) {
        if let Some(changes) = &self.changes { changes.notify.close(); }
    }
}

pub(crate) struct Writer {
    root: PathBuf,
    pending: Receiver<()>,
}

impl Writer {
    pub(crate) async fn run(self, allowance: &HttpAllowance) -> io::Result<()> {
        let changes = allowance.changes.as_ref().expect("a profile writer has a change queue");
        let mut result = Ok(());
        while self.pending.recv().await.is_ok() {
            let entries = changes.entries.take();
            if entries.is_empty() { continue; }
            let root = self.root.clone();
            let (entries, written) = smol::unblock(move || {
                let written = write(&root, &entries);
                (entries, written)
            }).await;
            result = written;
            if let Err(error) = &result {
                eprintln!("persisting HTTP fallback allowances: {error}");
                let mut pending = changes.entries.borrow_mut();
                for (host, change) in entries { pending.entry(host).or_insert(change); }
            }
        }
        result
    }
}

fn write(root: &Path, entries: &HashMap<String, Change>) -> io::Result<()> {
    let mut preferences = Preferences::load(root).map_err(io::Error::other)?;
    for (host, entry) in entries {
        preferences.set_http_allowance(host, entry.observed, entry.expires).map_err(io::Error::other)?;
    }
    preferences.save().map_err(io::Error::other)
}
