use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Weak};

use base64::Engine as _;

const DEFAULT_RESOURCE_LIMIT: usize = 20_000_000;
const DEFAULT_TOTAL_LIMIT: usize = 200_000_000;
pub(crate) const UNKNOWN: &str = "No resource with given identifier found";
const UNAVAILABLE: &str = "No data found for resource with given identifier";
const EVICTED: &str = "Request content was evicted from inspector cache";
pub(crate) const STREAM_UNKNOWN: &str = "Request with the provided ID does not exists";
pub(crate) const STREAM_FINISHED: &str = "Request with the provided ID has already finished loading";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum StreamStatus { Loading, Finished, Failed }

#[derive(Debug)]
pub(crate) struct StreamProgress {
    pub(crate) bytes: Option<Vec<u8>>,
    pub(crate) status: StreamStatus,
}

impl StreamProgress {
    pub(crate) fn new() -> Self { Self { bytes: Some(Vec::new()), status: StreamStatus::Loading } }
    pub(crate) fn receive(&mut self, bytes: &[u8]) {
        if let Some(buffer) = &mut self.bytes {
            if bytes.len() > DEFAULT_RESOURCE_LIMIT.saturating_sub(buffer.len()) { self.bytes = None; }
            else { buffer.extend_from_slice(bytes); }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamKind { Document, Parser, Live }

struct StreamSession {
    kind: StreamKind,
    id: String,
    loader: String,
    progress: Arc<Mutex<StreamProgress>>,
    active: bool,
    evicted: bool,
}

struct Retained {
    id: String,
    loader: String,
    size: usize,
    body: Stored,
}

enum Stored { Complete(Arc<Body>), Evicted, FailedBeforeData }

pub(crate) enum ReadStream {
    Live(Arc<Mutex<StreamProgress>>),
    FailedBeforeData,
}

pub(crate) struct NetworkSession {
    limit: usize,
    total: usize,
    streams: Vec<StreamSession>,
    completed: VecDeque<Retained>,
    pending_commit: Weak<Mutex<StreamProgress>>,
}

const MAX_RETAINED_REQUESTS: usize = 4096;

impl NetworkSession {
    pub(crate) fn new(resource: Option<i32>, total: Option<i32>) -> Self {
        let (limit, total) = limits(resource, total);
        Self { limit, total, streams: Vec::new(), completed: VecDeque::new(), pending_commit: Weak::new() }
    }

    pub(crate) fn start(&mut self, kind: StreamKind, id: &str, loader: &str, progress: Arc<Mutex<StreamProgress>>) {
        let limit = match kind {
            StreamKind::Document => {
                self.pending_commit = Arc::downgrade(&progress);
                1
            }
            StreamKind::Parser => 1,
            StreamKind::Live => crate::endpoint::MAX_ACTIVE_SUBRESOURCES,
        };
        self.streams.retain(|stream| stream.id != id);
        let mut matching = self.streams.iter().enumerate().filter(|(_, stream)| stream.kind == kind);
        if let Some((first, _)) = matching.next() && matching.count() + 1 >= limit {
            self.streams.remove(first);
        }
        self.completed.retain(|entry| entry.id != id);
        self.streams.push(StreamSession {
            kind, id: id.to_owned(), loader: loader.to_owned(), progress, active: false, evicted: false,
        });
    }

    pub(crate) fn stream_progress(&self, id: &str) -> Result<ReadStream, &'static str> {
        if let Some(stream) = self.streams.iter().find(|stream| stream.id == id) {
            return Ok(ReadStream::Live(Arc::clone(&stream.progress)));
        }
        match self.completed.iter().rev().find(|entry| entry.id == id) {
            Some(Retained { body: Stored::FailedBeforeData, .. }) => Ok(ReadStream::FailedBeforeData),
            Some(_) => Err(STREAM_FINISHED),
            None => Err(STREAM_UNKNOWN),
        }
    }

    pub(crate) fn stream(&mut self, id: &str, progress: &Arc<Mutex<StreamProgress>>, data: &StreamProgress) -> Result<String, &'static str> {
        let stream = self.streams.iter_mut().find(|stream| stream.id == id && Arc::ptr_eq(&stream.progress, progress))
            .ok_or(STREAM_UNKNOWN)?;
        if data.status == StreamStatus::Finished { return Err(STREAM_FINISHED); }
        if data.bytes.as_ref().is_none_or(|bytes| bytes.len() > self.limit) { stream.evicted = true; }
        let bytes = data.bytes.as_ref().filter(|_| !stream.evicted).ok_or(EVICTED)?;
        stream.active = true;
        Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    pub(crate) fn receive(&mut self, id: &str, progress: &Arc<Mutex<StreamProgress>>, data: &StreamProgress) -> Option<bool> {
        let stream = self.streams.iter_mut().find(|stream| stream.id == id && Arc::ptr_eq(&stream.progress, progress))?;
        if data.bytes.as_ref().is_none_or(|bytes| bytes.len() > self.limit) { stream.evicted = true; }
        Some(stream.active)
    }

    pub(crate) fn configure(&mut self, resource: Option<i32>, total: Option<i32>) {
        (self.limit, self.total) = limits(resource, total);
        self.trim();
    }

    fn trim(&mut self) {
        let mut available = self.total;
        for entry in self.completed.iter_mut().rev() {
            if entry.size <= self.limit {
                if entry.size <= available {
                    available -= entry.size;
                    continue;
                }
                available = 0;
            }
            entry.body = Stored::Evicted;
            entry.size = 0;
        }
    }

    pub(crate) fn commit(&mut self, request: &str, progress: &Arc<Mutex<StreamProgress>>) {
        if self.pending_commit.ptr_eq(&Arc::downgrade(progress)) {
            self.pending_commit = Weak::new();
            self.streams.retain(|stream| stream.loader == request);
            self.completed.retain(|entry| entry.loader == request);
        }
    }

    pub(crate) fn commit_local(&mut self) {
        self.pending_commit = Weak::new();
        self.streams.clear();
        self.completed.clear();
    }

    pub(crate) fn discard(&mut self, id: &str, progress: &Arc<Mutex<StreamProgress>>) {
        if self.pending_commit.ptr_eq(&Arc::downgrade(progress)) { self.pending_commit = Weak::new(); }
        self.streams.retain(|stream| stream.id != id || !Arc::ptr_eq(&stream.progress, progress));
    }

    pub(crate) fn finish(&mut self, id: &str, progress: &Arc<Mutex<StreamProgress>>,
        bytes: &[u8], make_body: impl FnOnce() -> Arc<Body>) {
        let limit = self.limit;
        self.retain(id, progress, |stream| {
            if stream.evicted || bytes.len() > limit { Stored::Evicted } else { Stored::Complete(make_body()) }
        });
    }

    pub(crate) fn fail_before_data(&mut self, id: &str, progress: &Arc<Mutex<StreamProgress>>) {
        if self.streams.iter().any(|stream| stream.id == id && stream.kind != StreamKind::Document) {
            self.retain(id, progress, |_| Stored::FailedBeforeData);
        }
    }

    fn retain(&mut self, id: &str, progress: &Arc<Mutex<StreamProgress>>, store: impl FnOnce(&StreamSession) -> Stored) {
        let Some(index) = self.streams.iter().position(|s| s.id == id && Arc::ptr_eq(&s.progress, progress)) else { return; };
        let stream = self.streams.remove(index);
        let body = store(&stream);
        let size = match &body {
            Stored::Complete(body) => body.storage_size(),
            Stored::Evicted | Stored::FailedBeforeData => 0,
        };
        if self.completed.len() == MAX_RETAINED_REQUESTS { self.completed.pop_front(); }
        self.completed.push_back(Retained { id: stream.id, loader: stream.loader, size, body });
        self.trim();
    }

    pub(crate) fn get(&self, id: &str) -> Result<Arc<Body>, &'static str> {
        if self.streams.iter().any(|stream| stream.id == id) { return Err(UNAVAILABLE); }
        match &self.completed.iter().rev().find(|entry| entry.id == id).ok_or(UNKNOWN)?.body {
            Stored::Complete(body) => Ok(Arc::clone(body)),
            Stored::Evicted => Err(EVICTED),
            Stored::FailedBeforeData => Err(UNAVAILABLE),
        }
    }
}

fn limits(resource: Option<i32>, total: Option<i32>) -> (usize, usize) {
    let total = total.map_or(DEFAULT_TOTAL_LIMIT, |size| size.max(0) as usize);
    (resource.map_or(DEFAULT_RESOURCE_LIMIT, |size| size.max(0) as usize).min(total), total)
}

pub(crate) enum Body {
    Text(String),
    Binary(Vec<u8>),
}

impl Body {
    pub(crate) fn new(content_type: &[u8], bytes: &[u8]) -> Self {
        let mut fields = content_type.split(|ch| *ch == b';');
        let mime = fields.next().unwrap_or_default().trim_ascii().to_ascii_lowercase();
        if bytes.is_empty() { return Self::Text(String::new()); }
        let charset = fields.filter_map(|field| field.split_once(|ch| *ch == b'='))
            .find(|(name, _)| name.trim_ascii().eq_ignore_ascii_case(b"charset"))
            .map(|(_, value)| value.trim_ascii())
            .map(|value| value.strip_prefix(b"\"").and_then(|value| value.strip_suffix(b"\"")).unwrap_or(value));
        let encoding = if let Some(label) = charset.filter(|label| !label.is_empty()) {
            encoding_rs::Encoding::for_label(label).or(Some(encoding_rs::WINDOWS_1252))
        } else if mime == b"text/html" || mime.ends_with(b"+xml") || mime.ends_with(b"+json")
            || matches!(mime.as_slice(), b"application/xml" | b"text/xml" | b"text/xsl" | b"application/json" | b"text/json" | b"application/javascript" | b"text/javascript" | b"application/ecmascript" | b"text/ecmascript") {
            Some(encoding_rs::UTF_8)
        } else if mime.starts_with(b"text/") {
            Some(encoding_rs::WINDOWS_1252)
        } else { None };
        if let Some(encoding) = encoding {
            let (decoded, _, errors) = encoding.decode(bytes);
            if !errors { return Self::Text(decoded.into_owned()); }
        }
        Self::Binary(bytes.to_vec())
    }

