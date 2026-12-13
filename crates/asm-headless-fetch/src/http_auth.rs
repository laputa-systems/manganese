use std::cell::{Cell, RefCell};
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

    fn credentials_for_realm(&self, url: &Url, challenge: &Challenge) -> Option<BasicCredentials> {
        let origin = url.origin();
        self.entries.iter().find(|entry| entry.identity.origin == origin && entry.identity.matches_scope(challenge))
            .map(|entry| entry.identity.credentials.clone())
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

/// What one request does about a server challenge.
pub(crate) enum ChallengeAnswer {
    /// The response stands: nothing it offers is allowed here.
    Deliver,
    /// Send the request again with this `Authorization` value.
    Retry(String),
    /// No stored identity applies, so the caller decides.
    Ask(Challenge),
}

enum Sent {
    /// Sent with the first request because its directory is in a protection space.
    Preemptively(Rc<Identity>),
    Challenged(Rc<Identity>),
}

/// The identities one request sends, in the order Chromium's `HttpAuthController` tries them.
///
/// A rejected identity leaves the cache before the next choice, so retries without a
/// new answer from the caller end.
pub(crate) struct RequestAuthentication {
    cache: Rc<RefCell<CredentialCache>>,
    url: Url,
    named_user: bool,
    url_credentials: Option<BasicCredentials>,
    sent: Option<Sent>,
    renewed: bool,
}

impl RequestAuthentication {
    pub(crate) fn new(cache: Rc<RefCell<CredentialCache>>, mut url: Url) -> Self {
        let named_user = !url.username().is_empty();
        let decode = |part: &str| percent_encoding::percent_decode_str(part).decode_utf8_lossy().into_owned();
        let url_credentials = named_user.then(|| BasicCredentials::new(&decode(url.username()), &decode(url.password().unwrap_or_default()))).flatten();
        if named_user || url.password().is_some() {
            url.set_username("").expect("a URL with credentials accepts an empty user");
            url.set_password(None).expect("a URL with credentials accepts no password");
        }
        Self { cache, url, named_user, url_credentials, sent: None, renewed: false }
    }

    /// The request URL without its credentials.
    pub(crate) fn url(&self) -> &Url { &self.url }

    /// The `Authorization` value to send before any challenge. A URL that names a user waits to be challenged.
    pub(crate) fn preemptive(&mut self) -> Option<String> {
        if self.named_user { return None; }
        let identity = self.cache.borrow_mut().lookup_by_path(&self.url)?;
        let field = identity.authorization(&self.url)?;
        self.sent = Some(Sent::Preemptively(identity));
        Some(field)
    }

    pub(crate) fn may_renew(&self) -> bool {
        !self.renewed && matches!(&self.sent, Some(Sent::Preemptively(identity) | Sent::Challenged(identity)) if identity.can_renew())
    }

    pub(crate) fn challenged(&mut self, preferences: AuthPreferences, fields: &[(&[u8], &[u8])]) -> ChallengeAnswer {
        let mut offered = Challenge::offered_by_preference(preferences, &self.url, fields).collect::<Vec<_>>().into_iter();
        let Some(challenge) = offered.next() else { return ChallengeAnswer::Deliver; };
        if let Some(sent) = self.sent.take() {
            let (identity, preemptive) = match sent {
                Sent::Preemptively(identity) => (identity, true),
                Sent::Challenged(identity) => (identity, false),
            };
            let renewal = (!self.renewed).then(|| self.cache.borrow_mut().renew(&identity, &self.url, &challenge)).flatten();
            if let Some((replacement, field)) = renewal {
                self.renewed = true;
                self.sent = Some(Sent::Challenged(replacement));
                return ChallengeAnswer::Retry(field);
            }
            if !preemptive || identity.matches_scope(&challenge) || offered.any(|other| identity.matches_scope(&other)) {
                self.cache.borrow_mut().forget(&identity);
            }
        }
        if let Some(credentials) = self.url_credentials.take()
            && let Some(field) = self.answer(challenge.clone(), credentials) {
            return ChallengeAnswer::Retry(field);
        }
        let cached = self.cache.borrow().credentials_for_realm(&self.url, &challenge);
        if let Some(credentials) = cached
            && let Some(field) = self.answer(challenge.clone(), credentials) {
            return ChallengeAnswer::Retry(field);
        }
        ChallengeAnswer::Ask(challenge)
    }

    /// Stores the credentials for the challenge's protection space and returns the value to send.
    pub(crate) fn answer(&mut self, challenge: Challenge, credentials: BasicCredentials) -> Option<String> {
        let (identity, field) = self.cache.borrow_mut().remember(&self.url, challenge, credentials)?;
        self.sent = Some(Sent::Challenged(identity));
        Some(field)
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
    fn a_server_alternating_realms_cannot_keep_a_request_retrying() {
        let cache = Rc::new(RefCell::new(CredentialCache::default()));
        let url = Url::parse("https://example.test/private/entry").unwrap();
        remember(&mut cache.borrow_mut(), &url, "first", "one");
        remember(&mut cache.borrow_mut(), &url, "second", "two");
        let mut request = RequestAuthentication::new(Rc::clone(&cache), url);
        assert!(request.preemptive().is_some());
        let mut retries = 0;
        for realm in ["second", "first"].into_iter().cycle() {
            let challenge = format!("Basic realm={realm}");
            match request.challenged(AuthPreferences::default(), &[(b"WWW-Authenticate", challenge.as_bytes())]) {
                ChallengeAnswer::Retry(_) => retries += 1,
                ChallengeAnswer::Ask(_) => break,
                ChallengeAnswer::Deliver => panic!("Basic is allowed"),
            }
            assert!(retries <= 2, "rejected identities were reused");
        }
        assert_eq!(retries, 2);
        assert!(cache.borrow().entries.is_empty());
    }

    #[test]
    fn url_credentials_answer_one_challenge_and_are_never_sent_first() {
        let cache = Rc::new(RefCell::new(CredentialCache::default()));
        let plain = Url::parse("https://example.test/private/entry").unwrap();
        remember(&mut cache.borrow_mut(), &plain, "account", "cached");
        let url = Url::parse("https://us%C3%A9r:p%40ss@example.test/private/entry").unwrap();
        let mut request = RequestAuthentication::new(Rc::clone(&cache), url);
        assert_eq!(request.url(), &plain);
        assert_eq!(request.preemptive(), None);
        let challenge = [(b"WWW-Authenticate".as_slice(), b"Basic realm=account".as_slice())];
        let ChallengeAnswer::Retry(field) = request.challenged(AuthPreferences::default(), &challenge) else { panic!("the URL names a user") };
        assert_eq!(field, BasicCredentials::new("usér", "p@ss").unwrap().authorization());
        assert!(matches!(request.challenged(AuthPreferences::default(), &challenge), ChallengeAnswer::Ask(_)));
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
