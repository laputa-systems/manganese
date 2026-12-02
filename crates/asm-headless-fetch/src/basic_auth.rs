use std::rc::Rc;
use std::time::Instant;

use net_policy::http_auth::{BasicChallenge, BasicCredentials, basic_server_challenge};
use url::{Origin, Url};

const MAX_REALMS: usize = 20;
const MAX_PATHS: usize = 10;

pub(crate) struct BasicRetry {
    pub(crate) realm: String,
    pub(crate) credentials: BasicCredentials,
}

pub(crate) fn basic_challenge<'a>(status: i32, fields: impl Iterator<Item = (&'a [u8], &'a [u8])>) -> Option<BasicChallenge> {
    if status != 401 { return None; }
    let headers: Vec<_> = fields.filter_map(|(name, value)| {
        Some((std::str::from_utf8(name).ok()?, std::str::from_utf8(value).ok()?))
    }).collect();
    basic_server_challenge(401, &headers)
}

#[derive(Default)]
pub(crate) struct BasicAuthCache {
    entries: Vec<Entry>,
}

struct Entry {
    identity: Rc<Identity>,
    directories: Vec<String>,
    last_used: Instant,
}

pub(crate) struct Identity {
    origin: Origin,
    realm: String,
    credentials: BasicCredentials,
}

impl Identity {
    pub(crate) fn authorization(&self) -> String { self.credentials.authorization() }

    pub(crate) fn matches_realm(&self, realm: &str) -> bool { self.realm == realm }
}

impl BasicAuthCache {
    pub(crate) fn lookup_by_path(&mut self, url: &Url) -> Option<Rc<Identity>> {
        let origin = url.origin();
        let directory = parent_directory(url);
        let mut best = None;
        for (index, entry) in self.entries.iter_mut().enumerate() {
            if entry.identity.origin == origin && let Some(length) = entry.enclosing_directory(directory)
                && best.is_none_or(|(_, best_length)| length > best_length) {
                best = Some((index, length));
            }
        }
        let entry = &mut self.entries[best?.0];
        entry.last_used = Instant::now();
        Some(Rc::clone(&entry.identity))
    }

    pub(crate) fn remember(&mut self, url: &Url, retry: BasicRetry) -> Rc<Identity> {
        let identity = Rc::new(Identity { origin: url.origin(), realm: retry.realm, credentials: retry.credentials });
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.identity.origin == identity.origin && entry.identity.realm == identity.realm) {
            entry.identity = Rc::clone(&identity);
            entry.add_path(parent_directory(url));
            entry.last_used = Instant::now();
            return identity;
        }
        if self.entries.len() == MAX_REALMS {
            let (oldest, _) = self.entries.iter().enumerate().min_by_key(|(_, entry)| entry.last_used).expect("the cache is full");
            self.entries.remove(oldest);
        }
        self.entries.push(Entry { identity: Rc::clone(&identity), directories: vec![parent_directory(url).to_owned()], last_used: Instant::now() });
        identity
    }

    pub(crate) fn forget(&mut self, rejected: &Rc<Identity>) {
        self.entries.retain(|entry| !Rc::ptr_eq(&entry.identity, rejected));
    }
}

impl Entry {
    fn enclosing_directory(&mut self, directory: &str) -> Option<usize> {
        let position = self.directories.iter().position(|scope| directory.starts_with(scope))?;
        let length = self.directories[position].len();
        if position != 0 { self.directories.swap(position, position - 1); }
        Some(length)
    }

    fn add_path(&mut self, directory: &str) {
        if self.enclosing_directory(directory).is_some() { return; }
        self.directories.retain(|known| !known.starts_with(directory));
        if self.directories.len() == MAX_PATHS { self.directories.pop(); }
        self.directories.insert(0, directory.to_owned());
    }
}

fn parent_directory(url: &Url) -> &str {
    let path = url.path();
    let length = path.rfind('/').expect("HTTP request paths are absolute") + 1;
    &path[..length]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials(realm: &str, password: &str) -> BasicRetry {
        BasicRetry { realm: realm.into(), credentials: BasicCredentials::new("user", password).unwrap() }
    }

    #[test]
    fn rejecting_an_old_identity_keeps_its_replacement() {
        let mut cache = BasicAuthCache::default();
        let url = Url::parse("https://example.test/private/entry").unwrap();
        let previous = cache.remember(&url, credentials("account", "old"));
        let current = cache.remember(&url, credentials("account", "new"));
        cache.forget(&previous);
        assert!(Rc::ptr_eq(&current, &cache.lookup_by_path(&url).unwrap()));
        cache.forget(&current);
        assert!(cache.lookup_by_path(&url).is_none());
    }

    #[test]
    fn protection_spaces_bound_paths_and_realms() {
        let mut cache = BasicAuthCache::default();
        for path in 0..=MAX_PATHS {
            let url = Url::parse(&format!("https://example.test/{path}/entry")).unwrap();
            cache.remember(&url, credentials("account", "example"));
        }
        let old = Url::parse("https://example.test/0/entry").unwrap();
        assert!(cache.lookup_by_path(&old).is_none());
        let home = Url::parse("https://example.test/").unwrap();
        cache.remember(&home, credentials("account", "example"));
        assert_eq!(cache.entries[0].directories, ["/"]);
        for realm in 0..MAX_REALMS {
            cache.remember(&home, credentials(&format!("realm {realm}"), "example"));
        }
        assert_eq!(cache.entries.len(), MAX_REALMS);
    }
}
