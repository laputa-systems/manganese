use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use profile_cookies::{CanonicalCookie, CookieCrypto, CookieStore, SessionCookies, StoreConfig};

static NEXT: AtomicU64 = AtomicU64::new(0);

const MAX_JOURNAL_CHANGES: usize = 1024;
const MAX_JOURNAL_BYTES: usize = 1024 * 1024;

/// An ordered persistent change produced by the canonical cookie owner.
#[derive(Clone)]
pub enum CookieChange {
    /// Insert a canonical cookie into the persistent store.
    Add(CanonicalCookie),
    /// Delete the matching persistent cookie.
    Delete(CanonicalCookie),
    /// Update the matching cookie's last-access time.
    UpdateAccess(CanonicalCookie),
}

impl std::fmt::Debug for CookieChange {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self { Self::Add(_) => "Add(..)", Self::Delete(_) => "Delete(..)", Self::UpdateAccess(_) => "UpdateAccess(..)" })
    }
}

impl CookieChange {
    /// Borrows this change for an atomic profile-store transaction.
    pub fn as_mutation(&self) -> profile_cookies::CookieMutation<'_> {
        match self {
            Self::Add(cookie) => profile_cookies::CookieMutation::Add(cookie),
            Self::Delete(cookie) => profile_cookies::CookieMutation::Delete(cookie),
            Self::UpdateAccess(cookie) => profile_cookies::CookieMutation::UpdateAccess(cookie),
        }
    }
}

pub(crate) enum Persistence {
    Local(PersistentStore),
    Journal { changes: Vec<CookieChange>, bytes: usize, overflow: bool },
}

impl Persistence {
    pub(crate) fn journal() -> Self { Self::Journal { changes: Vec::new(), bytes: 0, overflow: false } }

    fn record(&mut self, cookie: &CanonicalCookie, change: fn(CanonicalCookie) -> CookieChange) {
        let Self::Journal { changes, bytes, overflow } = self else { unreachable!("journal operation") };
        let length = cookie.name.len().checked_add(cookie.value.len()).and_then(|n| n.checked_add(cookie.domain.len()))
            .and_then(|n| n.checked_add(cookie.path.len())).and_then(|n| n.checked_add(cookie.partition_key.as_ref().map_or(0, |key| key.top_level_site.len())))
            .and_then(|n| n.checked_add(256)).and_then(|n| bytes.checked_add(n));
        let Some(length) = length.filter(|&n| n <= MAX_JOURNAL_BYTES && !*overflow && changes.len() < MAX_JOURNAL_CHANGES) else {
            *overflow = true;
            return;
        };
        *bytes = length;
        changes.push(change(cookie.clone()));
    }

    pub(crate) fn add(&mut self, cookie: &CanonicalCookie) {
        match self { Self::Local(store) => store.add(cookie), Self::Journal { .. } => self.record(cookie, CookieChange::Add) }
    }
    pub(crate) fn delete(&mut self, cookie: &CanonicalCookie) {
        match self { Self::Local(store) => store.delete(cookie), Self::Journal { .. } => self.record(cookie, CookieChange::Delete) }
    }
    pub(crate) fn update_access(&mut self, cookie: &CanonicalCookie) {
        match self { Self::Local(store) => store.update_access(cookie), Self::Journal { .. } => self.record(cookie, CookieChange::UpdateAccess) }
    }
    pub(crate) fn reopen(&mut self) -> Vec<CanonicalCookie> {
        match self { Self::Local(store) => store.reopen(), Self::Journal { .. } => Vec::new() }
    }
    pub(crate) fn take_changes(&mut self) -> Option<Vec<CookieChange>> {
        let Self::Journal { changes, bytes, overflow } = self else { return None };
        if *overflow { return None; }
        *bytes = 0;
        Some(std::mem::take(changes))
    }
}

pub struct PersistentStore {
    directory: PathBuf,
    store: Option<CookieStore>,
    config: StoreConfig,
    owned: bool,
}

impl PersistentStore {
    pub fn open() -> Option<Self> {
        let base = std::env::var_os("GOLDENS_SCRATCH")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("TMPDIR").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from(".work/tmp"));
        let base = if base.is_absolute() { base } else { std::env::current_dir().ok()?.join(base) };
        let directory = base.join(format!(
            "manganese-cookies-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&directory).ok()?;
        Self::scratch_at(&directory, StoreConfig::new(SessionCookies::Restore, Some(CookieCrypto::posix())))
    }

    pub fn at(directory: &Path, config: StoreConfig) -> Option<Self> {
        Self::open_at(directory, config, false)
    }

    pub(crate) fn at_until(directory: &Path, config: StoreConfig, deadline: Instant) -> Option<(Self, Vec<CanonicalCookie>)> {
        let (store, loaded) = CookieStore::open_and_load_until(&database(directory), config.clone(), deadline).ok()?;
        Some((Self { directory: directory.to_path_buf(), store: Some(store), config, owned: false }, loaded.cookies))
    }

    fn scratch_at(directory: &Path, config: StoreConfig) -> Option<Self> {
        Self::open_at(directory, config, true)
    }

    fn open_at(directory: &Path, config: StoreConfig, owned: bool) -> Option<Self> {
        fs::create_dir_all(directory).ok()?;
        let store = CookieStore::open(&database(directory), config.clone()).ok()?;
        Some(Self { directory: directory.to_path_buf(), store: Some(store), config, owned })
    }
    pub fn add(&mut self, cookie: &CanonicalCookie) {
        if let Some(store) = self.store.as_mut() {
            let _ = store.add(cookie);
            let _ = store.flush();
        }
    }

    pub fn update_access(&mut self, cookie: &CanonicalCookie) {
        if let Some(store) = self.store.as_mut() {
            let _ = store.update_access_time(cookie);
            let _ = store.flush();
        }
    }

    pub fn delete(&mut self, cookie: &CanonicalCookie) {
        if let Some(store) = self.store.as_mut() {
            let _ = store.delete(cookie);
            let _ = store.flush();
        }
    }

    pub fn reopen(&mut self) -> Vec<CanonicalCookie> {
        if let Some(store) = self.store.take() {
            let _ = store.close();
        }
        let Ok(mut store) = CookieStore::open(&database(&self.directory), self.config.clone()) else {
            return Vec::new();
        };
        let loaded = store.load().map(|loaded| loaded.cookies).unwrap_or_default();
        self.store = Some(store);
        loaded
    }
}

impl Drop for PersistentStore {
    fn drop(&mut self) {
        if let Some(store) = self.store.take() {
            let _ = store.close();
        }
        if self.owned {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }
}

fn database(directory: &Path) -> PathBuf {
    directory.join("Cookies")
}
