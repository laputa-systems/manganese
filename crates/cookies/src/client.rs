//! A cookie jar over an HTTP client's response and request boundary.

#[cfg(feature = "storage")]
use std::path::Path;
use std::time::SystemTime;

use profile_cookies::{CanonicalCookie, ChromeTime, PartitionKey, SourceType};
#[cfg(feature = "storage")]
use profile_cookies::StoreConfig;
use url_parser::Url;

use crate::cookie::{AccessResult, ContextType, CookieOptions, create};
use crate::jar::{Jar, PartitionCollection};
#[cfg(feature = "storage")]
use crate::store::PersistentStore;

/// A `CookieMonster`-shaped jar over a `profile-cookies` store.
pub struct CookieJar {
    pub(crate) jar: Jar,
}

/// The schemeful SameSite context of a resource request and response.
/// Same-site requires the request URL, site for cookies, initiator and considered
/// redirect URLs to be same-site; otherwise use cross-site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceSameSite {
    SameSite,
    CrossSite,
}

/// Cookie context computed by the browser for a resource request and its response.
/// The partition key identifies the top-level site and the cross-site ancestor bit.
#[derive(Clone, Debug)]
pub struct ResourceCookieContext {
    pub same_site: ResourceSameSite,
    pub partition: Option<PartitionKey>,
    /// Third-party policy grants access only to the selected partition.
    pub partitioned_only: bool,
}

impl ResourceCookieContext {
    fn options(&self, same_site_context: ContextType) -> CookieOptions {
        let context = match self.same_site {
            ResourceSameSite::SameSite => same_site_context,
            ResourceSameSite::CrossSite => ContextType::CrossSite,
        };
        CookieOptions { exclude_httponly: false, return_excluded_cookies: false, update_access_time: false, context }
    }
}

#[cfg(feature = "storage")]
impl CookieJar {
    /// Opens the profile directory that holds `Cookies`, using the current wall clock.
    /// Returns `None` when the store cannot be created.
    pub fn open(directory: &Path, config: StoreConfig) -> Option<Self> {
        let now = ChromeTime::from_system_time(SystemTime::now()).windows_epoch_micros();
        Self::open_at(directory, now - now % 1_000_000, config)
    }

    /// Opens the persistent profile under the browser's startup deadline.
    pub fn open_until(directory: &Path, config: StoreConfig, deadline: std::time::Instant) -> Option<Self> {
        let now = ChromeTime::from_system_time(SystemTime::now()).windows_epoch_micros();
        let (store, cookies) = PersistentStore::at_until(directory, config, deadline)?;
        Some(Self { jar: Jar::from_open_store(store, cookies, now - now % 1_000_000) })
    }

    /// Opens the profile directory that holds `Cookies` at a fixed time in Windows-epoch microseconds.
    /// Returns `None` when the store cannot be created.
    pub fn open_at(directory: &Path, now: i64, config: StoreConfig) -> Option<Self> {
        let store = PersistentStore::at(directory, config)?;
        let mut jar = Jar::from_open_store(store, Vec::new(), now);
        jar.reopen();
        Some(Self { jar })
    }

    /// Discards the in-memory list and reloads the persistent store.
    pub fn reopen(&mut self) -> usize {
        self.jar.reopen()
    }
}

impl CookieJar {
    /// Creates a private jar whose cookies live until this jar is dropped.
    pub fn in_memory() -> Self {
        Self { jar: Jar::in_memory(ChromeTime::from_system_time(SystemTime::now()).windows_epoch_micros()) }
    }

    pub fn now(&self) -> i64 {
        self.jar.now()
    }

    pub fn advance(&mut self, micros: i64) {
        self.jar.advance(micros);
    }

    /// Parses and stores one cookie for `url`. Script writes cannot set or overwrite HttpOnly cookies.
    /// Returns `None` when the URL or the line cannot be parsed into a cookie.
    pub fn set(&mut self, url: &str, line: &str, source: SourceType, partition: Option<PartitionKey>) -> Option<AccessResult> {
        let url = Url::parse(url).ok()?;
        self.set_at(&url, line, source, partition)
    }

