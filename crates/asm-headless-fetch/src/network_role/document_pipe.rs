use std::io;
use std::os::fd::AsFd;
use std::rc::Rc;
use std::sync::Arc;

use services::parcel::{BodyPipeProducer, InlineParcel};
use smol::io::AsyncWriteExt;

use super::native_service::{BoundDocument, document_completion, document_response};
use super::{ChildTransport, ERR_NOT_IMPLEMENTED, OutgoingChunk, Socket, advance, protocol};
use crate::{Cdp, NetLog};
use crate::cdp::NativeDocumentHead;

#[derive(Debug)]
pub(super) struct PipeReaderUpdates {
    pub(super) route: u64,
    pub(super) sequence: u64,
    outstanding: u32,
    freed: u32,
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

impl Socket {
    async fn publish_pipe(&self, client: u64, payload: &[u8]) -> io::Result<(BodyPipeProducer, u64, services::RouterState)> {
        let link = self.node_link.as_ref().ok_or_else(|| protocol("missing document node link"))?;
        let (producer, grant) = BodyPipeProducer::create()?;
        let route = link.allocate_sublinks(2)?;
        let state = link.allocate_router_state()?;
        state.mark_stable();
        let mut sending = self.sending.lock().await;
        let parcel = InlineParcel { sublink: client, parcel_sequence: 0, node_sequence: sending.node, payload_len: payload.len() };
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

struct Published {
    bytes: u64,
    header_bytes: u64,
    body_route: Option<(u64, u64)>,
}

enum DeliveryError {
    UnsupportedResponse,
    Io(io::Error),
}

impl From<io::Error> for DeliveryError {
    fn from(error: io::Error) -> Self { Self::Io(error) }
}

async fn publish(socket: &Socket, client: u64, relay: std::net::SocketAddr, start: document_response::ResponseTime, https: bool,
    heads: smol::channel::Receiver<NativeDocumentHead>,
    chunks: smol::channel::Receiver<OutgoingChunk>) -> Result<Published, DeliveryError> {
    let mut published = Published { bytes: 0, header_bytes: 0, body_route: None };
    let Ok(head) = heads.recv().await else { return Ok(published); };
    let head = match head {
        NativeDocumentHead::Http1(head) if !https => head,
        _ => return Err(DeliveryError::UnsupportedResponse),
    };
    if head.enumerate_header(b"content-encoding").next().is_some() || http1::redirect::is_redirect_status(head.response_code()) {
        return Err(DeliveryError::UnsupportedResponse);
    }
    published.header_bytes = crate::cdp::encoded_data_length(&head, 0) as u64;
    let payload = document_response::http1_message(&head, relay, start, document_response::ResponseTime::now())?;
    let (mut producer, route, state) = socket.publish_pipe(client, &payload).await?;
    let (space, freed) = smol::channel::bounded(1);
    socket.pipe_reader.replace(Some(PipeReaderUpdates { route, sequence: 0, outstanding: 0, freed: 0, space, _state: state }));
    let mut sequence = 0;
    while let Ok(chunk) = chunks.recv().await {
        let mut bytes = chunk.bytes.as_slice();
        while !bytes.is_empty() {
            let count = {
                let mut reader = socket.pipe_reader.borrow_mut();
                let reader = reader.as_mut().expect("the active document owns its pipe");
                let freed = std::mem::take(&mut reader.freed);
                if freed > 0 { producer.consumer_update(freed.to_le_bytes())?; }
                let count = producer.write(bytes);
                reader.outstanding += count as u32;
                count
            };
            if count == 0 {
                freed.recv().await.map_err(|_| protocol("document pipe reader closed"))?;
                continue;
            }
            {
                let mut sending = socket.sending.lock().await;
                socket.write_native_parcel(route, sequence, &mut sending.node, &(count as u32).to_le_bytes()).await?;
            }
            advance(&mut sequence)?;
            published.bytes += count as u64;
            bytes = &bytes[count..];
        }
        let _ = chunk.sent.try_send(());
    }
    published.body_route = Some((route, sequence));
    Ok(published)
}

pub(super) async fn dispatch(document: Box<BoundDocument>, socket: Rc<Socket>, transport: Rc<ChildTransport>) -> io::Result<()> {
    let (loader, client) = document.endpoints();
    let (_trigger, deadline) = runtime::Deadline::controlled();
    let (head, heads) = smol::channel::bounded(1);
    let (body, chunks) = smol::channel::bounded(1);
    let start = document_response::ResponseTime::now();
    let https = document.request.is_https();
    let fetch = async {
        let cdp = Cdp::native_document(head, body);
        let result = document.request.fetch(transport.relay, Arc::clone(&transport.counter), &transport.tls,
            deadline, &NetLog::disabled(), &cdp).await;
        Ok((result, cdp.transport_length()))
    };
    let outcome = smol::future::try_zip(fetch, publish(&socket, client, transport.relay, start, https, heads, chunks)).await;
    let (sequence, body_route, completion) = match outcome {
        Ok(((result, length), published)) => {
            let error = match result {
                Err(e) => e.net_error().unwrap_or(crate::cdp::ERR_FAILED),
                Ok(_) if published.body_route.is_some() => 0,
                Ok(_) => return Err(protocol("document completed without a response head")),
            };
            let total = length.map_or(published.header_bytes + published.bytes, |n| n as u64);
            (u64::from(published.body_route.is_some()), published.body_route, document_completion::finished(error, total, published.bytes))
        }
        Err(DeliveryError::UnsupportedResponse) => (0, None, document_completion::finished(ERR_NOT_IMPLEMENTED, 0, 0)),
        Err(DeliveryError::Io(e)) => return Err(e),
    };
    let mut sending = socket.sending.lock().await;
    socket.write_native_parcel(client, sequence, &mut sending.node, &completion).await?;
    for (sublink, sequence_length) in [(client, sequence + 1), (loader, 0)].into_iter().chain(body_route) {
        let close = services::parcel::RouteClosed { node_sequence: sending.node, sublink, sequence_length };
        (&socket.stream).write_all(&close.frame()).await?;
        advance(&mut sending.node)?;
    }
    Ok(())
}
