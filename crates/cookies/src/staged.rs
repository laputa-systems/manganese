//! A bounded persistence handoff for a single canonical cookie owner.

use std::fmt;
use std::time::SystemTime;

use profile_cookies::{CanonicalCookie, ChromeTime};

use crate::client::{CookieJar, ResourceCookieContext};
use crate::cookie::AccessResult;
use crate::jar::Jar;
use crate::store::CookieChange;

/// A single in-memory cookie owner whose persistent changes must be acknowledged in order.
pub struct StagedCookieJar {
    jar: CookieJar,
    health: Health,
}

impl fmt::Debug for StagedCookieJar {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("StagedCookieJar").field("health", &self.health).finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Health { Ready, AwaitingPersistence, Poisoned }

/// Why this cookie owner can no longer safely serve operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StagedCookieError {
    /// A previous operation has not been acknowledged.
    AwaitingPersistence,
    /// A previous persistence handoff failed or was abandoned.
    Poisoned,
    /// One operation exceeded the bounded persistent change journal.
    JournalCapacity,
}

impl fmt::Display for StagedCookieError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::AwaitingPersistence => "a cookie operation is awaiting persistence",
            Self::Poisoned => "the cookie owner must be reloaded from its persistent store",
            Self::JournalCapacity => "the cookie operation exceeds the persistent change limit",
        })
    }
}

impl std::error::Error for StagedCookieError {}

/// An operation whose result remains private until its changes are persisted.
/// Dropping it without acknowledgment invalidates the owner.
pub struct PendingCookieOperation<'a, T> {
    owner: &'a mut StagedCookieJar,
    changes: Vec<CookieChange>,
    result: Option<T>,
    acknowledged: bool,
}

impl<T> fmt::Debug for PendingCookieOperation<'_, T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("PendingCookieOperation").field("change_count", &self.changes.len()).finish_non_exhaustive()
    }
}

impl<T> PendingCookieOperation<'_, T> {
    /// Ordered persistent changes to apply in one storage transaction.
    pub fn changes(&self) -> &[CookieChange] { &self.changes }

    /// Releases the result after the complete change batch has committed.
    pub fn acknowledge_persisted(mut self) -> T {
        self.owner.health = Health::Ready;
        self.acknowledged = true;
        self.result.take().expect("a pending cookie operation owns its result")
    }
}

impl<T> Drop for PendingCookieOperation<'_, T> {
    fn drop(&mut self) {
        if !self.acknowledged { self.owner.health = Health::Poisoned; }
    }
}

impl StagedCookieJar {
    /// Takes the canonical rows loaded from the exclusive profile cookie store.
    pub fn from_stored(cookies: Vec<CanonicalCookie>) -> Self {
        let now = ChromeTime::from_system_time(SystemTime::now()).windows_epoch_micros();
        Self { jar: CookieJar { jar: Jar::staged(cookies, now) }, health: Health::Ready }
    }

    fn begin(&self) -> Result<(), StagedCookieError> {
        match self.health {
            Health::Ready => Ok(()),
            Health::AwaitingPersistence => Err(StagedCookieError::AwaitingPersistence),
            Health::Poisoned => Err(StagedCookieError::Poisoned),
        }
    }

