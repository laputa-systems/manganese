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
    document: Option<(String, f64)>,
    subscribers: Vec<Weak<SessionSink>>,
}

impl Lifecycle {
    pub(crate) fn new(loader: Option<String>) -> Self {
        Self { document: loader.map(|id| (id, timestamp())), subscribers: Vec::new() }
    }

    pub(crate) fn subscribe(&mut self, frame: &str, sink: &Arc<SessionSink>, enabled: bool) {
        let subscriber = Arc::downgrade(sink);
        self.subscribers.retain(|entry| entry.strong_count() > 0 && !entry.ptr_eq(&subscriber));
        if enabled {
            self.subscribers.push(subscriber);
            if let Some((loader, time)) = &self.document {
                sink.push(event(frame, loader, "commit", *time).as_bytes());
            }
        }
    }

    pub(crate) fn replace(&mut self, frame: &str, loader: &str) -> Vec<Arc<SessionSink>> {
        let time = timestamp();
        self.document = Some((loader.to_owned(), time));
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
