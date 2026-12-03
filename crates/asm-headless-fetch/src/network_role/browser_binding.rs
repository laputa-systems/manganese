use std::io;

use services::parcel::{HEADER_BYTES, InlineParcel, RouterTransfer};
use smol::io::{AsyncReadExt, AsyncWriteExt};

use super::mojo::{field, message, notification, wide};
use super::native_service::{BIND_SERVICE, CONFIGURE_HTTP_AUTH_PREFS, SET_PARAMS, SET_UP_HTTP_AUTH};
use super::{NETWORK_SERVICE_PORTAL, Socket, advance, protocol};

fn string_array(bytes: &mut Vec<u8>, at: usize, strings: &[&str]) {
    let array = bytes.len();
    field(bytes, at, (array - at) as u64);
    let size = 8 + strings.len() * 8;
    bytes.resize(array + size, 0);
    field(bytes, array, (strings.len() as u64) << 32 | size as u64);
    for (i, string) in strings.iter().enumerate() {
        let pointer = array + 8 + i * 8;
        let start = bytes.len();
        field(bytes, pointer, (start - pointer) as u64);
        let length = string.len();
        bytes.resize(start + (8 + length).next_multiple_of(8), 0);
        field(bytes, start, (length as u64) << 32 | (8 + length) as u64);
        bytes[start + 8..start + 8 + length].copy_from_slice(string.as_bytes());
    }
}

fn auth_message(schemes: &str) -> io::Result<Vec<u8>> {
    if schemes.len() > services::MAX_FRAME_SIZE / 32 { return Err(protocol("AuthSchemes exceeds channel capacity")); }
    let mut bytes = notification(CONFIGURE_HTTP_AUTH_PREFS, 128);
    field(&mut bytes, 56, 16);
    field(&mut bytes, 64, 8);
    field(&mut bytes, 72, 56);
    field(&mut bytes, 112, 0x28);
    let names: Vec<_> = schemes.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    string_array(&mut bytes, 80, &names);
    for at in [88, 96, 104, 120] {
        let offset = bytes.len() - at;
        field(&mut bytes, at, offset as u64);
        bytes.extend_from_slice(&8u64.to_le_bytes());
    }
    Ok(bytes)
}

impl Socket {
    pub(crate) fn document_context(&self) -> Option<&super::NetworkContextHeaders> { self.context_headers.get() }

    pub(crate) async fn bind_cookie_manager(&self) -> io::Result<u64> {
        let context = self.network_context.ok_or_else(|| protocol("missing native context"))?;
        let link = self.node_link.as_ref().ok_or_else(|| protocol("missing native network link"))?;
        let manager = link.allocate_sublinks(2)?;
        let mut payload = notification(super::native_service::cookie_manager::GET_COOKIE_MANAGER, 72);
        field(&mut payload, 56, 16);
        let mut sending = self.sending.lock().await;
        self.transfer_receivers(context, 2, &mut sending.node, &payload, &[manager]).await?;
        Ok(manager)
    }

    pub(crate) async fn send_cookie_query(&self, manager: u64, sequence: u64, payload: &[u8]) -> io::Result<()> {
        let mut sending = self.sending.lock().await;
        self.write_native_parcel(manager, sequence, &mut sending.node, payload).await
    }

    async fn transfer_receivers(&self, route: u64, sequence: u64, node: &mut u64, payload: &[u8], links: &[u64]) -> io::Result<()> {
        let link = self.node_link.as_ref().ok_or_else(|| protocol("native receiver requires a node link"))?;
        let states = links.iter().map(|_| link.allocate_router_state()).collect::<io::Result<Vec<_>>>()?;
        for state in &states { state.mark_stable(); }
        let routes: Vec<_> = links.iter().zip(&states).map(|(&central, state)| (central, central + 1, state)).collect();
        let parcel = InlineParcel { sublink: route, node_sequence: *node, parcel_sequence: sequence, payload_len: payload.len() };
        let fragment = if route != link.initial_sublink(NETWORK_SERVICE_PORTAL)? { link.allocate_data(payload)? } else { None };
        let frame = match &fragment {
            Some(data) => RouterTransfer::shared_frame(parcel, data, &routes)?,
            None => RouterTransfer::frame(parcel, payload, &routes)?,
        };
        let reservations = states.iter().map(|state| state.reserve_transfer()).collect::<io::Result<Vec<_>>>()?;
        (&self.stream).write_all(&frame).await?;
        if let Some(data) = fragment { data.sent(); }
        for transfer in reservations { transfer.sent(); }
        self.browser_routes.borrow_mut().extend(links.iter().copied().zip(states));
        advance(node)
    }

