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
    pub(crate) stop: crate::endpoint::NavigationStop,
    starting: Weak<smol::channel::Sender<crate::endpoint::RendererCommand>>,
    subscribers: Vec<Weak<SessionSink>>,
}

#[derive(Clone, Debug)]
struct Document {
    renderer: Option<smol::channel::Sender<crate::endpoint::RendererCommand>>,
    loader: String,
    committed_at: f64,
    loaded: bool,
    end: smol::channel::Sender<()>,
    replaced: smol::channel::Receiver<()>,
}

impl Document {
    fn new(loader: String) -> Self {
        let (end, replaced) = smol::channel::bounded(1);
        Self { loader, committed_at: timestamp(), loaded: false, end, replaced, renderer: None }
    }
}

impl Lifecycle {
    pub(crate) fn loader(&self) -> Option<&str> { Some(&self.document.as_ref()?.loader) }

    pub(crate) fn start(&mut self, commands: &Arc<smol::channel::Sender<crate::endpoint::RendererCommand>>) {
        self.starting = Arc::downgrade(commands);
    }

    pub(crate) fn renderer(&self) -> Option<smol::channel::Sender<crate::endpoint::RendererCommand>> {
        self.document.as_ref().and_then(|doc| doc.renderer.clone())
            .or_else(|| self.starting.upgrade().map(|sender| sender.as_ref().clone()))
    }

    pub(crate) fn install(&mut self, loader: &str, renderer: smol::channel::Sender<crate::endpoint::RendererCommand>) -> bool {
        let Some(document) = self.document.as_mut().filter(|doc| doc.loader == loader && doc.renderer.is_none()) else { return false; };
        document.renderer = Some(renderer);
        true
    }

    pub(crate) fn loaded(&mut self, frame: &str, loader: &str, times: [f64; 2]) -> Option<Vec<Arc<SessionSink>>> {
        let document = self.document.as_mut().filter(|doc| doc.loader == loader && doc.renderer.is_some() && !doc.loaded)?;
        document.loaded = true;
        let sinks: Vec<_> = self.subscribers.iter().filter_map(Weak::upgrade).collect();
        for (name, time) in ["DOMContentLoaded", "load"].into_iter().zip(times) {
            let message = event(frame, loader, name, time);
            for sink in &sinks {
                if sink.page_enabled() { sink.push(message.as_bytes()); }
            }
        }
        Some(sinks)
    }

    pub(crate) fn new(loader: Option<String>) -> Self {
        Self { document: loader.map(Document::new), ..Self::default() }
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

    pub(crate) fn replace(&mut self, frame: &str, loader: &str, renderer: Option<smol::channel::Sender<crate::endpoint::RendererCommand>>)
        -> (smol::channel::Receiver<()>, Vec<Arc<SessionSink>>) {
        let mut document = Document::new(loader.to_owned());
        document.renderer = renderer;
        self.starting = Weak::new();
        let replaced = document.replaced.clone();
        let time = document.committed_at;
        if let Some(previous) = self.document.replace(document) { previous.end.close(); }
        if self.subscribers.is_empty() { return (replaced, Vec::new()); }
        self.subscribers.retain(|sink| sink.strong_count() > 0);
        let sinks: Vec<_> = self.subscribers.iter().filter_map(Weak::upgrade).collect();
        let event = event(frame, loader, "init", time);
        for sink in &sinks {
            if sink.page_enabled() { sink.push(event.as_bytes()); }
        }
        (replaced, sinks)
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
