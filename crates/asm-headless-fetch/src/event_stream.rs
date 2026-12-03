use std::{fmt, io};

use event_source::EventSource;
use smol::channel::{Receiver, Sender};
use url::Url;

use crate::content_decoding::{self, Coding};
use crate::resource_fetch::{CorsResourceError, HeadAction};

/// Credentials included by the browser when opening an event stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EventSourceCredentials {
    #[default]
    SameOrigin,
    Include,
}

/// Opens an event stream in the specified currently committed document.
pub struct EventSourceRequest {
    pub frame_id: String,
    pub loader_id: String,
    pub url: String,
    pub credentials: EventSourceCredentials,
}

impl fmt::Debug for EventSourceRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventSourceRequest").field("credentials", &self.credentials).finish_non_exhaustive()
    }
}

/// An event delivered by the browser's event stream connection.
#[derive(Debug)]
pub enum EventSourceEvent {
    Open,
    Message { origin: String, event_type: String, data: String, last_event_id: String },
    Reconnecting,
    Closed(EventSourceClose),
}

/// A response or request error that ends the event stream.
#[derive(Debug)]
pub enum EventSourceClose {
    HttpStatus(i32),
    ContentType,
    RecordTooLarge,
    Fetch(CorsResourceError),
}

impl fmt::Display for EventSourceClose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpStatus(status) => write!(f, "event stream returned HTTP {status}"),
            Self::ContentType => f.write_str("event stream requires text/event-stream with UTF-8 encoding"),
            Self::RecordTooLarge => event_source::RecordTooLarge.fmt(f),
            Self::Fetch(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for EventSourceClose {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Fetch(error) => Some(error),
            Self::RecordTooLarge => Some(&event_source::RecordTooLarge),
            Self::HttpStatus(_) | Self::ContentType => None,
        }
    }
}

/// Delivers events as they arrive. Dropping the stream cancels the request and any pending reconnect.
#[derive(Debug)]
#[must_use = "dropping the stream cancels its connection"]
pub struct EventSourceStream {
    pub(crate) events: Receiver<EventSourceEvent>,
}

impl EventSourceStream {
    /// Waits for the next event. Closing or replacing the owning document ends delivery.
    pub async fn next(&self) -> Option<EventSourceEvent> { self.events.recv().await.ok() }
}

pub(crate) enum ResponseHead {
    Open { url: Url, codings: Vec<Coding> },
    Refused(EventSourceClose),
}

pub(crate) struct ResponseStream {
    pub(crate) last_event_id: String,
    pub(crate) chunks: Sender<Vec<u8>>,
    pub(crate) head: Sender<ResponseHead>,
}

impl ResponseStream {
    pub(crate) fn check_head(&self, status: i32, headers: &[(&[u8], &[u8])], url: &Url) -> HeadAction {
        if http1::redirect::is_redirect_status(status) && headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(b"location")) {
            return HeadAction::Finish;
        }
        let (head, action) = if status != 200 {
            (ResponseHead::Refused(EventSourceClose::HttpStatus(status)), HeadAction::Finish)
        } else if !headers.iter().rev().find(|(name, _)| name.eq_ignore_ascii_case(b"content-type"))
            .is_some_and(|(_, field)| is_event_stream(field)) {
            (ResponseHead::Refused(EventSourceClose::ContentType), HeadAction::Finish)
        } else {
            (ResponseHead::Open { url: url.clone(), codings: content_decoding::codings(headers) }, HeadAction::Read)
        };
        if self.head.try_send(head).is_ok() { action } else { HeadAction::Reject }
    }

    pub(crate) async fn send(&self, bytes: Vec<u8>) -> io::Result<()> {
        self.chunks.send(bytes).await.map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
}