    pub(super) async fn bind_network_service(&mut self, schemes: &str, create_context: Vec<u8>) -> io::Result<()> {
        let preferences = auth_message(schemes)?;
        let link = self.node_link.as_ref().ok_or_else(|| protocol("native service requires a node link"))?;
        let initial = link.initial_sublink(NETWORK_SERVICE_PORTAL)?;
        let service = link.allocate_sublinks(2)?;
        let observer = link.allocate_sublinks(2)?;
        let resolver = link.allocate_sublinks(2)?;
        let context = link.allocate_sublinks(2)?;
        let factory = link.allocate_sublinks(2)?;
        let clone = link.allocate_sublinks(2)?;
        let interface = b"network.mojom.NetworkService";
        let mut bind = notification(BIND_SERVICE, (104 + interface.len()).next_multiple_of(8));
        for (at, value) in [(56, 16), (64, 8), (72, 24), (80, 16), (96, (interface.len() as u64) << 32 | (8 + interface.len()) as u64)] {
            field(&mut bind, at, value);
        }
        bind[104..104 + interface.len()].copy_from_slice(interface);

        let mut params = notification(SET_PARAMS, 128);
        for (at, value) in [(56, 16), (64, 8), (72, 48), (96, 24), (112, 1), (120, 8)] {
            field(&mut params, at, value);
        }
        let mut setup = notification(SET_UP_HTTP_AUTH, 96);
        for (at, value) in [(56, 16), (64, 8), (72, 16), (80, 8), (88, 8)] { field(&mut setup, at, value); }

        let mut node = 0;
        self.transfer_receivers(initial, 0, &mut node, &bind, &[service]).await?;
        self.transfer_receivers(service, 0, &mut node, &params, &[observer, resolver]).await?;
        self.write_parcel(service, 1, &mut node, &setup).await?;
        self.write_parcel(service, 2, &mut node, &preferences).await?;
        let mut query = notification(u32::MAX, 88);
        query[16..20].copy_from_slice(&1u32.to_le_bytes());
        for (at, value) in [(24, 1), (56, 24), (64, 16), (72, 8), (80, 8)] { field(&mut query, at, value); }
        self.write_parcel(service, 3, &mut node, &query).await?;
        self.transfer_receivers(service, 4, &mut node, &create_context, &[context]).await?;
        self.write_parcel(context, 0, &mut node, &query).await?;

        let parameters = super::native_service::factory::create_message()?;
        self.transfer_receivers(context, 1, &mut node, &parameters, &[factory]).await?;
        self.transfer_receivers(factory, 0, &mut node, &super::native_service::factory::clone_message(), &[clone]).await?;
        self.write_parcel(factory, 1, &mut node, &query).await?;
        let closed = services::parcel::RouteClosed { node_sequence: node, sublink: factory, sequence_length: 2 };
        (&self.stream).write_all(&closed.frame()).await?;
        advance(&mut node)?;
        self.write_native_parcel(clone, 0, &mut node, &query).await?;

        let mut reader = crate::socket_io::ParcelReader(&self.stream);
        let mut received = 0;
        for route in [service, context, factory, clone] {
            let mut header = [0; HEADER_BYTES];
            reader.read_exact(&mut header[..8]).await?;
            services::parcel::validate_channel_prefix(header[..8].try_into().unwrap())?;
            let frame_len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
            let header_len = frame_len.min(HEADER_BYTES);
            reader.read_exact(&mut header[8..header_len]).await?;
            let (reply, bytes) = if header_len == services::parcel::SHARED_FRAME_BYTES {
                InlineParcel::receive_shared(header[..header_len].try_into().unwrap(), self.node_link.as_ref().expect("native binding owns a node link"))?
            } else {
                let reply = InlineParcel::decode(&header)?;
                if reply.payload_len != 96 { return Err(protocol("unexpected native interface version size")); }
                let mut bytes = vec![0; 96];
                reader.read_exact(&mut bytes).await?;
                (reply, bytes)
            };
            if (reply.sublink, reply.node_sequence, reply.parcel_sequence, reply.payload_len) != (route, received, 0, 96) {
                return Err(protocol("missing native interface version response"));
            }
            if !message(&bytes, u32::MAX, 2, 96) || wide(&bytes, 24) != 1 || bytes[56..80] != query[56..80]
                || wide(&bytes, 80) != 16 || wide(&bytes, 88) != 0 {
                return Err(protocol("invalid native interface version response"));
            }
            advance(&mut received)?;
        }
        if self.browser_routes.borrow().values().any(|state| !state.both_sides_stable()) {
            return Err(protocol("native receiver did not stabilize"));
        }
        self.document_factory = Some(clone);
        self.network_context = Some(context);
        self.browser_routes.borrow_mut().remove(&factory);
        self.sending.get_mut().node = node;
        self.sending.get_mut().initial = 1;
        self.receiving.get_mut().sequences.node = received;
        Ok(())
    }

