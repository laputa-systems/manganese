use std::io;
use std::os::fd::AsFd;
use std::rc::Rc;
use std::sync::Arc;

use services::parcel::{BodyPipeProducer, InlineParcel};
use smol::io::AsyncWriteExt;

use super::native_service::{BoundDocument, document_completion, document_redirect, document_response};
use super::{ChildTransport, ERR_NOT_IMPLEMENTED, OutgoingChunk, Socket, advance, protocol};
use crate::{Cdp, NetLog};
use crate::cdp::NativeDocumentHead;
use crate::content_decoding::{Coding, InflateDecoder, codings};

#[derive(Debug)]
pub(super) struct PipeReaderUpdates {
    pub(super) sequence: u64,
    pub(super) outstanding: u32,
    freed: u32,
    pub(super) retired: bool,
    space: smol::channel::Sender<()>,
    _state: services::RouterState,
}

impl PipeReaderUpdates {
    pub(super) fn ack(&mut self, update: [u8; 4]) -> io::Result<()> {
        let count = u32::from_le_bytes(update);
        if count == 0 || count > self.outstanding { return Err(protocol("unexpected document pipe read size")); }
        self.outstanding -= count;
        self.freed += count;
        let _ = self.space.try_send(());
        Ok(())
    }

}

#[derive(Clone, Copy)]
struct ClientRoute {
    sublink: u64,
    sequence: u64,
}

impl Socket {
    async fn publish_pipe(&self, client: ClientRoute, payload: &[u8]) -> io::Result<(BodyPipeProducer, u64, services::RouterState)> {
        let link = self.node_link.as_ref().ok_or_else(|| protocol("missing document node link"))?;
        let (producer, grant) = BodyPipeProducer::create()?;
        let route = link.allocate_sublinks(2)?;
        let state = link.allocate_router_state()?;
        state.mark_stable();
        let mut sending = self.sending.lock().await;
        let parcel = InlineParcel { sublink: client.sublink, parcel_sequence: client.sequence, node_sequence: sending.node, payload_len: payload.len() };
        let fragment = link.allocate_data(payload)?;
        let endpoint = (route, route + 1, &state);
        let (frame, fd) = match &fragment {
            Some(data) => {
                let (frame, fd) = grant.into_frame(parcel, data, endpoint)?;
                (frame.to_vec(), fd)
            }
            None => grant.into_inline_frame(parcel, payload, endpoint)?,
        };
        let transfer = state.reserve_transfer()?;
        let count = self.stream.write_with(|stream| services::send_with_descriptor(stream, &frame, fd.as_fd())).await?;
        (&self.stream).write_all(&frame[count..]).await?;
        transfer.sent();
        if let Some(data) = fragment { data.sent(); }
        advance(&mut sending.node)?;
        Ok((producer, route, state))
    }
}

#[derive(Debug)]
pub(super) struct RedirectDecision {
    pub(super) sequence: u64,
    follow: smol::channel::Sender<document_redirect::HeaderUpdates>,
}

impl RedirectDecision {
    pub(super) fn apply(self, bytes: &[u8]) -> io::Result<()> {
        self.follow.try_send(document_redirect::HeaderUpdates::decode(bytes)?).map_err(|_| protocol("redirect decision has no pending request"))
    }
}

struct Published {
    encoded: u64,
    decoded: u64,
    header_bytes: u64,
    body_route: Option<(u64, u64)>,
}

enum DeliveryError {
    UnsupportedResponse,
    Redirect(NativeDocumentHead),
    BodyFailure(i32, Published),
    Io(io::Error),
}

impl From<io::Error> for DeliveryError {
    fn from(error: io::Error) -> Self { Self::Io(error) }
}

struct DocumentPipe<'a> {
    socket: &'a Socket,
    producer: BodyPipeProducer,
    freed: smol::channel::Receiver<()>,
    route: u64,
    sequence: u64,
    decoded: u64,
    cancelled: smol::channel::Receiver<()>,
}