    fn storage_size(&self) -> usize {
        match self {
            Self::Text(text) if text.is_ascii() => text.len(),
            Self::Text(text) if text.chars().all(|ch| u32::from(ch) <= 255) => text.chars().count(),
            Self::Text(text) => text.encode_utf16().count() * 2,
            Self::Binary(bytes) => bytes.len().div_ceil(3) * 4,
        }
    }

    pub(crate) fn result(&self) -> String {
        let mut out = String::from("{\"body\":");
        match self {
            Self::Text(value) => {
                crate::json::protocol_string(value, &mut out);
                out.push_str(",\"base64Encoded\":false}");
            }
            Self::Binary(value) => {
                out.push('"');
                base64::engine::general_purpose::STANDARD.encode_string(value, &mut out);
                out.push_str("\",\"base64Encoded\":true}");
            }
        }
        out
    }
}

#[test]
fn retained_ids_distinguish_eviction_from_expired_history() {
    let mut network = NetworkSession::new(None, Some(1));
    for n in 0..=4096 {
        let id = n.to_string();
        let progress = Arc::new(Mutex::new(StreamProgress::new()));
        network.start(StreamKind::Live, &id, "loader", Arc::clone(&progress));
        network.finish(&id, &progress, b"a", || Arc::new(Body::Text("a".into())));
    }
    assert!(matches!(network.get("0"), Err(UNKNOWN)));
    assert!(matches!(network.get("1"), Err(EVICTED)));
    assert!(matches!(network.get("4095"), Err(EVICTED)));
    assert!(matches!(&*network.get("4096").unwrap(), Body::Text(text) if text == "a"));
}

#[test]
fn subresource_limit_evicts_in_start_order_and_preserves_a_pending_document() {
    let mut network = NetworkSession::new(None, None);
    let start = |network: &mut NetworkSession, id: &str, loader: &str| {
        let progress = Arc::new(Mutex::new(StreamProgress::new()));
        let kind = if id == loader { StreamKind::Document } else { StreamKind::Live };
        network.start(kind, id, loader, Arc::clone(&progress));
        progress
    };
    let first = start(&mut network, "a", "old");
    let next = start(&mut network, "next", "next");
    let second = start(&mut network, "b", "old");
    for id in ["c", "d"] { start(&mut network, id, "old"); }
    network.finish("b", &second, b"ok", || Arc::new(Body::Text("ok".into())));
    start(&mut network, "e", "old");
    assert!(network.stream_progress("a").is_ok());
    start(&mut network, "f", "old");
    network.finish("a", &first, b"late", || Arc::new(Body::Text("late".into())));
    assert!(matches!(network.get("a"), Err(UNKNOWN)));
    assert!(network.get("b").is_ok());
    for id in ["c", "d", "e", "f", "next"] { assert!(network.stream_progress(id).is_ok(), "{id}"); }
    network.commit("next", &next);
    assert!(network.stream_progress("next").is_ok());
    assert!(matches!(network.get("b"), Err(UNKNOWN)));
    for id in ["c", "d", "e", "f"] { assert!(matches!(network.stream_progress(id), Err(STREAM_UNKNOWN))); }
}

#[test]
fn blocking_parser_streams_leave_four_old_transfers_intact_until_commit() {
    let mut network = NetworkSession::new(None, None);
    let start = |session: &mut NetworkSession, kind, id, loader| {
        let progress = Arc::new(Mutex::new(StreamProgress::new()));
        session.start(kind, id, loader, Arc::clone(&progress));
        progress
    };
    let old = ["one", "two", "three", "four"];
    for id in old { start(&mut network, StreamKind::Live, id, "current"); }
    let document = start(&mut network, StreamKind::Document, "pending", "pending");
    network.finish("pending", &document, b"doc", || Arc::new(Body::Text("doc".into())));
    let stale = start(&mut network, StreamKind::Parser, "aborted", "pending");
    let css = start(&mut network, StreamKind::Parser, "sheet", "pending");
    network.finish("aborted", &stale, b"late", || Arc::new(Body::Text("late".into())));
    assert!(matches!(network.get("aborted"), Err(UNKNOWN)));
    network.finish("sheet", &css, b"css", || Arc::new(Body::Text("css".into())));
    start(&mut network, StreamKind::Parser, "script", "pending");
    for id in old { assert!(network.stream_progress(id).is_ok(), "lost {id} during parse"); }
    network.commit("pending", &document);
    for id in old { assert!(matches!(network.get(id), Err(UNKNOWN)), "{id} survived commit"); }
    assert!(network.get("pending").is_ok(), "lost new document");
    assert!(network.get("sheet").is_ok(), "lost completed stylesheet");
    assert!(network.stream_progress("script").is_ok(), "lost active script");
}