    pub(crate) async fn start_document_payload(&self, payload: &[u8]) -> io::Result<(u64, u64)> {
        self.start_document_with_companion(payload, None).await
    }

    pub(crate) async fn start_document_with_companion(&self, payload: &[u8], companion: Option<super::DocumentCompanion>) -> io::Result<(u64, u64)> {
        let factory = self.document_factory.ok_or_else(|| protocol("missing cloned document factory"))?;
        let link = self.node_link.as_ref().ok_or_else(|| protocol("missing native network link"))?;
        let loader = link.allocate_sublinks(4)?;
        let client = loader + 2;
        if let Some(companion) = companion {
            self.send(&super::ClientMessage::DocumentCompanion { loader, companion }).await?;
        }
        let mut sending = self.sending.lock().await;
        let sequence = self.factory_sequence.get();
        let next = sequence.checked_add(1).ok_or_else(|| protocol("document factory sequence exhausted"))?;
        self.transfer_receivers(factory, sequence, &mut sending.node, payload, &[loader, client]).await?;
        self.factory_sequence.set(next);
        Ok((loader, client))
    }

    pub(crate) async fn close_document_route(&self, loader: u64, sequence: u64) -> io::Result<()> {
        let mut sending = self.sending.lock().await;
        let close = services::parcel::RouteClosed { node_sequence: sending.node, sublink: loader, sequence_length: sequence };
        (&self.stream).write_all(&close.frame()).await?;
        advance(&mut sending.node)
    }

    pub(crate) fn retire_document_route(&self, route: u64) -> io::Result<()> {
        self.browser_routes.borrow_mut().remove(&route).ok_or_else(|| protocol("missing browser document route"))?;
        Ok(())
    }
}

/// A single native document request on its own network role.
#[derive(Debug)]
pub struct NativeDocumentLoad {
    target: String,
    role: super::NetworkRole,
    loader: u64,
    client: u64,
}

impl super::NetworkRole {
    /// Sends an initial GET on the live cloned document factory, transferring fresh loader and client endpoints.
    /// This consumes the role so its native client owns all subsequent reads.
    ///
    /// # Errors
    /// Returns an error if no factory is bound or the request or handle transfer fails.
    pub async fn start_native_document(self, request_id: i32, target: &str) -> io::Result<NativeDocumentLoad> {
        let context = self.socket.context_headers.get().ok_or_else(|| protocol("missing document request context"))?;
        let payload = context.document_get_message(request_id, target)?;
        self.dispatch_native_document(target, payload).await
    }

    /// Sends the browser's caller headers and trusted activation with an initial document GET.
    ///
    /// # Errors
    /// Rejects an unsupported target, oversized request or failed factory transfer.
    pub async fn start_native_document_with_fields(self, request_id: i32, target: &str,
        headers: http1::request_headers::HttpRequestHeaders, activation: crate::UserActivation) -> io::Result<NativeDocumentLoad> {
        let context = self.socket.context_headers.get().ok_or_else(|| protocol("missing document request context"))?;
        let payload = context.document_get_with_fields(request_id, target, &headers.into_fields(), activation)?;
        self.dispatch_native_document(target, payload).await
    }

    async fn dispatch_native_document(self, target: &str, payload: Vec<u8>) -> io::Result<NativeDocumentLoad> {
        let (loader, client) = self.socket.start_document_payload(&payload).await?;
        Ok(NativeDocumentLoad { role: self, loader, client, target: target.to_owned() })
    }
}

