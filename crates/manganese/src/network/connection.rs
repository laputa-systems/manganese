use std::cell::RefCell;
use std::io;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use http1::request_url::RequestUrl;

use super::{Request, Response, checkpoint, connect, wire};
use crate::child::{Role, Worker};

const IDLE: Duration = Duration::from_secs(20);

#[derive(Clone, Copy)]
pub(super) struct Transfer {
    pub id: u32,
    pub reused: bool,
}

struct Idle {
    worker: Worker,
    id: u32,
    next: wire::Turn,
    authority: String,
    since: Instant,
}

#[derive(Clone, Default)]
pub(super) struct Slot(Rc<RefCell<Option<Idle>>>);

impl Slot {
    pub(super) fn close(&self) { self.0.take(); }

    pub(super) fn expire(&self, now: Instant) {
        self.0.borrow_mut().take_if(|current| now.saturating_duration_since(current.since) >= IDLE);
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
        let idle = self.0.borrow_mut().take();
        let idle = idle.filter(|entry| parsed.is_cryptographic() && entry.since.elapsed() < IDLE
            && entry.authority == parsed.host_and_optional_port());
        if let Some(Idle { worker, id, next, .. }) = idle {
            checkpoint(deadline, closed)?;
            match self.send(worker, id, next, parsed, request, deadline).await {
                Err(error) if error.kind() == io::ErrorKind::NotConnected => (),
                other => return other,
            }
        }
        checkpoint(deadline, closed)?;
        let worker = dial.await?;
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let id = NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| io::ErrorKind::QuotaExceeded)?;
        self.send(worker, id, wire::Turn::FIRST, parsed, request, deadline).await
    }

    async fn send(
        &self, worker: Worker, id: u32, turn: wire::Turn, parsed: &RequestUrl, request: &Request, deadline: Instant,
    ) -> io::Result<(Response, Transfer)> {
        let response = {
            let socket = smol::Async::new_nonblocking(&worker.socket)?;
            socket.write_with(|fd| wire::start(fd, turn, request)).await?;
            socket.read_with(|fd| wire::response(fd, turn, request.kind, parsed.is_cryptographic())).await?
        };
        if response.head.version().major == 2 && let Some(next) = turn.next() {
            self.0.replace(Some(Idle {
                worker, id, next, authority: parsed.host_and_optional_port(), since: Instant::now(),
            }));
        } else {
            worker.finish(deadline).await?;
        }
        Ok((response, Transfer { id, reused: turn != wire::Turn::FIRST }))
    }
}
