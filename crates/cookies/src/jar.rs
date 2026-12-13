use profile_cookies::{CanonicalCookie, ChromeTime, PartitionKey};
use url_parser::Url;

use crate::cookie::{
    AccessResult, CookieOptions, DEFAULT_COOKIEABLE_SCHEMES, build_cookie_line, describe, get_key, include_for_request_url,
    is_equivalent_for_secure_cookie_matching, is_expired, is_persistent, is_set_permitted_in_context, ref_unique_key,
};
use crate::status::{InclusionStatus, exclusion, warning};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PartitionCollection {
    Empty,
    All,
    One(Option<PartitionKey>),
}

pub struct Jar {
    cookies: Vec<CanonicalCookie>,
    store: Option<crate::store::Persistence>,
    now: i64,
}

impl Jar {
    pub fn new(store: Option<crate::store::PersistentStore>, now: i64) -> Self {
        Self { cookies: Vec::new(), store: store.map(crate::store::Persistence::Local), now }
    }

    pub(crate) fn from_open_store(store: crate::store::PersistentStore, cookies: Vec<CanonicalCookie>, now: i64) -> Self {
        Self { cookies, store: Some(crate::store::Persistence::Local(store)), now }
    }

    pub(crate) fn staged(cookies: Vec<CanonicalCookie>, now: i64) -> Self {
        Self { cookies, store: Some(crate::store::Persistence::journal()), now }
    }

    pub(crate) fn take_changes(&mut self) -> Option<Vec<crate::store::CookieChange>> {
        self.store.as_mut()?.take_changes()
    }

    pub fn now(&self) -> i64 {
        self.now
    }

    pub fn advance(&mut self, micros: i64) {
        self.now = self.now.saturating_add(micros);
    }

    fn key(&self, cookie: &CanonicalCookie) -> String {
        get_key(&cookie.domain)
    }

    fn garbage_collect_expired(&mut self, current: i64) {
        let mut removed = Vec::new();
        self.cookies.retain(|cookie| {
            if is_expired(cookie, current) {
                removed.push(cookie.clone());
                false
            } else {
                true
            }
        });
        for cookie in removed {
            if let Some(store) = &mut self.store && is_persistent(&cookie) {
                store.delete(&cookie);
            }
        }
    }

    pub fn all(&mut self, current: i64) -> Vec<CanonicalCookie> {
        self.garbage_collect_expired(current);
        let mut cookies = self.ordered();
        cookies.sort_by(compare_cookies);
        cookies
    }

    pub(crate) fn live_cookies(&self) -> Vec<CanonicalCookie> {
        let mut cookies = self.ordered();
        cookies.retain(|cookie| !is_expired(cookie, self.now));
        cookies.sort_by(compare_cookies);
        cookies
    }

    fn ordered(&self) -> Vec<CanonicalCookie> {
        let mut cookies: Vec<CanonicalCookie> = self.cookies.iter().filter(|cookie| cookie.partition_key.is_none()).cloned().collect();
        cookies.sort_by(|a, b| self.key(a).cmp(&self.key(b)));
        let mut partitions: Vec<PartitionKey> = self
            .cookies
            .iter()
            .filter_map(|cookie| cookie.partition_key.clone())
            .collect();
        partitions.sort_by(|a, b| a.top_level_site.cmp(&b.top_level_site).then(a.has_cross_site_ancestor.cmp(&b.has_cross_site_ancestor)));
        partitions.dedup();
        for partition in partitions {
            for cookie in &self.cookies {
                if cookie.partition_key.as_ref() == Some(&partition) {
                    cookies.push(cookie.clone());
                }
            }
        }
        cookies
    }

    pub fn set(&mut self, cookie: CanonicalCookie, source_url: &Url, options: &CookieOptions) -> AccessResult {
        let access = is_set_permitted_in_context(&cookie, source_url, options, self.now);
        self.insert(cookie, options, access)
    }

    pub(crate) fn set_debugger_cookie(&mut self, cookie: CanonicalCookie, options: &CookieOptions) -> AccessResult {
        let access = crate::cookie::debugger_set_access(&cookie, options, self.now);
        self.insert(cookie, options, access)
    }