impl NativeDocumentLoad {
    /// Closes the connection and reaps the network role, cancelling an outstanding request.
    ///
    /// # Errors
    /// Returns the same errors as [`super::NetworkRole::close`].
    pub fn close(self) -> io::Result<std::process::ExitStatus> { smol::block_on(self.shutdown()) }

    /// Follows document redirects, observes the final response head and drains its body pipe.
    ///
    /// # Errors
    /// Returns a network error from the child or an I/O error for an invalid response or pipe update.
    pub async fn receive(self, observe: impl FnOnce(&super::DocumentResponseMetadata))
        -> Result<(super::DocumentResponseMetadata, Vec<u8>), super::RequestError> {
        self.receive_with_redirects(|_| std::ops::ControlFlow::Continue(()), observe).await
    }

    /// Observes each redirect before the next request. Break cancels the load and reaps the child.
    ///
    /// # Errors
    /// Returns cancellation, the child's network error, or a control error for an invalid callback.
    pub async fn receive_with_redirects(mut self, mut redirect: impl FnMut(&super::DocumentRedirect) -> std::ops::ControlFlow<()>,
        observe: impl FnOnce(&super::DocumentResponseMetadata))
        -> Result<(super::DocumentResponseMetadata, Vec<u8>), super::RequestError> {
        let (notices, events) = smol::channel::bounded(1);
        let (result, completed) = smol::channel::bounded(1);
        let mut request = BrowserNative::new(self.loader, self.client, std::mem::take(&mut self.target), notices, result, false);
        let socket = &self.role.socket;
        let link = socket.node_link.as_ref().ok_or_else(|| protocol("missing native link"))?;
        let mut observe = Some(observe);
        loop {
            let parcel = socket.receive_service_payload(link).await?.ok_or_else(|| protocol("native document disconnected"))?;
            if let super::InboundParcel::Assembly(bytes) = parcel {
                let message: super::ServerMessage = serde_json_lenient::from_slice(&bytes).map_err(|cause| io::Error::new(io::ErrorKind::InvalidData, cause))?;
                let super::ServerMessage::NativeCookies { loader, target, values } = message else { return Err(protocol("unexpected native companion message").into()); };
                request.observe_cookies(loader, &target, values)?;
                continue;
            }
            if request.accept(socket, parcel).await? { break; }
            match events.try_recv() {
                Ok(NativeNotice::Head(head, _)) => {
                    let observe = observe.take().ok_or_else(|| protocol("duplicate native document head"))?;
                    observe(&head);
                }
                Ok(NativeNotice::Redirect(_, hop, _)) => {
                    if redirect(&hop).is_break() {
                        self.reap().await?;
                        return Err(super::RequestError::Cancelled);
                    }
                    request.follow(socket).await?;
                }
                Err(_) => {}
            }
        }
        request.finish(socket).await?;
        self.reap().await?;
        completed.recv().await.map_err(|_| protocol("missing native document result"))?
    }

    /// Receives a terminal network failure on this request's native client endpoint.
    ///
    /// # Errors
    /// Returns an error for a disconnected child or an unexpected callback.
    pub async fn failure(self) -> io::Result<i32> {
        let socket = &self.role.socket;
        let link = socket.node_link.as_ref().ok_or_else(|| protocol("missing native link"))?;
        let message = socket.receive_service_payload(link).await?;
        let Some(super::InboundParcel::ClientNotification(parcel, bytes)) = message else {
            return Err(protocol("missing native URLLoaderClient completion"));
        };
        if parcel.sublink != self.client || parcel.parcel_sequence != 0 {
            return Err(protocol("unexpected document client route or sequence"));
        }
        let error = super::native_service::document_completion::failure(&bytes)?;
        self.finish_routes(1, None).await?;
        self.reap().await?;
        Ok(error)
    }

    async fn finish_routes(&self, client_length: u64, body: Option<(u64, u64)>) -> io::Result<()> {
        let socket = &self.role.socket;
        let link = socket.node_link.as_ref().ok_or_else(|| protocol("missing native link"))?;
        let mut routes = vec![(self.loader, 0), (self.client, client_length)];
        routes.extend(body);
        while !routes.is_empty() {
            let Some(super::InboundParcel::Closed(close)) = socket.receive_service_payload(link).await? else {
                return Err(protocol("expected final document route closure"));
            };
            let index = routes.iter().position(|&expected| expected == (close.sublink, close.sequence_length))
                .ok_or_else(|| protocol("invalid final document route or sequence"))?;
            routes.swap_remove(index);
        }
        Ok(())
    }

