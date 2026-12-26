use std::io;

use profile_cookies::{CanonicalCookie, ChromeTime, PartitionKey, Priority, SameSite, SourceScheme, SourceType};
use serde::{Deserialize, Serialize};

/// One cookie at the boundary between the browser and its store.
#[derive(Clone, Serialize, Deserialize)]
pub struct CookieRow {
    name: String, value: String, domain: String, path: String,
    creation: i64, expiry: i64, access: i64, update: i64,
    secure: bool, http_only: bool, same_site: i64, priority: i64,
    partition: Option<(String, bool)>, scheme: i64, port: i32, source: i64,
}

impl std::fmt::Debug for CookieRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CookieRow").field("partitioned", &self.partition.is_some()).finish_non_exhaustive()
    }
}

impl CookieRow {
    /// Return the conservative byte charge for a bounded transfer.
    pub fn footprint(&self) -> Option<usize> {
        self.name.len().checked_add(self.value.len())?.checked_add(self.domain.len())?.checked_add(self.path.len())?
            .checked_add(self.partition.as_ref().map_or(0, |(site, _)| site.len()))?.checked_add(256)
    }
}

impl From<&CanonicalCookie> for CookieRow {
    fn from(c: &CanonicalCookie) -> Self {
        Self { name: c.name.clone(), value: c.value.clone(), domain: c.domain.clone(), path: c.path.clone(),
            creation: c.creation.windows_epoch_micros(), expiry: c.expiry.windows_epoch_micros(),
            access: c.last_access.windows_epoch_micros(), update: c.last_update.windows_epoch_micros(),
            secure: c.secure, http_only: c.http_only, same_site: c.same_site.to_db(), priority: c.priority.to_db(),
            partition: c.partition_key.as_ref().map(|p| (p.top_level_site.clone(), p.has_cross_site_ancestor)),
            scheme: c.source_scheme.to_db(), port: c.source_port, source: c.source_type.to_db() }
    }
}

impl TryFrom<CookieRow> for CanonicalCookie {
    type Error = io::Error;
    fn try_from(c: CookieRow) -> io::Result<Self> {
        if !(-1..=2).contains(&c.same_site) || !(0..=2).contains(&c.scheme) || !(1..=3).contains(&c.source) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid persisted cookie enum"));
        }
        Ok(Self { name: c.name, value: c.value, domain: c.domain, path: c.path,
            creation: ChromeTime::from_windows_epoch_micros(c.creation), expiry: ChromeTime::from_windows_epoch_micros(c.expiry),
            last_access: ChromeTime::from_windows_epoch_micros(c.access), last_update: ChromeTime::from_windows_epoch_micros(c.update),
            secure: c.secure, http_only: c.http_only, same_site: SameSite::from_db(c.same_site),
            priority: Priority::from_db(c.priority).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid cookie priority"))?,
            partition_key: c.partition.map(|(top_level_site, has_cross_site_ancestor)| PartitionKey { top_level_site, has_cross_site_ancestor }),
            source_scheme: SourceScheme::from_db(c.scheme), source_port: c.port, source_type: SourceType::from_db(c.source) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_cookie_row_round_trips_partition_key_and_rejects_unknown_enums() {
        let mut owner = cookies::StagedCookieJar::from_stored(Vec::new());
        let pending = owner.set_from_navigation("https://forms.test/", "part=one; Secure; Partitioned; Max-Age=3600").unwrap();
        let cookies::CookieChange::Add(cookie) = &pending.changes()[0] else { panic!("expected persistent cookie") };
        let bytes = serde_json_lenient::to_vec(&CookieRow::from(cookie)).unwrap();
        let row: CookieRow = serde_json_lenient::from_slice(&bytes).unwrap();
        assert_eq!(format!("{row:?}"), "CookieRow { partitioned: true, .. }");
        assert_eq!(CanonicalCookie::try_from(row).unwrap(), *cookie);
        let mut row = CookieRow::from(cookie);
        row.priority = 42;
        assert!(CanonicalCookie::try_from(row).is_err());
    }
}