impl DocumentPipe<'_> {
    async fn write(&mut self, bytes: &[u8]) -> io::Result<()> { self.write_gated(bytes, false).await }

    async fn write_gated(&mut self, mut bytes: &[u8], gated: bool) -> io::Result<()> {
        while !bytes.is_empty() {
            let count = {
                let mut reader = self.socket.pipe_reader.borrow_mut();
                let reader = reader.get_mut(&self.route).expect("the active document owns its pipe");
                let freed = std::mem::take(&mut reader.freed);
                if freed > 0 { self.producer.consumer_update(freed.to_le_bytes())?; }
                let count = self.producer.write(bytes);
                reader.outstanding += count as u32;
                count
            };
            if count == 0 {
                let resumed = smol::future::or(async { let _ = self.cancelled.recv().await; false },
                    async { self.freed.recv().await.is_ok() }).await;
                if !resumed { return Err(io::ErrorKind::Interrupted.into()); }
                continue;
            }
            {
                let mut sending = self.socket.sending.lock().await;
                self.socket.write_native_parcel(self.route, self.sequence, &mut sending.node, &(count as u32).to_le_bytes()).await?;
            }
            advance(&mut self.sequence)?;
            self.decoded += count as u64;
            bytes = &bytes[count..];
            if gated {
                loop {
                    if self.cancelled.try_recv().is_ok() { return Err(io::ErrorKind::Interrupted.into()); }
                    if self.socket.pipe_reader.borrow().get(&self.route).is_some_and(|reader| reader.outstanding == 0) { break; }
                    let resumed = smol::future::or(async { let _ = self.cancelled.recv().await; false }, async { self.freed.recv().await.is_ok() }).await;
                    if !resumed { return Err(io::ErrorKind::Interrupted.into()); }
                }
            }
        }
        Ok(())
    }
}

async fn publish(socket: &Socket, observe: bool, loader: u64, target: &str, client: ClientRoute, relay: std::net::SocketAddr, start: document_response::ResponseTime, https: bool,
    heads: smol::channel::Receiver<NativeDocumentHead>,
    chunks: smol::channel::Receiver<OutgoingChunk>, cancelled: smol::channel::Receiver<()>) -> Result<Published, DeliveryError> {
    let mut published = Published { encoded: 0, decoded: 0, header_bytes: 0, body_route: None };
    let Ok(head) = heads.recv().await else { return Ok(published); };
    if https != head.session.is_some() {
        return Err(DeliveryError::UnsupportedResponse);
    }
    let staged = match &*socket.worker_cookies.borrow() { super::WorkerCookies::Staged(owner) => Some(Arc::clone(owner)), _ => None };
    if let Some(owner) = staged {
        let values = head.headers.enumerate_header(b"set-cookie").filter_map(|value| std::str::from_utf8(value).ok().map(str::to_owned)).collect();
        owner.receive(target, values).await?;
    } else { socket.worker_cookies.borrow_mut().receive(target, &head.headers); }
    if head.headers.is_redirect() { return Err(DeliveryError::Redirect(head)); }
    let mut decoding = match codings(&head.headers.header_lines()).as_slice() {
        [] if head.headers.enumerate_header(b"content-encoding").next().is_none() => None,
        [Coding::Gzip] => Some((InflateDecoder::gzip(), vec![0; 32768])),
        [Coding::Deflate] => Some((InflateDecoder::deflate(), vec![0; 32768])),
        _ => return Err(DeliveryError::UnsupportedResponse),
    };
    published.header_bytes = head.header_bytes;
    if observe { observe_cookies(socket, loader, target, &head).await?; }
    let payload = document_response::response_message(&head, relay, start, document_response::ResponseTime::now())?;
    let (producer, route, state) = socket.publish_pipe(client, &payload).await?;
    let (space, freed) = smol::channel::bounded(1);
    if socket.pipe_reader.borrow_mut().insert(route, PipeReaderUpdates { sequence: 0, outstanding: 0, freed: 0, retired: false, space, _state: state }).is_some() {
        return Err(protocol("duplicate document pipe route").into());
    }
    let mut pipe = DocumentPipe { socket, producer, freed, route, sequence: 0, decoded: 0, cancelled };
    let mut failure = None;
    'body: while let Ok(chunk) = chunks.recv().await {
        published.encoded += chunk.bytes.len() as u64;
        if let Some((decoder, output)) = &mut decoding {
            let mut bytes = chunk.bytes.as_slice();
            loop {
                let Ok(count) = decoder.read(&mut bytes, output) else {
                    failure = Some(http1::net_error::NetError::ContentDecodingFailed as i32);
                    break 'body;
                };
                if pipe.decoded + count as u64 > super::MAX_DOCUMENT_BYTES as u64 {
                    failure = Some(crate::cdp::ERR_FAILED);
                    break 'body;
                }
                if let Err(error) = pipe.write(&output[..count]).await {
                    if error.kind() != io::ErrorKind::Interrupted { return Err(error.into()); }
                    failure = Some(crate::cdp::ERR_ABORTED);
                    break 'body;
                }
                if bytes.is_empty() && count < output.len() { break; }
            }
        } else {
            if let Err(error) = pipe.write(&chunk.bytes).await {
                if error.kind() != io::ErrorKind::Interrupted { return Err(error.into()); }
                failure = Some(crate::cdp::ERR_ABORTED);
                break 'body;
            }
        }
        let _ = chunk.sent.try_send(());
    }
    published.decoded = pipe.decoded;
    published.body_route = Some((route, pipe.sequence));
    if let Some(error) = failure { return Err(DeliveryError::BodyFailure(error, published)); }
    Ok(published)
}

