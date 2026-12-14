use std::sync::{Arc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

use smol::channel::{Receiver, Sender};

use crate::handler::SessionSink;
use crate::json::{Json, pretty};

#[derive(Default)]
pub(crate) struct FetchSession {
    settings: Option<Arc<FetchSettings>>,
    pending: Option<PendingRequest>,
}

pub(crate) struct FetchSettings {
    pub(crate) handle_auth: bool,
    pub(crate) documents: Vec<String>,
}

struct PendingRequest {
    id: String,
    phase: InterceptionPhase,
}

enum InterceptionPhase {
    BeforeRequest(Sender<RequestDecision>),
    Authentication(Sender<AuthenticationResponse>),
}

impl FetchSession {
    pub(crate) fn enable(&mut self, settings: FetchSettings) {
        self.settings = Some(Arc::new(settings));
    }

    pub(crate) fn disable(&mut self) {
        self.settings.take();
        self.pending.take();
    }

    pub(crate) fn resume(&mut self, id: &str, decision: RequestDecision) -> Result<(), ResolutionError> {
        let pending = self.pending.take_if(|request| request.id == id && matches!(request.phase, InterceptionPhase::BeforeRequest(_)));
        let Some(PendingRequest { phase: InterceptionPhase::BeforeRequest(resume), .. }) = pending else {
            return Err(self.mismatch(id, ResolutionError::AuthResponseRequired));
        };
        resume.try_send(decision).map_err(|_| ResolutionError::UnknownInterception)
    }

    pub(crate) fn respond_to_auth(&mut self, id: &str, response: AuthenticationResponse) -> Result<(), ResolutionError> {
        let pending = self.pending.take_if(|request| request.id == id && matches!(request.phase, InterceptionPhase::Authentication(_)));
        let Some(PendingRequest { phase: InterceptionPhase::Authentication(resume), .. }) = pending else {
            return Err(self.mismatch(id, ResolutionError::AuthResponseNotExpected));
        };
        resume.try_send(response).map_err(|_| ResolutionError::UnknownInterception)
    }

    fn mismatch(&self, id: &str, wrong_phase: ResolutionError) -> ResolutionError {
        if self.pending.as_ref().is_some_and(|request| request.id == id) { wrong_phase } else { ResolutionError::UnknownInterception }
    }
}

/// Why a command could not resolve an interception.
#[derive(Clone, Copy)]
pub(crate) enum ResolutionError {
    UnknownInterception,
    /// The request is paused at a challenge.
    AuthResponseRequired,
    /// The request is paused before it is sent.
    AuthResponseNotExpected,
}

impl ResolutionError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::UnknownInterception => "Invalid InterceptionId.",
            Self::AuthResponseRequired => "authChallengeResponse required.",
            Self::AuthResponseNotExpected => "authChallengeResponse not expected.",
        }
    }
}

pub(crate) enum RequestDecision {
    Continue,
    Fulfill(FulfilledDocument),
    Fail(i32),
}

/// A debugger-supplied response to a paused document request.
pub struct FulfilledDocument {
    pub status: u16,
    pub phrase: String,
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    pub body: Vec<u8>,
}

/// The outcome of the debugger's request-stage pause.
pub enum DocumentDecision {
    Continue(Option<DocumentInterception>),
    Fulfill(FulfilledDocument),
    Fail(i32),
}

/// The request fields exposed by the Fetch domain for a document navigation.
pub struct DocumentRequest<'a> {
    /// The target frame that will receive the response.
    pub frame: &'a str,
    /// The identifier reported by the Network domain for this navigation.
    pub loader: &'a str,
    /// The requested address.
    pub url: &'a str,
    /// The caller-visible request fields.
    pub headers: &'a [(&'a [u8], &'a [u8])],
}

/// A debugger's answer to a server authentication challenge.
pub enum AuthenticationResponse {
    Default,
    Cancel,
    Credentials { username: String, password: String },
}

/// Server authentication schemes supported by the document interception handler.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AuthenticationScheme {
    Basic,
    Digest,
}

impl AuthenticationScheme {
    fn name(self) -> &'static str {
        match self { Self::Basic => "basic", Self::Digest => "digest" }
    }
}