    fn insert(&mut self, mut cookie: CanonicalCookie, options: &CookieOptions, mut access: AccessResult) -> AccessResult {
        let creation = if cookie.creation.is_null() { ChromeTime::from_windows_epoch_micros(self.now()) } else { cookie.creation };
        cookie.creation = creation;
        let already_expired = is_expired(&cookie, creation.windows_epoch_micros());

        let key = self.key(&cookie);
        let partition_present = cookie.partition_key.as_ref().is_none_or(|partition| {
            self.cookies.iter().any(|existing| existing.partition_key.as_ref() == Some(partition))
        });
        let mut creation_to_inherit: Option<ChromeTime> = None;
        let mut deletion_candidate: Option<usize> = None;
        if partition_present {
            for (index, existing) in self.cookies.iter().enumerate() {
                if self.key(existing) != key {
                    continue;
                }
                if existing.partition_key != cookie.partition_key {
                    continue;
                }
                if existing.secure && !access.allowed_to_access_secure_cookies && is_equivalent_for_secure_cookie_matching(&cookie, existing) {
                    access.status.add_exclusion(exclusion::OVERWRITE_SECURE);
                }
                if ref_unique_key(&cookie) == ref_unique_key(existing) {
                    if options.exclude_httponly && existing.http_only {
                        access.status.add_exclusion(exclusion::OVERWRITE_HTTP_ONLY);
                    } else {
                        deletion_candidate = Some(index);
                    }
                }
            }
        }
        if let Some(index) = deletion_candidate {
            let existing = &self.cookies[index];
            if existing.value == cookie.value {
                creation_to_inherit = Some(existing.creation);
            }
            if access.status.is_include() {
                let removed = self.cookies.remove(index);
                if let Some(store) = &mut self.store && is_persistent(&removed) {
                    store.delete(&removed);
                }
            }
        }
        if access.status.is_include() && !already_expired {
            if let Some(creation) = creation_to_inherit {
                cookie.creation = creation;
            }
            if let Some(store) = &mut self.store && is_persistent(&cookie) {
                store.add(&cookie);
            }
            self.cookies.push(cookie);
        }
        access
    }

    pub fn get(&mut self, url: &Url, options: &CookieOptions, collection: PartitionCollection) -> (Vec<(CanonicalCookie, AccessResult)>, Vec<(CanonicalCookie, AccessResult)>) {
        if !DEFAULT_COOKIEABLE_SCHEMES.contains(&url.scheme()) {
            return (Vec::new(), Vec::new());
        }
        let current = self.now();
        let Some(host) = url.host_str() else { return (Vec::new(), Vec::new()) };
        let key = get_key(host);
        let mut expired = Vec::new();
        self.cookies.retain(|cookie| {
            if get_key(&cookie.domain) != key {
                return true;
            }
            let selected = if cookie.partition_key.is_some() {
                match &collection {
                    PartitionCollection::Empty => false,
                    PartitionCollection::All => true,
                    PartitionCollection::One(partition) => cookie.partition_key.as_ref() == partition.as_ref(),
                }
            } else {
                true
            };
            if selected && is_expired(cookie, current) {
                expired.push(cookie.clone());
                false
            } else {
                true
            }
        });
        for cookie in expired {
            if let Some(store) = &mut self.store && is_persistent(&cookie) {
                store.delete(&cookie);
            }
        }
        let mut candidates: Vec<CanonicalCookie> = self
            .ordered()
            .into_iter()
            .filter(|cookie| {
                if self.key(cookie) != key {
                    return false;
                }
                if cookie.partition_key.is_some() {
                    match &collection {
                        PartitionCollection::Empty => false,
                        PartitionCollection::All => true,
                        PartitionCollection::One(partition) => cookie.partition_key.as_ref() == partition.as_ref(),
                    }
                } else {
                    true
                }
            })
            .collect();
        candidates.sort_by(compare_cookies);

        let mut results: Vec<(CanonicalCookie, AccessResult)> = Vec::new();
        let mut origin_cookie_names = std::collections::BTreeSet::new();
        for cookie in &candidates {
            let access = include_for_request_url(cookie, url, options, current);
            let mut status_copy = access.status;
            status_copy.remove_exclusion(exclusion::NOT_ON_PATH);
            let exclusion_or_warning = !status_copy.is_include()
                || status_copy.has_warning(warning::SCHEME_MISMATCH)
                || status_copy.has_warning(warning::PORT_MISMATCH);
            if !exclusion_or_warning && !cookie.domain.starts_with('.') {
                origin_cookie_names.insert(cookie.name.clone());
            }
            results.push((cookie.clone(), access));
        }
        let mut included = Vec::new();
        let mut excluded = Vec::new();
        for (mut cookie, mut access) in results {
            let scheme_mismatch = access.status.has_exclusion(exclusion::SCHEME_MISMATCH) || access.status.has_warning(warning::SCHEME_MISMATCH);
            if cookie.domain.starts_with('.') && !scheme_mismatch && origin_cookie_names.contains(&cookie.name) {
                access.status.add_warning(warning::SHADOWING_DOMAIN);
            }
            if !access.status.is_include() {
                if options.return_excluded_cookies {
                    excluded.push((cookie, access));
                }
                continue;
            }
            if options.update_access_time && current.saturating_sub(cookie.last_access.windows_epoch_micros()) >= 60_000_000 {
                cookie.last_access = ChromeTime::from_windows_epoch_micros(current);
                if let Some(existing) = self.cookies.iter_mut().find(|existing| ref_unique_key(existing) == ref_unique_key(&cookie)) {
                    existing.last_access = cookie.last_access;
                    let updated = existing.clone();
                    if let Some(store) = &mut self.store && is_persistent(&updated) {
                        store.update_access(&updated);
                    }
                }
            }
            included.push((cookie, access));
        }
        (included, excluded)
    }