async fn observe_cookies(socket: &Socket, loader: u64, target: &str, head: &NativeDocumentHead) -> io::Result<()> {
    let values = head.headers.enumerate_header(b"set-cookie").map(<[u8]>::to_vec).collect();
    socket.send(&super::ServerMessage::NativeCookies { loader, target: target.to_owned(), values }).await
}

pub(super) async fn dispatch(document: Box<BoundDocument>, socket: Rc<Socket>, transport: Rc<ChildTransport>, cancelled: smol::channel::Receiver<()>, observe: bool) -> io::Result<()> {
    let (loader, client) = document.endpoints();
    let mut request = document.request;
    let mut redirects = 0;
    let mut policy = fetch::referrer::REDUCE_ON_CROSS_ORIGIN;
    let (sequence, body_route, completion) = loop {
        let staged = match &*socket.worker_cookies.borrow() { super::WorkerCookies::Staged(owner) => Some(Arc::clone(owner)), _ => None };
        let header = if let Some(owner) = staged { Some(owner.header(request.target()).await?) }
            else { socket.worker_cookies.borrow_mut().header(request.target()) };
        if let Some(cookies) = header { request.set_cookie_line(cookies); }
        let (_trigger, deadline) = runtime::Deadline::controlled();
        let (head, heads) = smol::channel::bounded(1);
        let (body, chunks) = smol::channel::bounded(1);
        let start = document_response::ResponseTime::now();
        let https = request.is_https();
        let fetch = async {
            let cdp = Cdp::native_document(head, body);
            let result = smol::future::or(async { let _ = cancelled.recv().await; Err(crate::FetchError::Cancelled) },
                request.fetch(transport.relay, Arc::clone(&transport.counter), &transport.tls,
                    deadline, &NetLog::disabled(), &cdp)).await;
            Ok((result, cdp.transport_length()))
        };
        let route = ClientRoute { sublink: client, sequence: redirects };
        let outcome = smol::future::try_zip(fetch, publish(&socket, observe, loader, request.target(), route, transport.relay, start, https, heads, chunks, cancelled.clone())).await;
        match outcome {
            Ok(((result, length), published)) => {
                let error = match result {
                    Err(e) => e.net_error().unwrap_or(crate::cdp::ERR_FAILED),
                    Ok(_) if published.body_route.is_some() => 0,
                    Ok(_) => return Err(protocol("document completed without a response head")),
                };
                let total = length.map_or(published.header_bytes + published.encoded, |n| n as u64);
                break (redirects + u64::from(published.body_route.is_some()), published.body_route, document_completion::finished(error, total, published.encoded, published.decoded));
            }
            Err(DeliveryError::Redirect(head)) => {
                if redirects + 1 >= crate::navigation::MAX_DOCUMENT_REQUESTS as u64 {
                    break (redirects, None, document_completion::finished(crate::RedirectFailure::TooMany.net_error(), 0, 0, 0));
                }
                let target = match document_redirect::destination(request.target(), &head.headers) {
                    Ok(target) => target,
                    Err(error) => break (redirects, None, document_completion::finished(error.net_error(), 0, 0, 0)),
                };
                policy = document_redirect::policy(&head.headers, policy);
                let callback = document_redirect::callback(&target, policy, &head, transport.relay, start)?;
                if observe { observe_cookies(&socket, loader, request.target(), &head).await?; }
                let (follow, decision) = smol::channel::bounded(1);
                if socket.redirect_decision.borrow_mut().insert(loader, RedirectDecision { sequence: redirects, follow }).is_some() {
                    return Err(protocol("duplicate document redirect decision"));
                }
                {
                    let mut sending = socket.sending.lock().await;
                    socket.write_native_parcel(client, redirects, &mut sending.node, &callback).await?;
                }
                let updates = smol::future::or(async { let _ = cancelled.recv().await; None }, async { decision.recv().await.ok() }).await;
                let Some(updates) = updates else {
                    socket.redirect_decision.borrow_mut().remove(&loader);
                    break (redirects + 1, None, document_completion::finished(crate::cdp::ERR_ABORTED, 0, 0, 0));
                };
                request = request.follow(target, updates)?;
                redirects += 1;
            }
            Err(DeliveryError::UnsupportedResponse) => break (redirects, None, document_completion::finished(ERR_NOT_IMPLEMENTED, 0, 0, 0)),
            Err(DeliveryError::BodyFailure(error, published)) => break (redirects + 1, published.body_route,
                document_completion::finished(error, published.header_bytes + published.encoded, published.encoded, published.decoded)),
            Err(DeliveryError::Io(e)) => return Err(e),
        };
    };
    if let Some((route, _)) = body_route {
        let mut readers = socket.pipe_reader.borrow_mut();
        if let Some(reader) = readers.get_mut(&route) { reader.retired = true; }
    }
    let mut sending = socket.sending.lock().await;
    socket.write_native_parcel(client, sequence, &mut sending.node, &completion).await?;
    for (sublink, sequence_length) in [(client, sequence + 1), (loader, 0)].into_iter().chain(body_route) {
        let close = services::parcel::RouteClosed { node_sequence: sending.node, sublink, sequence_length };
        (&socket.stream).write_all(&close.frame()).await?;
        advance(&mut sending.node)?;
    }
    Ok(())
}