    async fn shutdown(self) -> io::Result<std::process::ExitStatus> {
        self.role.socket.close_writes()?;
        let super::NetworkRole { socket, process, .. } = self.role;
        drop(socket);
        super::wait_for_worker_exit(process, std::time::Instant::now() + super::SHUTDOWN_TIMEOUT).await
    }

    async fn reap(self) -> io::Result<()> {
        if !self.shutdown().await?.success() { return Err(protocol("network worker exited unsuccessfully")); }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_encodes_hydrogens_default_and_managed_auth_parameters() {
        for (names, frozen) in [
            ("basic,digest,ntlm,negotiate", include_bytes!("../../../services/tests/data/hydrogen-configure-http-auth.bin").as_slice()),
            ("basic", include_bytes!("../../../services/tests/data/hydrogen-configure-http-auth-basic.bin").as_slice()),
            ("digest", include_bytes!("../../../services/tests/data/hydrogen-configure-http-auth-digest.bin").as_slice()),
        ] {
            let payload = auth_message(names).unwrap();
            assert_eq!(payload[..20], frozen[120..140]);
            assert_eq!(payload[24..], frozen[144..]);
        }
    }
}

pub(crate) enum NativeNotice {
    Redirect(u64, super::DocumentRedirect, Vec<Vec<u8>>),
    Head(super::DocumentResponseMetadata, Vec<Vec<u8>>),
}

pub(crate) enum NavigationParcel {
    Head(super::DocumentResponseMetadata, bool),
    Body(Vec<u8>),
    Complete,
    Closed(bool),
}

pub(crate) struct BrowserNavigation {
    pub(crate) id: u64,
    loader: u64,
    client: u64,
    target: String,
    pipe: Option<services::parcel::BodyPipeParcel>,
    body_route: Option<u64>,
    sequence: u64,
    decoded: u64,
    compressed: bool,
    head: bool,
    complete: bool,
    terminal: Option<(i32, u64)>,
    closed: Vec<u64>,
    pending_ack: Option<[u8; 4]>,
    first_body: bool,
}

impl BrowserNavigation {
    pub(crate) fn new(id: u64, loader: u64, client: u64, target: String) -> Self {
        Self { id, loader, client, target, pipe: None, body_route: None, sequence: 0, decoded: 0, compressed: false,
            head: false, complete: false, terminal: None, closed: Vec::new(), pending_ack: None, first_body: false }
    }

    pub(crate) fn contains(&self, route: u64) -> bool {
        route == self.loader || route == self.client || self.body_route == Some(route)
    }

    pub(crate) fn first_body(&mut self) -> bool {
        if self.first_body { false } else { self.first_body = true; true }
    }

    pub(crate) fn has_pending_credit(&self) -> bool { self.pending_ack.is_some() }

    pub(crate) fn terminal(&self) -> (i32, u64) { self.terminal.expect("completed navigation has a terminal status") }

    pub(crate) async fn acknowledge(&mut self, socket: &Socket) -> io::Result<()> {
        let update = self.pending_ack.take().ok_or_else(|| protocol("missing native download credit"))?;
        let route = self.body_route.ok_or_else(|| protocol("missing native body route"))?;
        let mut sending = socket.sending.lock().await;
        socket.write_native_parcel(route, self.sequence, &mut sending.node, &update).await?;
        advance(&mut self.sequence)
    }