    pub fn line(&self, included: &[(CanonicalCookie, AccessResult)]) -> String {
        let cookies: Vec<&CanonicalCookie> = included.iter().map(|(cookie, _)| cookie).collect();
        build_cookie_line(&cookies)
    }

    pub fn delete(&mut self, name: &str, domain: &str, path: &str, _port: i32, _scheme: i32, value: &str, partition: Option<&PartitionKey>) -> u32 {
        let found = self.cookies.iter().position(|cookie| {
            cookie.name == name
                && cookie.domain == domain
                && cookie.path == path
                && cookie.value == value
                && cookie.partition_key.as_ref() == partition
        });
        match found {
            Some(index) => {
                let removed = self.cookies.remove(index);
                if let Some(store) = &mut self.store && is_persistent(&removed) {
                    store.delete(&removed);
                }
                1
            }
            None => 0,
        }
    }

    pub fn delete_all(&mut self) -> u32 {
        let removed = std::mem::take(&mut self.cookies);
        let count = removed.len() as u32;
        for cookie in removed {
            if let Some(store) = &mut self.store && is_persistent(&cookie) {
                store.delete(&cookie);
            }
        }
        count
    }

    pub(crate) fn delete_matching(&mut self, limit: usize, mut matches: impl FnMut(&CanonicalCookie) -> bool) -> usize {
        let mut removed = 0;
        self.cookies.retain(|cookie| {
            if removed == limit || !matches(cookie) { return true; }
            removed += 1;
            if let Some(store) = &mut self.store && is_persistent(cookie) { store.delete(cookie); }
            false
        });
        removed
    }

    pub fn reopen(&mut self) -> usize {
        let loaded = self.store.as_mut().map(|store| store.reopen()).unwrap_or_default();
        self.cookies = loaded;
        self.cookies.len()
    }
}

fn compare_cookies(a: &CanonicalCookie, b: &CanonicalCookie) -> std::cmp::Ordering {
    let path_length = a.path.len().cmp(&b.path.len()).reverse();
    if path_length != std::cmp::Ordering::Equal {
        return path_length;
    }
    a.creation.windows_epoch_micros().cmp(&b.creation.windows_epoch_micros())
}

pub fn describe_all(cookies: &[CanonicalCookie]) -> String {
    let mut out = String::new();
    for cookie in cookies {
        out.push_str(&describe(cookie));
        out.push('\n');
    }
    out
}

pub fn empty_status() -> InclusionStatus {
    InclusionStatus::default()
}