    fn set_at(&mut self, url: &Url, line: &str, source: SourceType, partition: Option<PartitionKey>) -> Option<AccessResult> {
        let parsed = create(url, line, self.jar.now(), partition, source);
        let cookie = parsed.cookie?;
        debug_assert!(parsed.status.is_include());
        let options = CookieOptions { exclude_httponly: source == SourceType::Script, ..first_party() };
        Some(self.jar.set(cookie, url, &options))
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
        self.cookie_header_for_partition(url, &first_party_partition(url))
    }

    /// Select HTTP cookies for a browser navigation or same-origin request and record access.
    pub fn first_party_header(&mut self, url: &Url) -> String {
        self.select_first_party(url, SourceType::Http, ContextType::SameSiteStrict)
    }

    /// A cross-site top-level GET uses the destination partition but cannot send Strict cookies.
    pub fn cross_site_navigation_header(&mut self, url: &Url) -> String {
        self.select_first_party(url, SourceType::Http, ContextType::SameSiteLax)
    }

    /// Read a top-level document's unpartitioned and first-party partitioned cookies, excluding HttpOnly.
    pub fn first_party_document_cookie(&mut self, url: &Url) -> String {
        self.select_first_party(url, SourceType::Script, ContextType::SameSiteStrict)
    }

    fn select_first_party(&mut self, url: &Url, source: SourceType, context: ContextType) -> String {
        self.refresh_time();
        let key = first_party_partition(url.as_str());
        let options = CookieOptions {
            exclude_httponly: source == SourceType::Script, update_access_time: true, context, ..first_party()
        };
        let (included, _) = self.jar.get(url, &options, PartitionCollection::One(Some(key)));
        self.jar.line(&included)
    }

    /// Evict expired cookies, then enforce domain and total limits in last-access order.
    /// Domain eviction removes nonsecure cookies first.
    pub fn enforce_limits(&mut self, per_domain: usize, total: usize) {
        self.refresh_time();
        self.jar.enforce_limits(per_domain, total);
    }

    /// Applies one Set-Cookie field at the top-level document response URL.
    pub fn set_from_navigation(&mut self, url: &str, value: &str) -> Option<AccessResult> {
        self.refresh_time();
        self.set(url, value, SourceType::Http, Some(first_party_partition(url)))
    }

    /// Apply a top-level document.cookie assignment. A malformed line returns `None`.
    pub fn set_from_document(&mut self, url: &Url, line: &str) -> Option<AccessResult> {
        self.refresh_time();
        self.set_at(url, line, SourceType::Script, Some(first_party_partition(url.as_str())))
    }

    /// Selects cookies for a resource request when credentials and cookie settings permit access.
    /// An invalid URL produces an empty header.
    pub fn resource_header(&mut self, url: &str, context: &ResourceCookieContext) -> String {
        self.refresh_time();
        let Ok(url) = Url::parse(url) else { return String::new() };
        let collection = context.partition.as_ref().map_or(PartitionCollection::Empty, |key| PartitionCollection::One(Some(key.clone())));
        let (mut included, _) = self.jar.get(&url, &context.options(ContextType::SameSiteStrict), collection);
        if context.partitioned_only { included.retain(|(cookie, _)| cookie.partition_key.is_some()); }
        self.jar.line(&included)
    }

    /// Applies a resource response's Set-Cookie field when the caller permits cookie access.
    /// Returns `None` if the URL or cookie cannot be parsed.
    pub fn set_from_resource(&mut self, url: &str, value: &str, context: &ResourceCookieContext) -> Option<AccessResult> {
        self.refresh_time();
        let url = Url::parse(url).ok()?;
        let cookie = create(&url, value, self.jar.now(), context.partition.clone(), SourceType::Http).cookie?;
        if context.partitioned_only && cookie.partition_key.is_none() { return None; }
        Some(self.jar.set(cookie, &url, &context.options(ContextType::SameSiteLax)))
    }