    pub(crate) async fn accept(&mut self, socket: &Socket, parcel: super::InboundParcel, hold_credit: bool) -> io::Result<NavigationParcel> {
        match parcel {
            super::InboundParcel::DocumentResponse(pipe) => {
                if pipe.routing.sublink != self.client || pipe.routing.parcel_sequence != 0 || self.head {
                    return Err(protocol("unexpected navigation response"));
                }
                let RouterTransfer::Bypassed { sublink, state_offset, decaying, decaying_length: 0, outgoing: 0 } = pipe.portal else {
                    return Err(protocol("expected a fresh navigation body pipe"));
                };
                let link = socket.node_link.as_ref().ok_or_else(|| protocol("missing native link"))?;
                let mut routes = socket.browser_routes.borrow_mut();
                if [sublink, decaying].iter().any(|route| routes.contains_key(route)) || routes.values().any(|state| state.offset() == state_offset) {
                    return Err(protocol("duplicate navigation body route"));
                }
                let state = link.adopt_router_state(state_offset)?;
                state.mark_stable();
                routes.insert(sublink, state);
                drop(routes);
                let metadata = super::DocumentResponseMetadata::decode(&pipe.payload)?;
                self.compressed = metadata.headers.enumerate_header(b"content-encoding").next().is_some();
                self.head = true;
                self.body_route = Some(sublink);
                self.pipe = Some(pipe);
                Ok(NavigationParcel::Head(metadata, false))
            }
            super::InboundParcel::ClientNotification(parcel, bytes) if parcel.sublink == self.client => {
                if !self.head && bytes.get(12..16) == Some(&super::native_service::document_redirect::ON_RECEIVE_REDIRECT.to_le_bytes()) {
                    if parcel.parcel_sequence != 0 { return Err(protocol("invalid navigation redirect sequence")); }
                    let redirect = super::DocumentRedirect::decode(&bytes, &self.target, fetch::referrer::REDUCE_ON_CROSS_ORIGIN)?;
                    self.head = true;
                    Ok(NavigationParcel::Head(redirect.response, true))
                } else {
                    if parcel.parcel_sequence != u64::from(self.head) || self.complete { return Err(protocol("invalid navigation completion sequence")); }
                    let completion = super::native_service::document_completion::decode(&bytes, self.decoded, self.compressed)?;
                    self.complete = true;
                    self.terminal = Some((completion.error, completion.total));
                    Ok(NavigationParcel::Complete)
                }
            }
            super::InboundParcel::ClientNotification(parcel, bytes) if self.body_route == Some(parcel.sublink) => {
                if parcel.parcel_sequence != self.sequence || self.pending_ack.is_some() { return Err(protocol("invalid navigation pipe sequence")); }
                let update: [u8; 4] = bytes.as_slice().try_into().map_err(|_| protocol("invalid navigation pipe update"))?;
                let count = u32::from_le_bytes(update) as usize;
                if count == 0 || count > super::BODY_FRAME { return Err(protocol("invalid navigation pipe length")); }
                let pipe = self.pipe.as_mut().expect("the body route has a pipe");
                pipe.body.producer_update(update)?;
                let mut body = vec![0; count];
                if pipe.body.read(&mut body) != count { return Err(protocol("incomplete navigation pipe read")); }
                self.decoded = self.decoded.checked_add(count as u64).ok_or_else(|| protocol("navigation body length overflow"))?;
                self.pending_ack = Some(update);
                if !hold_credit { self.acknowledge(socket).await?; }
                Ok(NavigationParcel::Body(body))
            }
            super::InboundParcel::Closed(close) => {
                let expected = if close.sublink == self.loader { 0 }
                    else if close.sublink == self.client { u64::from(self.head) + 1 }
                    else if self.body_route == Some(close.sublink) { self.sequence }
                    else { return Err(protocol("unexpected navigation route closure")); };
                if close.sequence_length != expected || self.closed.contains(&close.sublink) { return Err(protocol("invalid navigation route closure")); }
                self.closed.push(close.sublink);
                Ok(NavigationParcel::Closed(self.complete && self.closed.contains(&self.loader) && self.closed.contains(&self.client)
                    && self.body_route.is_none_or(|route| self.closed.contains(&route))))
            }
            _ => Err(protocol("unexpected navigation parcel")),
        }
    }