/// The debugger session authorized to answer this document request's challenge.
pub struct DocumentInterception {
    sink: Weak<SessionSink>,
    settings: Weak<FetchSettings>,
    id: String,
    frame: String,
    request: Json,
}

pub(crate) struct PausedRequest {
    interception: DocumentInterception,
    continuation: Receiver<RequestDecision>,
    _pending: PendingPause,
}

struct PendingPause {
    sink: Weak<SessionSink>,
    id: String,
}

impl PausedRequest {
    pub(crate) fn begin(sink: &Arc<SessionSink>, identities: &AtomicU64, document: &DocumentRequest<'_>) -> Option<Self> {
        let (id, settings, continuation) = {
            let mut state = sink.fetch.lock().expect("fetch session state is not poisoned");
            if state.pending.is_some() || !sink.is_active() { return None; }
            let settings = state.settings.as_ref()?;
            if !settings.documents.iter().any(|pattern| matches_url(pattern.as_bytes(), document.url.as_bytes())) { return None; }
            let settings = Arc::downgrade(settings);
            let sequence = identities.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1)).ok()?;
            let id = format!("interception-job-{sequence}.0");
            let (resume, continuation) = smol::channel::bounded(1);
            state.pending = Some(PendingRequest { id: id.clone(), phase: InterceptionPhase::BeforeRequest(resume) });
            (id, settings, continuation)
        };
        let headers = document.headers.iter().filter(|(name, _)| !name.eq_ignore_ascii_case(b"cookie"))
            .map(|(name, value)| (String::from_utf8_lossy(name).into_owned(), Json::str(String::from_utf8_lossy(value))))
            .collect();
        let request = Json::dict([("url", Json::str(document.url)), ("method", Json::str("GET")),
            ("headers", Json::Dict(headers)), ("initialPriority", Json::str("VeryHigh")),
            ("referrerPolicy", Json::str("strict-origin-when-cross-origin"))]);
        let interception = DocumentInterception { sink: Arc::downgrade(sink), settings, id: id.clone(), frame: document.frame.into(), request };
        let paused = Self { interception, continuation, _pending: PendingPause { sink: Arc::downgrade(sink), id } };
        let mut params = paused.interception.event_params();
        if sink.network.lock().expect("network state is not poisoned").is_some() { params.insert("networkId".into(), Json::str(document.loader)); }
        let event = event("Fetch.requestPaused", params);
        paused._pending.publish(sink, &event).then_some(paused)
    }

    pub(crate) async fn wait(self) -> DocumentDecision {
        match self.continuation.recv().await {
            Ok(RequestDecision::Fulfill(response)) => DocumentDecision::Fulfill(response),
            Ok(RequestDecision::Fail(code)) => DocumentDecision::Fail(code),
            Ok(RequestDecision::Continue) if self.interception.settings.upgrade().is_some_and(|settings| settings.handle_auth) =>
                DocumentDecision::Continue(Some(self.interception)),
            Ok(RequestDecision::Continue) | Err(_) => DocumentDecision::Continue(None),
        }
    }
}

/// Chromium's `base::MatchPattern`: `*` matches any run, `?` matches at most one character
/// and a backslash makes the next character literal.
fn matches_url(mut pattern: &[u8], mut url: &[u8]) -> bool {
    loop {
        let wildcards = pattern.iter().take_while(|byte| matches!(byte, b'*' | b'?')).count();
        let (skipped, rest) = pattern.split_at(wildcards);
        let reach = if skipped.contains(&b'*') { url.len() } else { skipped.len().min(url.len()) };
        let Some((next_pattern, next_url)) = (0..=reach).find_map(|skip| match_literal(rest, &url[skip..])) else { return false; };
        if next_pattern.is_empty() { return true; }
        (pattern, url) = (next_pattern, next_url);
    }
}

/// Matches up to the next wildcard. A pattern without one must consume the whole URL.
fn match_literal<'p, 'u>(mut pattern: &'p [u8], mut url: &'u [u8]) -> Option<(&'p [u8], &'u [u8])> {
    loop {
        let expected = match pattern {
            [] => return url.is_empty().then_some((pattern, url)),
            [b'*' | b'?', ..] => return Some((pattern, url)),
            [b'\\', escaped, rest @ ..] => { pattern = rest; *escaped }
            [b'\\'] => { pattern = &[]; continue; }
            [literal, rest @ ..] => { pattern = rest; *literal }
        };
        let (&byte, rest) = url.split_first()?;
        if byte != expected { return None; }
        url = rest;
    }
}