pub(crate) async fn consume(
    heads: Receiver<ResponseHead>, chunks: Receiver<Vec<u8>>, parser: &mut EventSource, events: &Sender<EventSourceEvent>, abort: Sender<()>,
) -> Option<ResponseHead> {
    let head = heads.recv().await.ok()?;
    if let ResponseHead::Open { url, codings } = &head {
        let origin = url.origin().ascii_serialization();
        if events.send(EventSourceEvent::Open).await.is_err() { return None; }
        let decoded = if codings.is_empty() {
            deliver(&chunks, parser, events, &origin).await
        } else {
            let (send, receive) = smol::channel::bounded(1);
            let decode = content_decoding::decode_stream(codings, chunks.clone(), send);
            let deliver = async {
                let result = deliver(&receive, parser, events, &origin).await;
                if result.is_err() {
                    receive.close();
                    chunks.close();
                }
                result
            };
            let (finished, delivered) = smol::future::zip(decode, deliver).await;
            if finished.is_err() { let _ = abort.try_send(()); }
            delivered
        };
        if let Err(reason) = decoded {
            let _ = abort.try_send(());
            return match reason {
                DeliveryFailure::Closed => None,
                DeliveryFailure::RecordTooLarge => Some(ResponseHead::Refused(EventSourceClose::RecordTooLarge)),
            };
        }
        parser.end_response();
    }
    Some(head)
}

enum DeliveryFailure { Closed, RecordTooLarge }

async fn deliver(
    chunks: &Receiver<Vec<u8>>, parser: &mut EventSource, events: &Sender<EventSourceEvent>, origin: &str,
) -> Result<(), DeliveryFailure> {
    while let Ok(bytes) = chunks.recv().await {
        for event in parser.push(&bytes) {
            let event = event.map_err(|_| DeliveryFailure::RecordTooLarge)?;
            let event = EventSourceEvent::Message { origin: origin.to_owned(), event_type: event.event_type,
                data: event.data, last_event_id: event.last_event_id };
            if events.send(event).await.is_err() { return Err(DeliveryFailure::Closed); }
        }
    }
    Ok(())
}

fn is_event_stream(value: &[u8]) -> bool {
    let sections = http1::http_util::quoted_values(value, b';');
    let mut sections = sections.into_iter().map(|(start, end)| &value[start..end]);
    if !sections.next().is_some_and(|media| media.eq_ignore_ascii_case(b"text/event-stream")) {
        return false;
    }
    for param in sections {
        let Some(equals) = param.iter().position(|byte| *byte == b'=') else { continue; };
        if param[..equals].trim_ascii().eq_ignore_ascii_case(b"charset") {
            let value = param[equals + 1..].trim_ascii();
            let charset = value.strip_prefix(b"\"").and_then(|quoted| quoted.strip_suffix(b"\"")).unwrap_or(value);
            return charset.is_empty() || charset.eq_ignore_ascii_case(b"utf-8");
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compressed_response_updates_reconnect_state() {
        let row = include_str!("../../../oracle/harness/event-source/compressed-fixtures.tsv").lines().next().unwrap();
        let bytes = row.split_ascii_whitespace().skip(1).flat_map(|hex| hex.as_bytes().chunks_exact(2).map(|pair|
            u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())).collect();
        let (head, heads) = smol::channel::bounded(1);
        let (body, chunks) = smol::channel::bounded(1);
        let (events, received) = smol::channel::bounded(4);
        let (abort, _aborted) = smol::channel::bounded(1);
        head.try_send(ResponseHead::Open { url: Url::parse("https://example.test/events").unwrap(), codings: vec![Coding::Gzip] }).ok().unwrap();
        body.try_send(bytes).unwrap();
        body.close();
        let mut parser = EventSource::default();
        smol::block_on(consume(heads, chunks, &mut parser, &events, abort));
        assert!(matches!(received.try_recv(), Ok(EventSourceEvent::Open)));
        assert!(matches!(received.try_recv(), Ok(EventSourceEvent::Message { data, last_event_id, .. }) if data == "first" && last_event_id == "token"));
        assert!(matches!(received.try_recv(), Ok(EventSourceEvent::Message { data, last_event_id, .. }) if data == "second" && last_event_id == "token"));
        assert_eq!(parser.last_event_id(), "token");
        assert_eq!(parser.retry_millis(), 0);
    }
}
