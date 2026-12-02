use std::sync::{Arc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

use smol::channel::{Receiver, Sender};

use crate::handler::SessionSink;
use crate::json::{Json, pretty};

#[derive(Default)]
pub(crate) struct FetchSession {
    enabled: bool,
    pending: Option<PendingRequest>,
}

struct PendingRequest {
    id: String,
    resume: Sender<()>,
}

impl FetchSession {
    pub(crate) fn enable(&mut self) { self.enabled = true; }

    pub(crate) fn disable(&mut self) {
        self.enabled = false;
        self.pending.take();
    }

    pub(crate) fn resume(&mut self, id: &str) -> bool {
        let Some(request) = self.take(id) else { return false; };
        request.resume.try_send(()).is_ok()
    }

    fn take(&mut self, id: &str) -> Option<PendingRequest> {
        if self.pending.as_ref().is_some_and(|pending| pending.id == id) { self.pending.take() }
        else { None }
    }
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

pub(crate) struct PausedRequest {
    sink: Weak<SessionSink>,
    id: String,
    continuation: Receiver<()>,
}

impl PausedRequest {
    pub(crate) fn begin(sink: &Arc<SessionSink>, identities: &AtomicU64, document: &DocumentRequest<'_>) -> Option<Self> {
        let paused = {
            let mut state = sink.fetch.lock().expect("fetch session state is not poisoned");
            if !state.enabled || state.pending.is_some() || !sink.is_active() { return None; }
            let sequence = identities.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1)).ok()?;
            let id = format!("interception-job-{sequence}.0");
            let (resume, continuation) = smol::channel::bounded(1);
            state.pending = Some(PendingRequest { id: id.clone(), resume });
            Self { sink: Arc::downgrade(sink), id, continuation }
        };
        let network = sink.network.lock().expect("network state is not poisoned").is_some();
        let event = paused.event(document, network);
        sink.push(event.as_bytes()).then_some(paused)
    }

    fn event(&self, document: &DocumentRequest<'_>, network: bool) -> String {
        let headers = document.headers.iter().filter(|(name, _)| !name.eq_ignore_ascii_case(b"cookie"))
            .map(|(name, value)| (String::from_utf8_lossy(name).into_owned(), Json::str(String::from_utf8_lossy(value))))
            .collect();
        let request = Json::dict([("url", Json::str(document.url)), ("method", Json::str("GET")),
            ("headers", Json::Dict(headers)), ("initialPriority", Json::str("VeryHigh")),
            ("referrerPolicy", Json::str("strict-origin-when-cross-origin"))]);
        let mut params = [
            ("requestId".to_owned(), Json::str(&self.id)), ("request".to_owned(), request),
            ("frameId".to_owned(), Json::str(document.frame)), ("resourceType".to_owned(), Json::str("Document")),
        ].into_iter().collect::<std::collections::BTreeMap<_, _>>();
        if network { params.insert("networkId".into(), Json::str(document.loader)); }
        pretty(&Json::dict([("method", Json::str("Fetch.requestPaused")), ("params", Json::Dict(params))]))
    }

    pub(crate) async fn wait(self) { let _ = self.continuation.recv().await; }
}

impl Drop for PausedRequest {
    fn drop(&mut self) {
        if let Some(sink) = self.sink.upgrade() {
            sink.fetch.lock().expect("fetch session state is not poisoned").take(&self.id);
        }
    }
}
