use std::cell::{Cell, RefCell};
use std::io;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use devtools_endpoint::endpoint::MAX_ACTIVE_SUBRESOURCES;
use http1::request_url::RequestUrl;

use super::{Kind, Request, Response, checkpoint, connect, wire};
use crate::child::{Role, Worker};

const IDLE: Duration = Duration::from_secs(20);

#[derive(Clone, Copy)]
pub(super) struct Transfer {
    pub id: u32,
    pub reused: bool,
}

struct Pending {
    turn: wire::Turn,
    kind: Kind,
    deliver: smol::channel::Sender<io::Result<Response>>,
}

struct Connection {
    worker: smol::Async<Worker>,
    id: u32,
    authority: String,
    since: Cell<Instant>,
    next: Cell<Option<wire::Turn>>,
    pending: RefCell<Vec<Pending>>,
}

struct Waiting<'a> {
    connection: &'a Connection,
    turn: wire::Turn,
    result: smol::channel::Receiver<io::Result<Response>>,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let connection = self.connection;
        let canceled = connection.pending.borrow().iter().any(|request| request.turn == self.turn);
        if canceled {
            self.result.close();
            if let Err(error) = wire::cancel(connection.worker.get_ref(), self.turn) {
                eprintln!("manganese: failed to cancel network transfer: {error}");
                connection.abort();
            }
        }
    }
}

impl Connection {
    fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.since.get()) >= IDLE
            && self.pending.borrow().iter().all(|request| request.deliver.is_closed())
    }

    fn abort(&self) {
        self.next.set(None);
        self.pending.borrow_mut().clear();
        if let Err(error) = rustix::net::shutdown(self.worker.get_ref(), rustix::net::Shutdown::Both) {
            eprintln!("manganese: failed to close network channel: {error}");
        }
    }

    fn send(&self, request: &Request) -> io::Result<Waiting<'_>> {
        let turn = self.next.get().ok_or(io::ErrorKind::NotConnected)?;
        let mut pending = self.pending.borrow_mut();
        if pending.iter().filter(|entry| !entry.deliver.is_closed()).count() >= MAX_ACTIVE_SUBRESOURCES {
            return Err(io::ErrorKind::QuotaExceeded.into());
        }
        wire::start(self.worker.get_ref(), turn, request)?;
        self.next.set(turn.next());
        let (deliver, result) = smol::channel::bounded(1);
        pending.push(Pending { turn, kind: request.kind, deliver });
        Ok(Waiting { connection: self, turn, result })
    }

    fn dispatch(&self, reply: wire::Reply) -> io::Result<()> {
        let mut pending = self.pending.borrow_mut();
        let index = pending.iter().position(|entry| entry.turn == reply.turn).ok_or(io::ErrorKind::InvalidData)?;
        let request = pending.swap_remove(index);
        let result = reply.decode(request.kind, true)?;
        if result.as_ref().is_err_and(|error| matches!(error.kind(), io::ErrorKind::NotConnected | io::ErrorKind::BrokenPipe)) {
            self.next.set(None);
        }
        self.since.set(Instant::now());
        // A canceled transfer can have one final reply in flight.
        if !request.deliver.is_closed() {
            request.deliver.try_send(result).map_err(|_| io::ErrorKind::InvalidData)?;
        }
        Ok(())
    }

    async fn exchange(&self, request: &Request) -> io::Result<Response> {
        let waiter = match self.worker.write_with(|_| self.send(request)).await {
            Ok(waiter) => waiter,
            Err(error) => {
                match error.kind() {
                    io::ErrorKind::QuotaExceeded | io::ErrorKind::InvalidData => (),
                    io::ErrorKind::NotConnected => self.next.set(None),
                    _ => self.abort(),
                }
                return Err(error);
            }
        };
        loop {
            let delivered = async { waiter.result.recv().await.map(Some).map_err(|_| io::ErrorKind::BrokenPipe.into()) };
            let receive = async {
                let reply = self.worker.read_with(wire::incoming).await?;
                self.dispatch(reply)?;
                Ok(None)
            };
            match smol::future::or(delivered, receive).await {
                Ok(Some(result)) => return result,
                Ok(None) => (),
                Err(error) => {
                    self.abort();
                    return Err(error);
                }
            }
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Slot(Rc<RefCell<Option<Rc<Connection>>>>);

struct Lease<'a> {
    slot: &'a Slot,
    connection: Rc<Connection>,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if self.connection.next.get().is_none() {
            self.slot.0.borrow_mut().take_if(|current| Rc::ptr_eq(current, &self.connection));
        }
    }
}

impl Slot {
    pub(super) fn close(&self) { self.0.take(); }

    pub(super) fn expire(&self, now: Instant) {
        self.0.borrow_mut().take_if(|current| current.expired(now));
    }

    fn matching(&self, parsed: &RequestUrl) -> Option<Lease<'_>> {
        let mut slot = self.0.borrow_mut();
        slot.take_if(|connection| !parsed.is_cryptographic() || connection.next.get().is_none()
            || connection.expired(Instant::now()) || connection.authority != parsed.host_and_optional_port());
        slot.clone().map(|connection| Lease { slot: self, connection })
    }

    pub(super) async fn exchange(
        &self, parsed: &RequestUrl, request: &Request, deadline: Instant, closed: &impl Fn() -> bool,
    ) -> io::Result<(Response, Transfer)> {
        self.exchange_with(parsed, request, deadline, closed, async {
            let stream = connect(parsed, deadline, closed).await?;
            checkpoint(deadline, closed)?;
            Worker::spawn(Role::Network(stream))
        }).await
    }

    pub(super) async fn exchange_with(
        &self, parsed: &RequestUrl, request: &Request, deadline: Instant, closed: &impl Fn() -> bool,
        dial: impl Future<Output = io::Result<Worker>>,
    ) -> io::Result<(Response, Transfer)> {
        if let Some(lease) = self.matching(parsed) {
            checkpoint(deadline, closed)?;
            match lease.connection.exchange(request).await {
                Ok(response) => return Ok((response, Transfer { id: lease.connection.id, reused: true })),
                Err(error) if error.kind() == io::ErrorKind::NotConnected => (),
                Err(error) => return Err(error),
            }
        }
        checkpoint(deadline, closed)?;
        let worker = dial.await?;
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let id = NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| io::ErrorKind::QuotaExceeded)?;
        let turn = wire::Turn::FIRST;
        let worker = smol::Async::new_nonblocking(worker)?;
        worker.write_with(|fd| wire::start(fd, turn, request)).await?;
        let response = worker.read_with(|fd| wire::response(fd, turn, request.kind, parsed.is_cryptographic())).await?;
        if response.head.version().major == 2 {
            self.0.replace(Some(Rc::new(Connection {
                worker, id, authority: parsed.host_and_optional_port(), since: Cell::new(Instant::now()),
                next: Cell::new(turn.next()), pending: RefCell::new(Vec::new()),
            })));
        } else {
            worker.into_inner()?.finish(deadline).await?;
        }
        Ok((response, Transfer { id, reused: false }))
    }
}