    pub(crate) async fn finish(self, socket: &Socket) -> io::Result<()> {
        for (route, sequence) in [(self.loader, 0), (self.client, 0)].into_iter().chain(self.body_route.map(|route| (route, self.sequence))) {
            socket.close_document_route(route, sequence).await?;
            socket.retire_document_route(route)?;
        }
        Ok(())
    }
}

pub(crate) struct BrowserNative {
    pub(crate) loader: u64,
    client: u64,
    target: String,
    policy: u8,
    redirects: u64,
    pending_redirect: Option<super::DocumentRedirect>,
    cookies: Option<Vec<Vec<u8>>>,
    observe_cookies: bool,
    pipe: Option<services::parcel::BodyPipeParcel>,
    body_route: Option<u64>,
    body_sequence: u64,
    body: Vec<u8>,
    metadata: Option<super::DocumentResponseMetadata>,
    error: Option<i32>,
    closed: Vec<u64>,
    pub(crate) loader_closed: bool,
    pub(crate) notices: smol::channel::Sender<NativeNotice>,
    pub(crate) result: smol::channel::Sender<Result<(super::DocumentResponseMetadata, Vec<u8>), super::RequestError>>,
}

impl BrowserNative {
    pub(crate) fn new(loader: u64, client: u64, target: String, notices: smol::channel::Sender<NativeNotice>,
        result: smol::channel::Sender<Result<(super::DocumentResponseMetadata, Vec<u8>), super::RequestError>>, observe_cookies: bool) -> Self {
        Self { loader, client, target, policy: fetch::referrer::REDUCE_ON_CROSS_ORIGIN, redirects: 0, pending_redirect: None, cookies: None, observe_cookies,
            pipe: None, body_route: None, body_sequence: 0, body: Vec::new(), metadata: None, error: None,
            closed: Vec::new(), loader_closed: false, notices, result }
    }

    pub(crate) fn observe_cookies(&mut self, loader: u64, target: &str, values: Vec<Vec<u8>>) -> io::Result<()> {
        if !self.observe_cookies || loader != self.loader || target != self.target || self.cookies.is_some() || self.pending_redirect.is_some() || self.metadata.is_some() {
            return Err(protocol("unexpected native cookie observation"));
        }
        self.cookies = Some(values);
        Ok(())
    }

    pub(crate) fn contains(&self, route: u64) -> bool {
        route == self.loader || route == self.client || self.body_route == Some(route)
    }

    pub(crate) async fn cancel(&mut self, socket: &Socket) -> io::Result<()> {
        if !self.loader_closed {
            socket.close_document_route(self.loader, self.redirects).await?;
            self.loader_closed = true;
        }
        Ok(())
    }

    pub(crate) async fn follow(&mut self, socket: &Socket) -> io::Result<()> {
        let redirect = self.pending_redirect.take().ok_or_else(|| protocol("no pending native redirect"))?;
        let context = socket.context_headers.get().ok_or_else(|| protocol("missing document context"))?;
        let decision = super::native_service::document_redirect::follow_message(&redirect.destination, context.user_agent.as_bytes())?;
        let mut sending = socket.sending.lock().await;
        socket.write_native_parcel(self.loader, self.redirects, &mut sending.node, &decision).await?;
        self.redirects += 1;
        self.target = redirect.destination;
        self.policy = redirect.policy;
        Ok(())
    }