    fn pending<T>(&mut self, result: T) -> Result<PendingCookieOperation<'_, T>, StagedCookieError> {
        let Some(changes) = self.jar.jar.take_changes() else {
            self.health = Health::Poisoned;
            return Err(StagedCookieError::JournalCapacity);
        };
        self.health = Health::AwaitingPersistence;
        Ok(PendingCookieOperation { owner: self, changes, result: Some(result), acknowledged: false })
    }

    /// Inspects live cookies without generating persistent changes.
    pub fn inspect(&mut self) -> Result<Vec<CanonicalCookie>, StagedCookieError> {
        self.begin()?;
        Ok(self.jar.inspect())
    }

    /// Stages sanitized debugger cookies as first-party HTTPS writes.
    ///
    /// # Errors
    /// Returns an error if the owner is invalid or the batch exceeds the journal bound.
    pub fn set_debugger_cookies(&mut self, cookies: Vec<CanonicalCookie>)
        -> Result<PendingCookieOperation<'_, bool>, StagedCookieError> {
        self.begin()?;
        let mut included = true;
        for cookie in cookies { included &= self.jar.set_debugger_cookie(cookie); }
        self.pending(included)
    }

    /// Edits a private copy and publishes it only after the caller persists
    /// the difference between the old and new rows in one transaction.
    ///
    /// # Errors
    /// An unavailable owner, rejected edit or failed commit leaves the original
    /// rows untouched. After a storage failure reload before serving requests.
    pub fn edit<T>(
        &mut self,
        edit: impl FnOnce(&mut CookieJar) -> std::io::Result<T>,
        commit: impl FnOnce(&[CanonicalCookie], &[CanonicalCookie]) -> std::io::Result<()>,
    ) -> std::io::Result<T> {
        self.begin().map_err(std::io::Error::other)?;
        let mut candidate = CookieJar { jar: self.jar.jar.detached() };
        let result = edit(&mut candidate)?;
        commit(self.jar.jar.rows(), candidate.jar.rows())?;
        *self = Self::from_stored(candidate.jar.into_rows());
        Ok(result)
    }

    /// Copies session-only rows that cannot be recovered from the backing store.
    ///
    /// # Errors
    /// Refuses to snapshot an uncommitted or invalid owner.
    pub fn session_cookies(&self) -> Result<Vec<CanonicalCookie>, StagedCookieError> {
        self.begin()?;
        Ok(self.jar.jar.rows().iter().filter(|cookie| !cookie.is_persistent()).cloned().collect())
    }

    /// Stages a bounded deletion of matching cookies.
    pub fn delete_matching(&mut self, limit: usize, matches: impl FnMut(&CanonicalCookie) -> bool)
        -> Result<PendingCookieOperation<'_, usize>, StagedCookieError> {
        self.begin()?;
        let removed = self.jar.delete_matching(limit, matches);
        self.pending(removed)
    }

    /// Selects top-level request cookies and stages any expiry changes.
    ///
    /// # Errors
    /// Returns an error if the owner is invalid or this operation exceeds its journal bound.
    pub fn navigation_header(&mut self, url: &str) -> Result<PendingCookieOperation<'_, String>, StagedCookieError> {
        self.begin()?;
        let result = self.jar.navigation_header(url);
        self.pending(result)
    }

    /// Applies a top-level response cookie and stages its persistent changes.
    ///
    /// # Errors
    /// Returns an error if the owner is invalid or this operation exceeds its journal bound.
    pub fn set_from_navigation(&mut self, url: &str, value: &str) -> Result<PendingCookieOperation<'_, Option<AccessResult>>, StagedCookieError> {
        self.begin()?;
        let result = self.jar.set_from_navigation(url, value);
        self.pending(result)
    }

    /// Selects resource request cookies using the browser-authorized context.
    ///
    /// # Errors
    /// Returns an error if the owner is invalid or this operation exceeds its journal bound.
    pub fn resource_header(&mut self, url: &str, context: &ResourceCookieContext) -> Result<PendingCookieOperation<'_, String>, StagedCookieError> {
        self.begin()?;
        let result = self.jar.resource_header(url, context);
        self.pending(result)
    }

    /// Selects canonical cookies with their inclusion results and stages access updates.
    ///
    /// # Errors
    /// Returns an error if the owner is invalid or this operation exceeds its journal bound.
    pub fn cookie_list(&mut self, url: &url_parser::Url, options: &crate::CookieOptions,
        partitions: crate::PartitionCollection) -> Result<PendingCookieOperation<'_, crate::CookieList>, StagedCookieError> {
        self.begin()?;
        let result = self.jar.cookie_list(url, options, partitions);
        self.pending(result)
    }

    /// Selects a top-level document's visible cookies and stages access updates.
    ///
    /// # Errors
    /// Returns an error if the owner is invalid or this operation exceeds its journal bound.
    pub fn document_cookie(&mut self, url: &url_parser::Url) -> Result<PendingCookieOperation<'_, String>, StagedCookieError> {
        self.begin()?;
        let result = self.jar.first_party_document_cookie(url);
        self.pending(result)
    }

    /// Applies a top-level `document.cookie` assignment and stages its changes.
    ///
    /// # Errors
    /// Returns an error if the owner is invalid or this operation exceeds its journal bound.
    pub fn set_document_cookie(&mut self, url: &url_parser::Url, line: &str) -> Result<PendingCookieOperation<'_, Option<AccessResult>>, StagedCookieError> {
        self.begin()?;
        let result = self.jar.set_from_document(url, line);
        self.pending(result)
    }

    /// Selects first-party request cookies and stages access updates.
    ///
    /// # Errors
    /// Returns an error if the owner is invalid or this operation exceeds its journal bound.
    pub fn first_party_header(&mut self, url: &url_parser::Url) -> Result<PendingCookieOperation<'_, String>, StagedCookieError> {
        self.begin()?;
        let result = self.jar.first_party_header(url);
        self.pending(result)
    }

    /// Selects cross-site navigation cookies and stages access updates.
    ///
    /// # Errors
    /// Returns an error if the owner is invalid or this operation exceeds its journal bound.
    pub fn cross_site_navigation_header(&mut self, url: &url_parser::Url) -> Result<PendingCookieOperation<'_, String>, StagedCookieError> {
        self.begin()?;
        let result = self.jar.cross_site_navigation_header(url);
        self.pending(result)
    }

    /// Evicts expired and over-limit cookies, staging every removal.
    ///
    /// # Errors
    /// Returns an error if the owner is invalid or eviction exceeds the journal bound.
    pub fn enforce_limits(&mut self, per_domain: usize, total: usize) -> Result<PendingCookieOperation<'_, ()>, StagedCookieError> {
        self.begin()?;
        self.jar.enforce_limits(per_domain, total);
        self.pending(())
    }

    /// Applies a resource response cookie using the browser-authorized context.
    ///
    /// # Errors
    /// Returns an error if the owner is invalid or this operation exceeds its journal bound.
    pub fn set_from_resource(&mut self, url: &str, value: &str, context: &ResourceCookieContext) -> Result<PendingCookieOperation<'_, Option<AccessResult>>, StagedCookieError> {
        self.begin()?;
        let result = self.jar.set_from_resource(url, value, context);
        self.pending(result)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "storage")]
    use std::path::PathBuf;
    #[cfg(feature = "storage")]
    use std::sync::atomic::{AtomicU64, Ordering};

    #[cfg(feature = "storage")]
    use profile_cookies::{CookieStore, SessionCookies, StoreConfig};

    use super::{StagedCookieError, StagedCookieJar};
    use crate::store::CookieChange;

    #[cfg(feature = "storage")]
    fn path() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        root.join(format!("staged-cookie-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))).join("Cookies")
    }

    #[cfg(feature = "storage")]
    #[test]
    fn persistent_partitioned_cookie_is_visible_after_atomic_commit_and_reopen() {
        let path = path();
        let config = StoreConfig::new(SessionCookies::Restore, None);
        let mut store = CookieStore::open(&path, config.clone()).unwrap();
        let mut owner = StagedCookieJar::from_stored(store.load().unwrap().cookies);
        let pending = owner.set_from_navigation("https://forms.test/start", "part=one; Secure; Partitioned; Path=/; Max-Age=3600").unwrap();
        assert!(matches!(pending.changes(), [CookieChange::Add(_)]));
        assert_eq!(format!("{:?}", pending.changes()[0]), "Add(..)");
        let changes: Vec<_> = pending.changes().iter().map(CookieChange::as_mutation).collect();
        assert_eq!(format!("{:?}", changes[0]), "Add(..)");
        store.apply_atomic(&changes).unwrap();
        assert!(pending.acknowledge_persisted().unwrap().include());
        let read = owner.navigation_header("https://forms.test/next").unwrap();
        assert!(read.changes().is_empty());
        assert_eq!(read.acknowledge_persisted(), "part=one");
        store.close().unwrap();

        let mut store = CookieStore::open(&path, config).unwrap();
        let rows = store.load().unwrap().cookies;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].partition_key.as_ref().unwrap().top_level_site, "https://forms.test");
        let mut reopened = StagedCookieJar::from_stored(rows);
        let read = reopened.navigation_header("https://forms.test/next").unwrap();
        assert_eq!(read.acknowledge_persisted(), "part=one");
        store.close().unwrap();
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn failed_or_abandoned_persistence_invalidates_the_owner() {
        let mut owner = StagedCookieJar::from_stored(Vec::new());
        {
            let pending = owner.set_from_navigation("https://forms.test/", "saved=1; Secure; Max-Age=3600").unwrap();
            assert_eq!(pending.changes().len(), 1);
        }
        assert!(matches!(owner.navigation_header("https://forms.test/"), Err(StagedCookieError::Poisoned)));
    }

    #[test]
    fn forgetting_a_pending_operation_does_not_release_the_owner() {
        let mut owner = StagedCookieJar::from_stored(Vec::new());
        let pending = owner.set_from_navigation("https://forms.test/", "saved=1; Secure; Max-Age=3600").unwrap();
        std::mem::forget(pending);
        assert!(matches!(owner.navigation_header("https://forms.test/"), Err(StagedCookieError::AwaitingPersistence)));
    }

    #[cfg(feature = "storage")]
    #[test]
    fn failed_atomic_store_write_never_exposes_the_staged_cookie() {
        let path = path();
        let config = StoreConfig::new(SessionCookies::Restore, None);
        let mut store = CookieStore::open(&path, config.clone()).unwrap();
        let mut seed = StagedCookieJar::from_stored(Vec::new());
        let first = seed.set_from_navigation("https://forms.test/", "saved=original; Secure; Max-Age=3600").unwrap();
        let operations: Vec<_> = first.changes().iter().map(CookieChange::as_mutation).collect();
        store.apply_atomic(&operations).unwrap();
        first.acknowledge_persisted();

        let mut stale_owner = StagedCookieJar::from_stored(Vec::new());
        let conflicting = stale_owner.set_from_navigation("https://forms.test/", "saved=uncommitted; Secure; Max-Age=3600").unwrap();
        let operations: Vec<_> = conflicting.changes().iter().map(CookieChange::as_mutation).collect();
        assert!(store.apply_atomic(&operations).is_err());
        drop(conflicting);
        assert!(matches!(stale_owner.navigation_header("https://forms.test/"), Err(StagedCookieError::Poisoned)));
        store.close().unwrap();
        let mut store = CookieStore::open(&path, config).unwrap();
        let rows = store.load().unwrap().cookies;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].value, "original");
        store.close().unwrap();
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[cfg(feature = "storage")]
    #[test]
    fn a_commit_without_ack_invalidates_the_owner_and_reloads_the_commit() {
        let path = path();
        let config = StoreConfig::new(SessionCookies::Restore, None);
        let mut store = CookieStore::open(&path, config.clone()).unwrap();
        let mut owner = StagedCookieJar::from_stored(Vec::new());
        let pending = owner.set_from_navigation("https://forms.test/", "saved=committed; Secure; Max-Age=3600").unwrap();
        let operations: Vec<_> = pending.changes().iter().map(CookieChange::as_mutation).collect();
        store.apply_atomic(&operations).unwrap();
        drop(pending);
        assert!(matches!(owner.navigation_header("https://forms.test/"), Err(StagedCookieError::Poisoned)));
        store.close().unwrap();
        let mut store = CookieStore::open(&path, config).unwrap();
        let mut recovered = StagedCookieJar::from_stored(store.load().unwrap().cookies);
        let read = recovered.navigation_header("https://forms.test/").unwrap();
        assert_eq!(read.acknowledge_persisted(), "saved=committed");
        store.close().unwrap();
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn journal_overflow_invalidates_the_owner_before_a_result_is_exposed() {
        let mut seed = StagedCookieJar::from_stored(Vec::new());
        let pending = seed.set_from_navigation("https://forms.test/", "seed=1; Secure; Max-Age=3600").unwrap();
        let CookieChange::Add(cookie) = &pending.changes()[0] else { panic!("expected a persistent cookie") };
        let mut expired = cookie.clone();
        expired.expiry = profile_cookies::ChromeTime::from_windows_epoch_micros(1);
        let cookies = (0..1025).map(|index| { let mut item = expired.clone(); item.name = format!("item{index}"); item }).collect();
        drop(pending);
        let mut owner = StagedCookieJar::from_stored(cookies);
        assert!(matches!(owner.navigation_header("https://forms.test/"), Err(StagedCookieError::JournalCapacity)));
        assert!(matches!(owner.navigation_header("https://forms.test/"), Err(StagedCookieError::Poisoned)));
    }

    #[test]
    fn expired_cookie_deletion_is_staged_before_the_header_is_released() {
        let mut seed = StagedCookieJar::from_stored(Vec::new());
        let pending = seed.set_from_navigation("https://forms.test/", "old=1; Secure; Max-Age=3600").unwrap();
        let CookieChange::Add(cookie) = &pending.changes()[0] else { panic!("expected a persistent cookie") };
        let mut expired = cookie.clone();
        expired.expiry = profile_cookies::ChromeTime::from_windows_epoch_micros(1);
        drop(pending);
        let mut owner = StagedCookieJar::from_stored(vec![expired]);
        let pending = owner.navigation_header("https://forms.test/").unwrap();
        assert!(matches!(pending.changes(), [CookieChange::Delete(_)]));
        assert_eq!(pending.acknowledge_persisted(), "");
    }

    #[test]
    fn access_time_updates_are_journaled() {
        use crate::cookie::{ContextType, CookieOptions};
        use crate::jar::PartitionCollection;

        let mut seed = StagedCookieJar::from_stored(Vec::new());
        let pending = seed.set_from_navigation("https://forms.test/", "saved=1; Secure; Max-Age=3600").unwrap();
        let CookieChange::Add(cookie) = &pending.changes()[0] else { panic!("expected a persistent cookie") };
        let mut old = cookie.clone();
        old.last_access = profile_cookies::ChromeTime::from_windows_epoch_micros(1);
        drop(pending);
        let mut owner = StagedCookieJar::from_stored(vec![old]);
        let options = CookieOptions { exclude_httponly: false, return_excluded_cookies: false, update_access_time: true, context: ContextType::SameSiteStrict };
        let url = url_parser::Url::parse("https://forms.test/").unwrap();
        let _ = owner.jar.jar.get(&url, &options, PartitionCollection::Empty);
        assert!(matches!(owner.jar.jar.take_changes().as_deref(), Some([CookieChange::UpdateAccess(_)])));
    }
}