impl DocumentInterception {
    /// Pauses at a server challenge until the same debugger answers or releases it.
    pub async fn authenticate(&self, origin: &str, realm: &str, scheme: AuthenticationScheme) -> AuthenticationResponse {
        let Some((continuation, _pending)) = self.authentication_pause(origin, realm, scheme) else { return AuthenticationResponse::Default; };
        continuation.recv().await.unwrap_or(AuthenticationResponse::Default)
    }

    fn authentication_pause(&self, origin: &str, realm: &str, scheme: AuthenticationScheme) -> Option<(Receiver<AuthenticationResponse>, PendingPause)> {
        let sink = self.sink.upgrade()?;
        let (resume, continuation) = smol::channel::bounded(1);
        {
            let mut state = sink.fetch.lock().expect("fetch session state is not poisoned");
            let settings = state.settings.as_ref()?;
            if !Weak::ptr_eq(&self.settings, &Arc::downgrade(settings)) || state.pending.is_some() || !sink.is_active() { return None; }
            state.pending = Some(PendingRequest { id: self.id.clone(), phase: InterceptionPhase::Authentication(resume) });
        }
        let pending = PendingPause { sink: self.sink.clone(), id: self.id.clone() };
        let mut params = self.event_params();
        params.insert("authChallenge".into(), Json::dict([("source", Json::str("Server")), ("origin", Json::str(origin)),
            ("scheme", Json::str(scheme.name())), ("realm", Json::str(realm))]));
        if !pending.publish(&sink, &event("Fetch.authRequired", params)) { return None; }
        Some((continuation, pending))
    }

    fn event_params(&self) -> std::collections::BTreeMap<String, Json> {
        [
            ("requestId".to_owned(), Json::str(&self.id)), ("request".to_owned(), self.request.clone()),
            ("frameId".to_owned(), Json::str(&self.frame)), ("resourceType".to_owned(), Json::str("Document")),
        ].into_iter().collect()
    }
}

fn event(method: &str, params: std::collections::BTreeMap<String, Json>) -> String {
    pretty(&Json::dict([("method", Json::str(method)), ("params", Json::Dict(params))]))
}

impl PendingPause {
    fn publish(&self, sink: &SessionSink, event: &str) -> bool {
        let state = sink.fetch.lock().expect("fetch session state is not poisoned");
        state.pending.as_ref().is_some_and(|pending| pending.id == self.id) && sink.push(event.as_bytes())
    }
}

impl Drop for PendingPause {
    fn drop(&mut self) {
        if let Some(sink) = self.sink.upgrade() {
            sink.fetch.lock().expect("fetch session state is not poisoned").pending.take_if(|request| request.id == self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::matches_url;

    #[test]
    fn url_patterns_follow_chromium_wildcards() {
        for (pattern, url, matched) in [
            ("*", "https://a.test/", true),
            ("https://a.test/q?x", "https://a.test/qx", true),
            ("https://a.test/q?x", "https://a.test/qax", true),
            ("https://a.test/q?x", "https://a.test/qaax", false),
            ("https://a.test/q??x", "https://a.test/qaax", true),
            ("https://a.test/p?", "https://a.test/p", true),
            ("https://a.test/p?", "https://a.test/pab", false),
            (r"https://a.test/l\?v=*", "https://a.test/l?v=1", true),
            (r"https://a.test/l\?v=*", "https://a.test/lxv=1", false),
            (r"*\*", "https://a.test/*", true),
            ("*/tail*", "https://a.test/a/tail", true),
            ("*/tail*", "https://a.test/a/tai", false),
            ("*ab*ab", "https://a.test/abab", true),
            ("https://a.test", "https://a.test/", false),
            ("", "https://a.test/", false),
        ] {
            assert_eq!(matches_url(pattern.as_bytes(), url.as_bytes()), matched, "{pattern} against {url}");
        }
    }
}