pub(super) struct OneHop<'a> {
    socket: &'a Socket,
    loader: u64,
    client: u64,
    target: &'a str,
    relay: std::net::SocketAddr,
    start: document_response::ResponseTime,
    cancelled: smol::channel::Receiver<()>,
    pipe: Option<DocumentPipe<'a>>,
    head: bool,
}

impl<'a> OneHop<'a> {
    pub(super) fn new(socket: &'a Socket, loader: u64, client: u64, target: &'a str, relay: std::net::SocketAddr,
        cancelled: smol::channel::Receiver<()>) -> Self {
        Self { socket, loader, client, target, relay, start: document_response::ResponseTime::now(), cancelled,
            pipe: None, head: false }
    }

    pub(super) async fn head(&mut self, id: u64, mut info: super::TransportHead, head: NativeDocumentHead) -> io::Result<()> {
        if self.head { return Err(protocol("duplicate native response head")); }
        if self.target.starts_with("https://") != head.session.is_some() {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "unsupported native response security information"));
        }
        if info.head.status == 401 {
            info.auth_preferences = Some(*self.socket.auth_preferences.lock().expect("auth preferences mutex poisoned"));
        }
        let filtered_headers = info.head.headers.iter().enumerate().filter(|(_, (name, _))| http1::response_headers::is_cookie_response_header(name))
            .map(|(index, (name, value))| (index, name.clone(), value.clone())).collect();
        self.socket.send(&super::ServerMessage::NativeResponseInfo { id, delivery: info.delivery, empty_body: info.empty_body, auth_preferences: info.auth_preferences, filtered_headers }).await?;
        let destination = if head.headers.is_redirect() { document_redirect::destination(self.target, &head.headers).ok() } else { None };
        if let Some(destination) = destination {
            let policy = document_redirect::policy(&head.headers, fetch::referrer::REDUCE_ON_CROSS_ORIGIN);
            let payload = document_redirect::callback(&destination, policy, &head, self.relay, self.start)?;
            let mut sending = self.socket.sending.lock().await;
            self.socket.write_native_parcel(self.client, 0, &mut sending.node, &payload).await?;
        } else {
            let payload = document_response::response_message(&head, self.relay, self.start, document_response::ResponseTime::now())?;
            let (producer, route, state) = self.socket.publish_pipe(ClientRoute { sublink: self.client, sequence: 0 }, &payload).await?;
            let (space, freed) = smol::channel::bounded(1);
            if self.socket.pipe_reader.borrow_mut().insert(route, PipeReaderUpdates { sequence: 0, outstanding: 0, freed: 0, retired: false, space, _state: state }).is_some() {
                return Err(protocol("duplicate document pipe route"));
            }
            self.pipe = Some(DocumentPipe { socket: self.socket, producer, freed, route, sequence: 0, decoded: 0, cancelled: self.cancelled.clone() });
        }
        self.head = true;
        Ok(())
    }

    pub(super) async fn body(&mut self, bytes: &[u8], gated: bool) -> io::Result<()> {
        self.pipe.as_mut().ok_or_else(|| protocol("native body without a response pipe"))?.write_gated(bytes, gated).await
    }

    pub(super) async fn finish(self, error: i32, total: u64, encoded: u64) -> io::Result<()> {
        let decoded = self.pipe.as_ref().map_or(0, |pipe| pipe.decoded);
        let encoded = if error != 0 && encoded == 0 { decoded } else { encoded };
        let total = total.max(encoded);
        let sequence = u64::from(self.head);
        let completion = document_completion::finished(error, total, encoded, decoded);
        let body_route = self.pipe.as_ref().map(|pipe| (pipe.route, pipe.sequence));
        if let Some((route, _)) = body_route {
            let mut readers = self.socket.pipe_reader.borrow_mut();
            if let Some(reader) = readers.get_mut(&route) { reader.retired = true; }
        }
        let mut sending = self.socket.sending.lock().await;
        self.socket.write_native_parcel(self.client, sequence, &mut sending.node, &completion).await?;
        for (sublink, sequence_length) in [(self.client, sequence + 1), (self.loader, 0)].into_iter().chain(body_route) {
            let close = services::parcel::RouteClosed { node_sequence: sending.node, sublink, sequence_length };
            (&self.socket.stream).write_all(&close.frame()).await?;
            advance(&mut sending.node)?;
        }
        Ok(())
    }
}
