//! A cookie jar over an HTTP client's response and request boundary.

use std::path::Path;
use std::time::SystemTime;

use profile_cookies::{CanonicalCookie, ChromeTime, PartitionKey, SourceType, StoreConfig};
use url_parser::Url;

use crate::cookie::{AccessResult, ContextType, CookieOptions, create};
use crate::jar::{Jar, PartitionCollection};
use crate::store::PersistentStore;

/// A `CookieMonster`-shaped jar over a `profile-cookies` store.
pub struct CookieJar {
    jar: Jar,
}

impl CookieJar {
    /// Opens the profile directory that holds `Cookies`, using the current wall clock.
    /// Returns `None` when the store cannot be created.
    pub fn open(directory: &Path, config: StoreConfig) -> Option<Self> {
        let now = ChromeTime::from_system_time(SystemTime::now()).windows_epoch_micros();
        Self::open_at(directory, now - now % 1_000_000, config)
    }

    /// Opens the profile directory that holds `Cookies` at a fixed time in Windows-epoch microseconds.
    /// Returns `None` when the store cannot be created.
    pub fn open_at(directory: &Path, now: i64, config: StoreConfig) -> Option<Self> {
        let store = PersistentStore::at(directory, config)?;
        let mut jar = Jar::new(Some(store), now);
        jar.reopen();
        Some(Self { jar })
    }

    /// Creates a private jar whose cookies live until this jar is dropped.
    pub fn in_memory() -> Self {
        Self { jar: Jar::new(None, ChromeTime::from_system_time(SystemTime::now()).windows_epoch_micros()) }
    }

    pub fn now(&self) -> i64 {
        self.jar.now()
    }

    pub fn advance(&mut self, micros: i64) {
        self.jar.advance(micros);
    }

    /// Parses and stores one `Set-Cookie` line received in a response to `url`.
    /// Returns `None` when the URL or the line cannot be parsed into a cookie.
    pub fn set(&mut self, url: &str, line: &str, source: SourceType, partition: Option<PartitionKey>) -> Option<AccessResult> {
        let url = Url::parse(url).ok()?;
        let cookie = create(&url, line, self.jar.now(), partition, source).cookie?;
        Some(self.jar.set(cookie, &url, &first_party()))
    }

    /// The `Cookie` request header for `url` in a first-party request, without a partition key.
    /// Returns an empty header when `url` is not a valid URL.
    pub fn cookie_header(&mut self, url: &str) -> String {
        self.header(url, false, None)
    }

    /// The `Cookie` request header `url` would send from a first-party partitioned context.
    pub fn cookie_header_for_partition(&mut self, url: &str, partition: &PartitionKey) -> String {
        self.header(url, false, Some(partition))
    }

    /// Selects cookies for a browser-initiated top-level GET, including its first-party partition.
    pub fn navigation_header(&mut self, url: &str) -> String {
        self.refresh_time();
        let key = PartitionKey { top_level_site: crate::cookie::schemeful_site(url), has_cross_site_ancestor: false };
        self.cookie_header_for_partition(url, &key)
    }

    /// Applies one Set-Cookie field at the top-level document response URL.
    pub fn set_from_navigation(&mut self, url: &str, value: &str) -> Option<AccessResult> {
        self.refresh_time();
        let key = PartitionKey { top_level_site: crate::cookie::schemeful_site(url), has_cross_site_ancestor: false };
        self.set(url, value, SourceType::Http, Some(key))
    }

    fn refresh_time(&mut self) {
        let now = ChromeTime::from_system_time(SystemTime::now()).windows_epoch_micros();
        self.jar.advance(now.saturating_sub(self.jar.now()));
    }

    /// The `document.cookie` value `url`'s document would expose.
    pub fn document_cookie(&mut self, url: &str) -> String {
        self.header(url, true, None)
    }

    /// Every live cookie, in `CookieMonster` order.
    pub fn cookies(&mut self) -> Vec<CanonicalCookie> {
        self.jar.all(self.jar.now())
    }

    /// Discards the in-memory list and reloads the persistent store.
    pub fn reopen(&mut self) -> usize {
        self.jar.reopen()
    }

    fn header(&mut self, url: &str, exclude_httponly: bool, partition: Option<&PartitionKey>) -> String {
        let Ok(url) = Url::parse(url) else { return String::new() };
        let options = CookieOptions {
            exclude_httponly,
            return_excluded_cookies: false,
            update_access_time: false,
            context: ContextType::SameSiteStrict,
        };
        let collection = partition.map_or(PartitionCollection::Empty, |key| PartitionCollection::One(Some(key.clone())));
        let (included, _) = self.jar.get(&url, &options, collection);
        self.jar.line(&included)
    }
}

fn first_party() -> CookieOptions {
    CookieOptions {
        exclude_httponly: false,
        return_excluded_cookies: false,
        update_access_time: false,
        context: ContextType::SameSiteStrict,
    }
}
