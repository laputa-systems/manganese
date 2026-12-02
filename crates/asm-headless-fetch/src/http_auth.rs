use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use devtools_endpoint::endpoint::AuthenticationScheme;
use net_policy::http_auth::{BasicChallenge, BasicCredentials, DigestChallenge, basic_server_challenge, digest_server_challenge};
use url::{Origin, Url};

const MAX_REALMS: usize = 20;
const MAX_PATHS: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct AuthPreferences {
    pub basic: bool,
    pub digest: bool,
    pub basic_over_http: bool,
}

impl Default for AuthPreferences {
    fn default() -> Self { Self { basic: true, digest: true, basic_over_http: true } }
}

impl AuthPreferences {
    pub(crate) fn allows(self, scheme: AuthenticationScheme, url: &Url) -> bool {
        match scheme {
            AuthenticationScheme::Basic => self.basic && (url.scheme() == "https" || self.basic_over_http),
            AuthenticationScheme::Digest => self.digest,
        }
    }
}

#[derive(Clone)]
pub(crate) enum Challenge {
    Basic(BasicChallenge),
    Digest { challenge: DigestChallenge, count: Cell<u32> },
}

impl Challenge {
    pub(crate) fn offered_by_preference(prefs: AuthPreferences, url: &Url, fields: &[(&[u8], &[u8])]) -> impl Iterator<Item = Self> {
        let headers: Vec<_> = fields.iter().filter_map(|(name, value)| {
            Some((std::str::from_utf8(name).ok()?, std::str::from_utf8(value).ok()?))
        }).collect();
        [digest_server_challenge(401, &headers).map(|challenge| Self::Digest { challenge, count: Cell::default() }),
            basic_server_challenge(401, &headers).map(Self::Basic)].into_iter().flatten()
            .filter(move |challenge| prefs.allows(challenge.scope().1, url))
    }

    pub(crate) fn scope(&self) -> (&str, AuthenticationScheme) {
        match self {
            Self::Basic(challenge) => (&challenge.realm, AuthenticationScheme::Basic),
            Self::Digest { challenge, .. } => (challenge.realm(), AuthenticationScheme::Digest),
        }
    }

    pub(crate) fn refreshes(&self, previous: &Self) -> bool {
        match (self, previous) {
            (Self::Digest { challenge, .. }, Self::Digest { challenge: previous, .. }) => challenge.refreshes(previous),
            _ => false,
        }
    }
}

#[derive(Default)]
pub(crate) struct CredentialCache {
    entries: Vec<Entry>,
}

struct Entry {
    identity: Rc<Identity>,
    directories: Vec<String>,
    last_used: Instant,
}

pub(crate) struct Identity {
    origin: Origin,
    challenge: Challenge,
    credentials: BasicCredentials,
}

impl Identity {
    pub(crate) fn authorization(&self, url: &Url) -> Option<String> {
        if self.origin != url.origin() { return None; }
        match &self.challenge {
            Challenge::Basic(_) => Some(self.credentials.authorization()),
            Challenge::Digest { challenge, count } => {
                let request = http1::request_url::RequestUrl::parse(url.as_str()).ok()?;
                let mut nonce = [0; 8];
                rustls_graviola::default_provider().secure_random.fill(&mut nonce).ok()?;
                let nonce = format!("{:016x}", u64::from_be_bytes(nonce));
                let next = count.get().checked_add(1)?;
                let field = challenge.authorization(&self.credentials, "GET", request.path_for_request(), next, &nonce)?;
                count.set(next);
                Some(field)
            }
        }
    }

    pub(crate) fn matches_scope(&self, challenge: &Challenge) -> bool { self.challenge.scope() == challenge.scope() }
    pub(crate) fn can_renew(&self) -> bool { matches!(self.challenge, Challenge::Digest { .. }) }
}

impl CredentialCache {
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

    pub(crate) fn remember(&mut self, url: &Url, challenge: Challenge, credentials: BasicCredentials) -> Option<(Rc<Identity>, String)> {
        let identity = Rc::new(Identity { origin: url.origin(), challenge, credentials });
        let field = identity.authorization(url)?;
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.identity.origin == identity.origin && entry.identity.matches_scope(&identity.challenge)) {
            entry.identity = Rc::clone(&identity);
            entry.add_path(parent_directory(url));
            entry.last_used = Instant::now();
            return Some((identity, field));
        }
        if self.entries.len() == MAX_REALMS {
            let (oldest, _) = self.entries.iter().enumerate().min_by_key(|(_, entry)| entry.last_used).expect("the cache is full");
            self.entries.remove(oldest);
        }
        self.entries.push(Entry { identity: Rc::clone(&identity), directories: vec![parent_directory(url).to_owned()], last_used: Instant::now() });
        Some((identity, field))
    }

    pub(crate) fn renew(&mut self, used: &Rc<Identity>, url: &Url, replacement: &Challenge) -> Option<(Rc<Identity>, String)> {
        if !replacement.refreshes(&used.challenge) { return None; }
        let entry = self.entries.iter_mut().find(|entry| Rc::ptr_eq(&entry.identity, used))?;
        let identity = Rc::new(Identity { origin: used.origin.clone(), challenge: replacement.clone(), credentials: used.credentials.clone() });
        let field = identity.authorization(url)?;
        entry.identity = Rc::clone(&identity);
        entry.last_used = Instant::now();
        Some((identity, field))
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

    fn remember(cache: &mut CredentialCache, url: &Url, realm: &str, password: &str) -> Rc<Identity> {
        let challenge = Challenge::Basic(BasicChallenge { realm: realm.into() });
        cache.remember(url, challenge, BasicCredentials::new("user", password).unwrap()).unwrap().0
    }

    #[test]
    fn rejecting_an_old_identity_keeps_its_replacement() {
        let mut cache = CredentialCache::default();
        let url = Url::parse("https://example.test/private/entry").unwrap();
        let previous = remember(&mut cache, &url, "account", "old");
        let current = remember(&mut cache, &url, "account", "new");
        cache.forget(&previous);
        assert!(Rc::ptr_eq(&current, &cache.lookup_by_path(&url).unwrap()));
        cache.forget(&current);
        assert!(cache.lookup_by_path(&url).is_none());
    }

    #[test]
    fn protection_spaces_bound_paths_and_realms() {
        let mut cache = CredentialCache::default();
        for path in 0..=MAX_PATHS {
            let url = Url::parse(&format!("https://example.test/{path}/entry")).unwrap();
            remember(&mut cache, &url, "account", "example");
        }
        let old = Url::parse("https://example.test/0/entry").unwrap();
        assert!(cache.lookup_by_path(&old).is_none());
        let home = Url::parse("https://example.test/").unwrap();
        remember(&mut cache, &home, "account", "example");
        assert_eq!(cache.entries[0].directories, ["/"]);
        for realm in 0..MAX_REALMS {
            remember(&mut cache, &home, &format!("realm {realm}"), "example");
        }
        assert_eq!(cache.entries.len(), MAX_REALMS);
    }
}
