use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use profile_cookies::{CanonicalCookie, CookieCrypto, CookieStore, SessionCookies, StoreConfig};

static NEXT: AtomicU64 = AtomicU64::new(0);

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
