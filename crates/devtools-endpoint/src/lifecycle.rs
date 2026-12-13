use std::sync::{Arc, OnceLock, Weak};
use std::time::Instant;

use crate::handler::SessionSink;

/// Seconds on the process monotonic clock shared by Page and Network events.
pub fn timestamp() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Lifecycle {
    document: Option<Document>,
    subscribers: Vec<Weak<SessionSink>>,
}

#[derive(Clone, Debug)]
struct Document {
    renderer: Option<smol::channel::Sender<crate::endpoint::RendererCommand>>,
    loader: String,
    committed_at: f64,
    end: smol::channel::Sender<()>,
    replaced: smol::channel::Receiver<()>,
}

impl Document {
    fn new(loader: String) -> Self {
        let (end, replaced) = smol::channel::bounded(1);
        Self { loader, committed_at: timestamp(), end, replaced, renderer: None }
    }
}

impl Lifecycle {
    pub(crate) fn loader(&self) -> Option<&str> { Some(&self.document.as_ref()?.loader) }

    pub(crate) fn renderer(&self) -> Option<&smol::channel::Sender<crate::endpoint::RendererCommand>> {
        self.document.as_ref()?.renderer.as_ref()
    }

    pub(crate) fn rendered(&mut self, frame: &str, loader: &str,
        renderer: smol::channel::Sender<crate::endpoint::RendererCommand>, times: [f64; 2]) -> bool {
        let Some(document) = self.document.as_mut().filter(|doc| doc.loader == loader && doc.renderer.is_none()) else { return false; };
        document.renderer = Some(renderer);
        for (name, time) in ["DOMContentLoaded", "load"].into_iter().zip(times) {
            let message = event(frame, loader, name, time);
            for sink in self.subscribers.iter().filter_map(Weak::upgrade) {
                if sink.page_enabled() { sink.push(message.as_bytes()); }
            }
        }
        true
    }

    pub(crate) fn new(loader: Option<String>) -> Self {
        Self { document: loader.map(Document::new), subscribers: Vec::new() }
    }

    pub(crate) fn current_document(&self) -> Option<smol::channel::Receiver<()>> {
        Some(self.document.as_ref()?.replaced.clone())
    }

    pub(crate) fn document_lifetime(&self, loader: &str) -> Option<smol::channel::Receiver<()>> {
        let document = self.document.as_ref().filter(|document| document.loader == loader)?;
        Some(document.replaced.clone())
    }

    pub(crate) fn subscribe(&mut self, frame: &str, sink: &Arc<SessionSink>, enabled: bool) {
        let subscriber = Arc::downgrade(sink);
        self.subscribers.retain(|entry| entry.strong_count() > 0 && !entry.ptr_eq(&subscriber));
        if enabled {
            self.subscribers.push(subscriber);
            if let Some(document) = &self.document {
                sink.push(event(frame, &document.loader, "commit", document.committed_at).as_bytes());
            }
        }
    }

    pub(crate) fn replace(&mut self, frame: &str, loader: &str) -> Vec<Arc<SessionSink>> {
        let document = Document::new(loader.to_owned());
        let time = document.committed_at;
        if let Some(previous) = self.document.replace(document) { previous.end.close(); }
        if self.subscribers.is_empty() { return Vec::new(); }
        self.subscribers.retain(|sink| sink.strong_count() > 0);
        let sinks: Vec<_> = self.subscribers.iter().filter_map(Weak::upgrade).collect();
        let event = event(frame, loader, "init", time);
        for sink in &sinks {
            if sink.page_enabled() { sink.push(event.as_bytes()); }
        }
        sinks
    }
}

fn event(frame: &str, loader: &str, name: &str, timestamp: f64) -> String {
    let mut json = String::from(r#"{"method":"Page.lifecycleEvent","params":{"frameId":"#);
    crate::json::protocol_string(frame, &mut json);
    json.push_str(r#","loaderId":"#);
    crate::json::protocol_string(loader, &mut json);
    json.push_str(&format!(r#","name":"{name}","timestamp":{timestamp}}}}}"#));
    json
}
