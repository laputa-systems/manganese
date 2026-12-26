use profile_cookies::CanonicalCookie;

#[cfg(feature = "storage")]
mod local;
#[cfg(feature = "storage")]
pub(crate) use local::PersistentStore;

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

#[cfg(feature = "storage")]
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
    #[cfg(feature = "storage")]
    Local(PersistentStore),
    Journal(Journal),
}

#[derive(Default)]
pub(crate) struct Journal {
    changes: Vec<CookieChange>,
    bytes: usize,
    overflow: bool,
}

impl Journal {
    fn record(&mut self, cookie: &CanonicalCookie, change: fn(CanonicalCookie) -> CookieChange) {
        let Self { changes, bytes, overflow } = self;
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
}

impl Persistence {
    pub(crate) fn journal() -> Self { Self::Journal(Journal::default()) }

    pub(crate) fn add(&mut self, cookie: &CanonicalCookie) {
        match self {
            #[cfg(feature = "storage")]
            Self::Local(store) => store.add(cookie),
            Self::Journal(journal) => journal.record(cookie, CookieChange::Add),
        }
    }

    pub(crate) fn delete(&mut self, cookie: &CanonicalCookie) {
        match self {
            #[cfg(feature = "storage")]
            Self::Local(store) => store.delete(cookie),
            Self::Journal(journal) => journal.record(cookie, CookieChange::Delete),
        }
    }

    pub(crate) fn update_access(&mut self, cookie: &CanonicalCookie) {
        match self {
            #[cfg(feature = "storage")]
            Self::Local(store) => store.update_access(cookie),
            Self::Journal(journal) => journal.record(cookie, CookieChange::UpdateAccess),
        }
    }

    #[cfg(feature = "storage")]
    pub(crate) fn reopen(&mut self) -> Vec<CanonicalCookie> {
        match self { Self::Local(store) => store.reopen(), Self::Journal(_) => Vec::new() }
    }

    pub(crate) fn take_changes(&mut self) -> Option<Vec<CookieChange>> {
        match self {
            Self::Journal(journal) if !journal.overflow => {
                journal.bytes = 0;
                Some(std::mem::take(&mut journal.changes))
            }
            _ => None,
        }
    }
}