    pub(crate) fn refresh_time(&mut self) {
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

    /// Returns live cookies for a debugger without updating their access time.
    pub fn inspect(&mut self) -> Vec<CanonicalCookie> {
        self.refresh_time();
        self.jar.live_cookies()
    }

    /// Stores a debugger cookie validated against its synthesized origin as a
    /// first-party HTTPS write. The caller must sanitize the cookie first.
    pub fn set_debugger_cookie(&mut self, cookie: CanonicalCookie) -> bool {
        self.refresh_time();
        self.jar.set_debugger_cookie(cookie, &first_party()).status.is_include()
    }

    /// Removes up to `limit` cookies matching the supplied filter.
    pub fn delete_matching(&mut self, limit: usize, matches: impl FnMut(&CanonicalCookie) -> bool) -> usize {
        self.jar.delete_matching(limit, matches)
    }

    /// Selects canonical cookies under the supplied Chromium cookie options.
    pub fn cookie_list(&mut self, url: &Url, options: &CookieOptions, partitions: PartitionCollection) -> crate::CookieList {
        self.refresh_time();
        self.jar.get(url, options, partitions)
    }

    fn header(&mut self, url: &str, exclude_httponly: bool, partition: Option<&PartitionKey>) -> String {
        let options = CookieOptions {
            exclude_httponly,
            return_excluded_cookies: false,
            update_access_time: false,
            context: ContextType::SameSiteStrict,
        };
        self.header_with_options(url, &options, partition)
    }

    fn header_with_options(&mut self, url: &str, options: &CookieOptions, partition: Option<&PartitionKey>) -> String {
        let Ok(url) = Url::parse(url) else { return String::new() };
        let collection = partition.map_or(PartitionCollection::Empty, |key| PartitionCollection::One(Some(key.clone())));
        let (included, _) = self.jar.get(&url, options, collection);
        self.jar.line(&included)
    }
}

fn first_party_partition(url: &str) -> PartitionKey {
    PartitionKey { top_level_site: crate::cookie::schemeful_site(url), has_cross_site_ancestor: false }
}

fn first_party() -> CookieOptions {
    CookieOptions {
        exclude_httponly: false,
        return_excluded_cookies: false,
        update_access_time: false,
        context: ContextType::SameSiteStrict,
    }
}

#[cfg(test)]
mod resource_tests {
    use profile_cookies::PartitionKey;

    use super::{CookieJar, ResourceCookieContext, ResourceSameSite};

    fn context(same_site: ResourceSameSite, site: &str, ancestor: bool) -> ResourceCookieContext {
        ResourceCookieContext {
            same_site,
            partition: Some(PartitionKey { top_level_site: site.to_string(), has_cross_site_ancestor: ancestor }),
            partitioned_only: false,
        }
    }

    #[test]
    fn partition_only_resources_neither_send_nor_store_unpartitioned_cookies() {
        let mut jar = CookieJar::in_memory();
        let url = "https://embed.test/";
        let mut context = context(ResourceSameSite::CrossSite, "https://top.test", true);
        jar.set_from_resource(url, "regular=original; Secure; SameSite=None", &context).unwrap();
        context.partitioned_only = true;
        assert!(jar.set_from_resource(url, "regular=blocked; Secure; SameSite=None", &context).is_none());
        assert!(jar.set_from_resource(url, "chips=allowed; Secure; SameSite=None; Partitioned", &context).unwrap().status.is_include());
        assert_eq!(jar.resource_header(url, &context), "chips=allowed");
        context.partitioned_only = false;
        assert_eq!(jar.resource_header(url, &context), "regular=original; chips=allowed");
    }

    #[test]
    fn resource_same_site_controls_http_only_reads_and_writes() {
        let mut jar = CookieJar::in_memory();
        let url = "https://cdn.example.test/resource";
        let same = context(ResourceSameSite::SameSite, "https://example.test", false);
        let cross = context(ResourceSameSite::CrossSite, "https://other.test", true);
        for line in ["strict=1; Secure; HttpOnly; SameSite=Strict", "lax=1; Secure; HttpOnly; SameSite=Lax", "none=1; Secure; HttpOnly; SameSite=None"] {
            assert!(jar.set_from_resource(url, line, &same).unwrap().status.is_include());
        }
        assert_eq!(jar.resource_header(url, &same), "strict=1; lax=1; none=1");
        assert_eq!(jar.resource_header(url, &cross), "none=1");
        for line in ["cross_strict=1; Secure; SameSite=Strict", "cross_lax=1; Secure; SameSite=Lax", "cross_default=1; Secure"] {
            assert!(!jar.set_from_resource(url, line, &cross).unwrap().status.is_include());
        }
        assert!(jar.set_from_resource(url, "cross_none=1; Secure; HttpOnly; SameSite=None", &cross).unwrap().status.is_include());
        assert_eq!(jar.resource_header(url, &cross), "none=1; cross_none=1");
    }