    pub(crate) async fn accept(&mut self, socket: &Socket, parcel: super::InboundParcel) -> io::Result<bool> {
        match parcel {
            super::InboundParcel::DocumentResponse(pipe) => {
                if pipe.routing.sublink != self.client || pipe.routing.parcel_sequence != self.redirects || self.pipe.is_some() {
                    return Err(protocol("unexpected native document response"));
                }
                let RouterTransfer::Bypassed { sublink, state_offset, decaying, decaying_length: 0, outgoing: 0 } = pipe.portal else {
                    return Err(protocol("expected a fresh response pipe portal"));
                };
                let link = socket.node_link.as_ref().ok_or_else(|| protocol("missing native link"))?;
                let mut routes = socket.browser_routes.borrow_mut();
                if [sublink, decaying].iter().any(|route| routes.contains_key(route)) || routes.values().any(|state| state.offset() == state_offset) {
                    return Err(protocol("duplicate response pipe portal"));
                }
                let state = link.adopt_router_state(state_offset)?;
                state.mark_stable();
                routes.insert(sublink, state);
                drop(routes);
                let metadata = super::DocumentResponseMetadata::decode(&pipe.payload)?;
                let cookies = if self.observe_cookies { self.cookies.take().ok_or_else(|| protocol("missing native cookie observation"))? } else { Vec::new() };
                if !self.result.is_closed() {
                    let observed = super::DocumentResponseMetadata::decode(&pipe.payload)?;
                    self.notices.try_send(NativeNotice::Head(observed, cookies)).map_err(|_| protocol("native head notice queue full"))?;
                }
                self.metadata = Some(metadata);
                self.body_route = Some(sublink);
                self.pipe = Some(pipe);
            }
            super::InboundParcel::ClientNotification(parcel, bytes) if parcel.sublink == self.client => {
                if self.metadata.is_none() && bytes.get(12..16) == Some(&super::native_service::document_redirect::ON_RECEIVE_REDIRECT.to_le_bytes()) {
                    if self.redirects + 1 >= crate::navigation::MAX_DOCUMENT_REQUESTS as u64 || parcel.parcel_sequence != self.redirects || self.pending_redirect.is_some() { return Err(protocol("invalid native redirect sequence")); }
                    let redirect = super::DocumentRedirect::decode(&bytes, &self.target, self.policy)?;
                    let observed = super::DocumentRedirect::decode(&bytes, &self.target, self.policy)?;
                    let cookies = if self.observe_cookies { self.cookies.take().ok_or_else(|| protocol("missing native cookie observation"))? } else { Vec::new() };
                    self.pending_redirect = Some(redirect);
                    if !self.result.is_closed() { self.notices.try_send(NativeNotice::Redirect(self.loader, observed, cookies)).map_err(|_| protocol("native redirect notice queue full"))?; }
                } else {
                    let expected = self.redirects + u64::from(self.pending_redirect.is_some()) + u64::from(self.metadata.is_some());
                    if parcel.parcel_sequence != expected || self.error.is_some() { return Err(protocol("invalid native completion sequence")); }
                    let compressed = self.metadata.as_ref().is_some_and(|meta| meta.headers.enumerate_header(b"content-encoding").next().is_some());
                    self.error = Some(super::native_service::document_completion::status(&bytes, self.body.len() as u64, compressed)?);
                }
            }
            super::InboundParcel::ClientNotification(parcel, bytes) if self.body_route == Some(parcel.sublink) => {
                if parcel.parcel_sequence != self.body_sequence { return Err(protocol("invalid native pipe sequence")); }
                let update: [u8; 4] = bytes.as_slice().try_into().map_err(|_| protocol("invalid native pipe update"))?;
                let count = u32::from_le_bytes(update) as usize;
                if count == 0 || count > super::MAX_DOCUMENT_BYTES.saturating_sub(self.body.len()) { return Err(protocol("native document exceeds its limit")); }
                let pipe = self.pipe.as_mut().expect("the body route has a pipe");
                pipe.body.producer_update(update)?;
                let start = self.body.len();
                self.body.resize(start + count, 0);
                if pipe.body.read(&mut self.body[start..]) != count { return Err(protocol("incomplete native pipe read")); }
                let mut sending = socket.sending.lock().await;
                socket.write_native_parcel(parcel.sublink, self.body_sequence, &mut sending.node, &update).await?;
                advance(&mut self.body_sequence)?;
            }
            super::InboundParcel::Closed(close) => {
                let expected = if close.sublink == self.loader { 0 }
                    else if close.sublink == self.client { self.redirects + u64::from(self.pending_redirect.is_some()) + u64::from(self.metadata.is_some()) + 1 }
                    else if self.body_route == Some(close.sublink) { self.body_sequence }
                    else { return Err(protocol("unexpected native route closure")); };
                if close.sequence_length != expected || self.closed.contains(&close.sublink) { return Err(protocol("invalid native route closure")); }
                self.closed.push(close.sublink);
            }
            _ => return Err(protocol("unexpected native document parcel")),
        }
        Ok(self.error.is_some() && self.closed.contains(&self.loader) && self.closed.contains(&self.client)
            && self.body_route.is_none_or(|route| self.closed.contains(&route)))
    }

    pub(crate) async fn finish(mut self, socket: &Socket) -> io::Result<()> {
        self.cancel(socket).await?;
        socket.close_document_route(self.client, 0).await?;
        if let Some(route) = self.body_route { socket.close_document_route(route, self.body_sequence).await?; }
        let mut routes = socket.browser_routes.borrow_mut();
        routes.remove(&self.loader);
        routes.remove(&self.client);
        if let Some(route) = self.body_route { routes.remove(&route); }
        let result = match self.error.expect("completed native requests have a status") {
            0 => Ok((self.metadata.take().ok_or_else(|| protocol("successful native response lacks a head"))?, self.body)),
            error => Err(super::RequestError::Network(error)),
        };
        let _ = self.result.try_send(result);
        Ok(())
    }
}