    #[test]
    fn resource_partition_isolated_by_top_level_site_and_ancestor() {
        let mut jar = CookieJar::in_memory();
        let url = "https://cdn.example.test/";
        let first = context(ResourceSameSite::CrossSite, "https://one.test", true);
        let second = context(ResourceSameSite::CrossSite, "https://two.test", true);
        let ancestor = context(ResourceSameSite::CrossSite, "https://one.test", false);
        for (ctx, value) in [(&first, "one"), (&second, "two"), (&ancestor, "ancestor")] {
            assert!(jar.set_from_resource(url, &format!("p={value}; Secure; HttpOnly; SameSite=None; Partitioned"), ctx).unwrap().status.is_include());
        }
        assert!(jar.set_from_resource(url, "shared=1; Secure; SameSite=None", &first).unwrap().status.is_include());
        assert_eq!(jar.resource_header(url, &first), "p=one; shared=1");
        assert_eq!(jar.resource_header(url, &second), "p=two; shared=1");
        assert_eq!(jar.resource_header(url, &ancestor), "p=ancestor; shared=1");
        let no_partition = ResourceCookieContext { same_site: ResourceSameSite::CrossSite, partition: None, partitioned_only: false };
        assert_eq!(jar.resource_header(url, &no_partition), "shared=1");
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;
    use profile_cookies::SourceType::Http;

    fn put(jar: &mut CookieJar, url: &str, line: &str) {
        assert!(jar.set(url, line, Http, None).unwrap().status.is_include());
        jar.advance(1_000);
    }

    #[test]
    fn evict_expired_then_insecure_for_a_domain_then_oldest_overall() {
        let mut jar = CookieJar::in_memory();
        let url = "https://example.com/";
        let other = "https://elsewhere.test/";
        put(&mut jar, url, "secure=one; Secure");
        put(&mut jar, url, "expired=one; Secure; Max-Age=1");
        put(&mut jar, url, "old=two");
        put(&mut jar, url, "new=three; Domain=example.com");
        put(&mut jar, other, "other=four");
        jar.advance(2_000_000);
        jar.jar.enforce_limits(2, 3);
        assert_eq!(jar.cookie_header(url), "secure=one; new=three");
        assert_eq!(jar.cookie_header(other), "other=four");
        jar.jar.enforce_limits(2, 2);
        assert_eq!(jar.cookie_header(url), "new=three");
        assert_eq!(jar.cookie_header(other), "other=four");
        jar.enforce_limits(0, 0);
        assert!(jar.cookies().is_empty());
    }

    #[test]
    fn equal_path_and_time_keep_unpartitioned_then_partition_order() {
        let mut jar = CookieJar::in_memory();
        let url = Url::parse("https://embed.test/").unwrap();
        for label in ["z", "a", "plain"] {
            let partition = (label != "plain").then(|| PartitionKey {
                top_level_site: format!("https://{label}.test"), has_cross_site_ancestor: true,
            });
            let line = format!("c={label}; Secure; Partitioned; Path=/");
            assert!(jar.set(url.as_str(), &line, Http, partition).unwrap().status.is_include());
        }
        let (selected, _) = jar.cookie_list(&url, &first_party(), PartitionCollection::All);
        assert_eq!(jar.jar.line(&selected), "c=plain; c=a; c=z");
        assert_eq!(jar.first_party_header(&url), "c=plain");
    }

    #[test]
    fn cross_site_top_level_get_excludes_strict_but_keeps_lax_and_destination_partition() {
        let mut jar = CookieJar::in_memory();
        let target = Url::parse("https://destination.test/path").unwrap();
        for line in [
            "strict=stay; SameSite=Strict", "lax=send; HttpOnly; SameSite=Lax", "unspecified=send",
            "partitioned=send; Partitioned; Secure; SameSite=None",
        ] {
            assert!(jar.set_from_navigation(target.as_str(), line).unwrap().status.is_include());
        }
        assert!(jar.set_from_navigation("https://source.test/", "elsewhere=no").unwrap().status.is_include());
        let line = jar.cross_site_navigation_header(&target);
        let mut pairs: Vec<_> = line.split("; ").collect();
        pairs.sort_unstable();
        assert_eq!(pairs, ["lax=send", "partitioned=send", "unspecified=send"]);
        assert!(jar.first_party_header(&target).split("; ").any(|pair| pair == "strict=stay"));
        assert!(!jar.first_party_document_cookie(&target).contains("lax=send"));
    }

    #[test]
    fn document_writes_cannot_expose_replace_or_expire_http_only_cookies() {
        let mut jar = CookieJar::in_memory();
        let url = Url::parse("https://example.org/doc/page").unwrap();
        assert!(jar.set_from_navigation(url.as_str(), "only=private; HttpOnly; Path=/").unwrap().status.is_include());
        assert!(jar.set_from_document(&url, "visible=one").unwrap().status.is_include());
        for line in ["only=new; Path=/", "only=; Max-Age=0; Path=/", "other=two; HttpOnly"] {
            assert!(!jar.set_from_document(&url, line).unwrap().status.is_include());
            assert_eq!(jar.first_party_document_cookie(&url), "visible=one");
            assert_eq!(jar.first_party_header(&url), "visible=one; only=private");
        }
        assert_eq!(jar.cookies().iter().filter(|c| c.source_type == SourceType::Script).count(), 1);
        assert!(!jar.set(url.as_str(), "only=public; Path=/", SourceType::Script, None).unwrap().status.is_include());
        let private = "p=secret; HttpOnly; Secure; Partitioned; Path=/";
        assert!(jar.set_from_navigation(url.as_str(), private).unwrap().status.is_include());
        assert!(!jar.set_from_document(&url, "p=new; Secure; Partitioned; Path=/").unwrap().status.is_include());
        assert_eq!(jar.first_party_document_cookie(&url), "visible=one");
        assert_eq!(jar.first_party_header(&url), "visible=one; only=private; p=secret");
    }

    #[test]
    fn document_cookies_obey_default_path_first_party_partition_and_line_parsing() {
        let mut jar = CookieJar::in_memory();
        let url = Url::parse("https://example.org/doc/page").unwrap();
        let other = PartitionKey { top_level_site: "https://other.test".into(), has_cross_site_ancestor: false };
        assert!(jar.set(url.as_str(), "p=elsewhere; Partitioned; Secure", Http, Some(other)).unwrap().status.is_include());
        for line in ["visible=one", "p=part; Partitioned; Secure", "blocked=one; Domain=example.invalid",
            "accent=嗨", "a=a\r\nb=b", "a=a\0b=b", "empty"] {
            jar.advance(1000);
            jar.set_from_document(&url, line);
        }
        assert_eq!(jar.first_party_document_cookie(&url), "visible=one; p=part; accent=嗨; empty");
        assert_eq!(jar.first_party_document_cookie(&url.join("/other").unwrap()), "");
        jar.set_from_document(&url, "visible=x; Max-Age=0");
        assert_eq!(jar.first_party_document_cookie(&url), "p=part; accent=嗨; empty");
        assert_eq!(jar.first_party_header(&url), "p=part; accent=嗨; empty");
    }

    #[test]
    fn http_access_refreshes_only_selected_cookies_before_eviction() {
        let mut jar = CookieJar::in_memory();
        let url = "https://example.org/";
        jar.advance(-120_000_000);
        put(&mut jar, url, "a=one; HttpOnly; Path=/read");
        put(&mut jar, url, "b=two; Path=/other");
        assert_eq!(jar.first_party_header(&Url::parse("https://example.org/read").unwrap()), "a=one");
        jar.enforce_limits(1, 10);
        assert_eq!(jar.first_party_header(&Url::parse("https://example.org/read").unwrap()), "a=one");
        assert!(jar.document_cookie("https://example.org/read").is_empty());
        assert!(jar.navigation_header("https://example.org/other").is_empty());
    }
}
