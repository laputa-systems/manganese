//! Private, bounded persistence handoff for the experimental network cookie owner.

use std::io;
use serde::{Deserialize, Serialize};
use profile_cookies::{CanonicalCookie, ChromeTime, PartitionKey, Priority, SameSite, SourceScheme, SourceType};

use super::{ClientMessage, ServerMessage, Socket, protocol};

// The bound applies to the encoded message, including JSON escaping and metadata.
const MAX_COOKIE_MESSAGE: usize = 4 * 1024 * 1024;
pub(super) const MAX_STARTUP_MESSAGE: usize = 64 * 1024;
pub(super) const MAX_STARTUP_ROWS: usize = 128;
// Chromium's 3,300-cookie global threshold is soft; partitioned and recent
// cookies can exceed it. This independent safety bound permits much larger profiles.
const MAX_PROFILE_ROWS: usize = 65_536;
const MAX_PROFILE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct CookieRow {
    name: String, value: String, domain: String, path: String,
    creation: i64, expiry: i64, access: i64, update: i64,
    secure: bool, http_only: bool, same_site: i64, priority: i64,
    partition: Option<(String, bool)>, scheme: i64, port: i32, source: i64,
}

impl CookieRow {
    fn footprint(&self) -> Option<usize> {
        self.name.len().checked_add(self.value.len())?.checked_add(self.domain.len())?.checked_add(self.path.len())?
            .checked_add(self.partition.as_ref().map_or(0, |(site, _)| site.len()))?.checked_add(256)
    }
}

pub(super) struct Bootstrap {
    expected_rows: usize, expected_bytes: usize, rows: usize, bytes: usize,
}
impl Bootstrap {
    pub(super) fn new(rows: usize, bytes: usize) -> io::Result<Self> {
        if rows > MAX_PROFILE_ROWS || bytes > MAX_PROFILE_BYTES { return Err(protocol("cookie profile exceeds startup limit")); }
        Ok(Self { expected_rows: rows, expected_bytes: bytes, rows: 0, bytes: 0 })
    }
    pub(super) fn accept(&mut self, chunk: &[CookieRow]) -> io::Result<()> {
        let rows = self.rows.checked_add(chunk.len()).ok_or_else(|| protocol("cookie startup count overflow"))?;
        let mut bytes = self.bytes;
        for row in chunk { bytes = bytes.checked_add(row.footprint().ok_or_else(|| protocol("cookie startup size overflow"))?)
            .ok_or_else(|| protocol("cookie startup size overflow"))?; }
        if rows > self.expected_rows || bytes > self.expected_bytes { return Err(protocol("cookie startup exceeds declaration")); }
        self.rows = rows;
        self.bytes = bytes;
        Ok(())
    }
    pub(crate) fn finish(&self) -> io::Result<()> {
        if self.rows != self.expected_rows || self.bytes != self.expected_bytes { return Err(protocol("incomplete cookie startup")); }
        Ok(())
    }
}

impl From<&CanonicalCookie> for CookieRow {
    fn from(c: &CanonicalCookie) -> Self {
        Self { name: c.name.clone(), value: c.value.clone(), domain: c.domain.clone(), path: c.path.clone(),
            creation: c.creation.windows_epoch_micros(), expiry: c.expiry.windows_epoch_micros(),
            access: c.last_access.windows_epoch_micros(), update: c.last_update.windows_epoch_micros(),
            secure: c.secure, http_only: c.http_only, same_site: c.same_site.to_db(), priority: c.priority.to_db(),
            partition: c.partition_key.as_ref().map(|p| (p.top_level_site.clone(), p.has_cross_site_ancestor)),
            scheme: c.source_scheme.to_db(), port: c.source_port, source: c.source_type.to_db() }
    }
}

impl TryFrom<CookieRow> for CanonicalCookie {
    type Error = io::Error;
    fn try_from(c: CookieRow) -> io::Result<Self> {
        if !(-1..=2).contains(&c.same_site) || !(0..=2).contains(&c.scheme) || !(1..=3).contains(&c.source) {
            return Err(protocol("invalid persisted cookie enum"));
        }
        Ok(Self { name: c.name, value: c.value, domain: c.domain, path: c.path,
            creation: ChromeTime::from_windows_epoch_micros(c.creation), expiry: ChromeTime::from_windows_epoch_micros(c.expiry),
            last_access: ChromeTime::from_windows_epoch_micros(c.access), last_update: ChromeTime::from_windows_epoch_micros(c.update),
            secure: c.secure, http_only: c.http_only, same_site: SameSite::from_db(c.same_site),
            priority: Priority::from_db(c.priority).ok_or_else(|| protocol("invalid cookie priority"))?,
            partition_key: c.partition.map(|(top_level_site, has_cross_site_ancestor)| PartitionKey { top_level_site, has_cross_site_ancestor }),
            source_scheme: SourceScheme::from_db(c.scheme), source_port: c.port, source_type: SourceType::from_db(c.source) })
    }
}

/// The browser authorizes cookie access for a resource or explicitly omits it.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum ResourceCookies { Omit, Include(ResourceContext) }

/// Browser-selected resource context; permission and credentials are decided by the browser.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ResourceContext {
    pub same_site: bool,
    pub partition: Option<(String, bool)>,
}
impl From<ResourceContext> for cookies::ResourceCookieContext {
    fn from(context: ResourceContext) -> Self {
        Self { same_site: if context.same_site { cookies::ResourceSameSite::SameSite } else { cookies::ResourceSameSite::CrossSite },
            partition: context.partition.map(|(top_level_site, has_cross_site_ancestor)| PartitionKey { top_level_site, has_cross_site_ancestor }) }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Change { Add(CookieRow), Delete(CookieRow), UpdateAccess(CookieRow) }

impl From<&cookies::CookieChange> for Change {
    fn from(change: &cookies::CookieChange) -> Self {
        match change { cookies::CookieChange::Add(c) => Self::Add(c.into()), cookies::CookieChange::Delete(c) => Self::Delete(c.into()),
            cookies::CookieChange::UpdateAccess(c) => Self::UpdateAccess(c.into()) }
    }
}

enum StoreCommand {
    Load(smol::channel::Sender<io::Result<Vec<CanonicalCookie>>>),
    Apply(Vec<cookies::CookieChange>, smol::channel::Sender<io::Result<()>>),
    Close(smol::channel::Sender<io::Result<()>>),
    #[cfg(test)]
    Pause { started: smol::channel::Sender<()>, release: std::sync::mpsc::Receiver<()> },
}

/// The sole browser-side SQLite owner; commands are bounded and execute in order.
enum JoinTarget {
    Thread(std::thread::JoinHandle<()>),
    Joining(smol::Task<std::thread::Result<()>>),
}

#[derive(Default)]
struct CleanupState {
    pending: Option<JoinTarget>,
    joining: Option<smol::Task<std::thread::Result<()>>>,
}

/// The enclosing browser lifecycle owns and drains this supervisor. Stores hold clones, and
/// the last handle joins any worker still pending.
#[derive(Clone, Default)]
pub(crate) struct BrowserStoreCleanup(std::rc::Rc<std::cell::RefCell<CleanupState>>);
impl BrowserStoreCleanup {
    pub(crate) async fn finish(&self) -> io::Result<()> {
        {
            let mut state = self.0.borrow_mut();
            if state.joining.is_none() {
                let Some(target) = state.pending.take() else { return Ok(()); };
                state.joining = Some(match target {
                    JoinTarget::Thread(thread) => smol::unblock(move || thread.join()),
                    JoinTarget::Joining(task) => task,
                });
            }
        }
        let joined = std::future::poll_fn(|context| {
            let mut state = self.0.borrow_mut();
            std::pin::Pin::new(state.joining.as_mut().expect("cleanup owns its join")).poll(context)
        }).await;
        self.0.borrow_mut().joining = None;
        joined.map_err(|_| protocol("cookie profile worker panicked"))
    }

    fn is_idle(&self) -> bool {
        let state = self.0.borrow();
        state.pending.is_none() && state.joining.is_none()
    }

    fn defer(&self, target: JoinTarget) {
        let mut state = self.0.borrow_mut();
        debug_assert!(state.pending.is_none() && state.joining.is_none());
        state.pending = Some(target);
    }
}
impl Drop for CleanupState {
    fn drop(&mut self) {
        // The enclosing browser thread drops the supervisor outside its async executor.
        if let Some(target) = self.pending.take() {
            match target {
                JoinTarget::Thread(thread) => { let _ = thread.join(); }
                JoinTarget::Joining(task) => { let _ = smol::block_on(task); }
            }
        }
        if let Some(task) = self.joining.take() { let _ = smol::block_on(task); }
    }
}

pub(crate) struct BrowserStore {
    commands: smol::channel::Sender<StoreCommand>,
    thread: Option<std::thread::JoinHandle<()>>,
    close_reply: Option<smol::channel::Receiver<io::Result<()>>>,
    close_result: Option<io::Result<()>>,
    joining: Option<smol::Task<std::thread::Result<()>>>,
    cleanup: BrowserStoreCleanup,
}
/// A startup handle whose readiness wait can be cancelled and retried.
pub(crate) struct StartingBrowserStore {
    commands: Option<smol::channel::Sender<StoreCommand>>,
    opened: smol::channel::Receiver<io::Result<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    cleanup: Option<BrowserStoreCleanup>,
}
impl StartingBrowserStore {
    pub(crate) async fn ready(&mut self) -> io::Result<BrowserStore> {
        self.opened.recv().await.map_err(|_| protocol("cookie profile worker failed to start"))??;
        let commands = self.commands.take().ok_or_else(|| protocol("cookie profile already started"))?;
        let thread = self.thread.take().ok_or_else(|| protocol("cookie profile already started"))?;
        let cleanup = self.cleanup.take().ok_or_else(|| protocol("cookie profile already started"))?;
        Ok(BrowserStore { commands, thread: Some(thread), close_reply: None, close_result: None, joining: None, cleanup })
    }
}
impl Drop for StartingBrowserStore {
    fn drop(&mut self) {
        if let Some(commands) = self.commands.take() { commands.close(); }
        if let (Some(thread), Some(cleanup)) = (self.thread.take(), self.cleanup.take()) {
            cleanup.defer(JoinTarget::Thread(thread));
        }
    }
}
impl BrowserStore {
    pub(crate) fn start(path: std::path::PathBuf, config: profile_cookies::StoreConfig,
        cleanup: &BrowserStoreCleanup) -> io::Result<StartingBrowserStore> {
        if !cleanup.is_idle() { return Err(protocol("previous cookie profile worker is not joined")); }
        let (commands, incoming) = smol::channel::bounded(1);
        let (ready, opened) = smol::channel::bounded(1);
        let thread = std::thread::Builder::new().name("cookie-profile".into()).spawn(move || {
            let limits = profile_cookies::BootstrapLimits { max_rows: MAX_PROFILE_ROWS, max_bytes: MAX_PROFILE_BYTES };
            let (mut store, initial) = match profile_cookies::CookieStore::open_bounded(&path, config, limits) {
                Ok(store) => { let _ = ready.try_send(Ok(())); store }
                Err(error) => { let _ = ready.try_send(Err(io::Error::other(error))); return; }
            };
            let mut initial = Some(initial);
            while let Ok(command) = incoming.recv_blocking() {
                match command {
                    StoreCommand::Load(reply) => {
                        let result = match initial.take() { Some(loaded) => Ok(loaded.cookies), None => store.load().map(|loaded| loaded.cookies).map_err(io::Error::other) };
                        // A cancelled browser request may no longer need the result.
                        let _ = reply.try_send(result);
                    }
                    StoreCommand::Apply(changes, reply) => {
                        let mutations: Vec<_> = changes.iter().map(cookies::CookieChange::as_mutation).collect();
                        let result = store.apply_atomic(&mutations).map_err(io::Error::other);
                        let _ = reply.try_send(result);
                    }
                    StoreCommand::Close(reply) => {
                        let result = store.close().map(|_| ()).map_err(io::Error::other);
                        let _ = reply.try_send(result);
                        return;
                    }
                    #[cfg(test)]
                    StoreCommand::Pause { started, release } => {
                        let _ = started.try_send(());
                        let _ = release.recv();
                    }
                }
            }
            // Fallback cleanup when the browser abandons the owner.
        })?;
        Ok(StartingBrowserStore { commands: Some(commands), opened, thread: Some(thread), cleanup: Some(cleanup.clone()) })
    }
    #[cfg(test)]
    pub(crate) fn pause_handle(&self) -> StorePause { StorePause(self.commands.clone()) }
    pub(crate) async fn close(&mut self) -> io::Result<()> {
        if self.close_reply.is_none() && self.joining.is_none() {
            let (reply, result) = smol::channel::bounded(1);
            self.commands.send(StoreCommand::Close(reply)).await.map_err(|_| protocol("cookie profile worker closed"))?;
            self.close_reply = Some(result);
        }
        if self.joining.is_none() {
            let closed = self.close_reply.as_ref().expect("close has a reply").recv().await.map_err(|_| protocol("cookie profile worker closed"))?;
            self.close_reply = None;
            self.close_result = Some(closed);
            self.commands.close();
            let thread = self.thread.take().ok_or_else(|| protocol("cookie profile worker already joined"))?;
            self.joining = Some(smol::unblock(move || thread.join()));
        }
        let joined = self.joining.as_mut().expect("close owns its join").await;
        self.joining = None;
        joined.map_err(|_| protocol("cookie profile worker panicked"))?;
        self.close_result.take().expect("close has a storage result")
    }
    pub(crate) async fn initialize(&self, socket: &Socket) -> io::Result<()> {
        let (reply, result) = smol::channel::bounded(1);
        self.commands.send(StoreCommand::Load(reply)).await.map_err(|_| protocol("cookie profile worker closed"))?;
        let rows = result.recv().await.map_err(|_| protocol("cookie profile worker closed"))??;
        let mut bytes = 0usize;
        for cookie in &rows {
            bytes = bytes.checked_add(CookieRow::from(cookie).footprint().ok_or_else(|| protocol("cookie startup size overflow"))?)
                .ok_or_else(|| protocol("cookie startup size overflow"))?;
        }
        Bootstrap::new(rows.len(), bytes)?;
        socket.send(&ClientMessage::CookieOwnerStart { rows: rows.len(), bytes }).await?;
        let mut chunk = Vec::new();
        let mut size = 64;
        for cookie in &rows {
            let row = CookieRow::from(cookie);
            let length = serde_json_lenient::to_vec(&row).map_err(io::Error::other)?.len() + 1;
            if length + 64 > MAX_STARTUP_MESSAGE { return Err(protocol("cookie startup row exceeds limit")); }
            if size + length > MAX_STARTUP_MESSAGE || chunk.len() == MAX_STARTUP_ROWS {
                socket.send(&ClientMessage::CookieOwnerChunk { rows: std::mem::take(&mut chunk) }).await?;
                size = 64;
            }
            size += length;
            chunk.push(row);
        }
        if !chunk.is_empty() { socket.send(&ClientMessage::CookieOwnerChunk { rows: chunk }).await?; }
        socket.send(&ClientMessage::CookieOwnerReady).await
    }
    pub(crate) async fn apply(&self, socket: &Socket, sequence: u64, changes: Vec<Change>) -> io::Result<()> {
        if changes.len() > 1024 || serde_json_lenient::to_vec(&changes).map_err(io::Error::other)?.len() > MAX_COOKIE_MESSAGE {
            return Err(protocol("cookie persistence batch exceeds limit"));
        }
        let mut owned = Vec::with_capacity(changes.len());
        for change in changes {
            let item = match change { Change::Add(row) => cookies::CookieChange::Add(row.try_into()?),
                Change::Delete(row) => cookies::CookieChange::Delete(row.try_into()?),
                Change::UpdateAccess(row) => cookies::CookieChange::UpdateAccess(row.try_into()?) };
            owned.push(item);
        }
        let (reply, result) = smol::channel::bounded(1);
        self.commands.send(StoreCommand::Apply(owned, reply)).await.map_err(|_| protocol("cookie profile worker closed"))?;
        let committed = result.recv().await.map_err(|_| protocol("cookie profile worker closed"))?.is_ok();
        socket.send(&ClientMessage::CookieOwnerAck { sequence, committed }).await
    }
}
#[cfg(test)]
pub(crate) struct StorePause(smol::channel::Sender<StoreCommand>);
#[cfg(test)]
impl StorePause {
    pub(crate) async fn pause(&self, release: std::sync::mpsc::Receiver<()>) -> io::Result<smol::channel::Receiver<()>> {
        let (started, received) = smol::channel::bounded(1);
        self.0.send(StoreCommand::Pause { started, release }).await.map_err(|_| protocol("cookie profile worker closed"))?;
        Ok(received)
    }
}
impl Drop for BrowserStore {
    fn drop(&mut self) {
        self.commands.close();
        let target = self.joining.take().map(JoinTarget::Joining).or_else(|| self.thread.take().map(JoinTarget::Thread));
        if let Some(target) = target { self.cleanup.defer(target); }
    }
}

async fn send_bounded(socket: &Socket, message: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json_lenient::to_vec(message).map_err(io::Error::other)?;
    if bytes.len() > MAX_COOKIE_MESSAGE { return Err(protocol("cookie persistence message exceeds limit")); }
    socket.send(message).await
}

enum Operation {
    CookieList { query: super::native_service::cookie_list::Query, reply: smol::channel::Sender<io::Result<cookies::CookieList>> },
    Header { url: String, reply: smol::channel::Sender<io::Result<String>> },
    Receive { url: String, values: Vec<String>, reply: smol::channel::Sender<io::Result<()>> },
    ResourceHeader { url: String, context: ResourceContext, reply: smol::channel::Sender<io::Result<String>> },
    ResourceReceive { url: String, context: ResourceContext, values: Vec<String>, reply: smol::channel::Sender<io::Result<()>> },
}

pub(super) struct Owner { send: smol::channel::Sender<Operation> }
pub(super) struct Actor { jar: cookies::StagedCookieJar, receive: smol::channel::Receiver<Operation> }
impl Owner {
    pub(super) fn new(rows: Vec<CanonicalCookie>) -> (Self, Actor) {
        let (send, receive) = smol::channel::bounded(super::MAX_ACTIVE_REQUESTS);
        (Self { send }, Actor { jar: cookies::StagedCookieJar::from_stored(rows), receive })
    }
    pub(super) async fn cookie_list(&self, query: super::native_service::cookie_list::Query) -> io::Result<cookies::CookieList> {
        let (reply, result) = smol::channel::bounded(1);
        self.send.send(Operation::CookieList { query, reply }).await.map_err(|_| protocol("cookie owner closed"))?;
        result.recv().await.map_err(|_| protocol("cookie owner closed"))?
    }
    pub(super) async fn header(&self, url: &str) -> io::Result<String> {
        let (reply, result) = smol::channel::bounded(1);
        self.send.send(Operation::Header { url: url.to_owned(), reply }).await.map_err(|_| protocol("cookie owner closed"))?;
        result.recv().await.map_err(|_| protocol("cookie owner closed"))?
    }
    pub(super) async fn receive(&self, url: &str, values: Vec<String>) -> io::Result<()> {
        let (reply, result) = smol::channel::bounded(1);
        self.send.send(Operation::Receive { url: url.to_owned(), values, reply }).await.map_err(|_| protocol("cookie owner closed"))?;
        result.recv().await.map_err(|_| protocol("cookie owner closed"))?
    }
    pub(super) async fn resource_header(&self, url: &str, context: ResourceContext) -> io::Result<String> {
        let (reply, result) = smol::channel::bounded(1);
        self.send.send(Operation::ResourceHeader { url: url.to_owned(), context, reply }).await.map_err(|_| protocol("cookie owner closed"))?;
        result.recv().await.map_err(|_| protocol("cookie owner closed"))?
    }
    pub(super) async fn resource_receive(&self, url: &str, context: ResourceContext, values: Vec<String>) -> io::Result<()> {
        let (reply, result) = smol::channel::bounded(1);
        self.send.send(Operation::ResourceReceive { url: url.to_owned(), context, values, reply }).await.map_err(|_| protocol("cookie owner closed"))?;
        result.recv().await.map_err(|_| protocol("cookie owner closed"))?
    }
}
impl Actor {
    pub(super) async fn run(mut self, socket: std::rc::Rc<Socket>) {
        while let Ok(operation) = self.receive.recv().await {
            match operation {
                Operation::CookieList { query, reply } => {
                    let result = match self.jar.cookie_list(&query.url, &query.options, query.partitions) {
                        Ok(pending) => persist(&socket, pending).await,
                        Err(error) => Err(io::Error::other(error)),
                    };
                    let _ = reply.send(result).await;
                }
                Operation::Header { url, reply } => {
                    let result = match self.jar.navigation_header(&url) {
                        Ok(pending) => persist(&socket, pending).await,
                        Err(error) => Err(io::Error::other(error)),
                    };
                    // Cancellation may discard the reply; the persistence operation still completes.
                    let _ = reply.send(result).await;
                }
                Operation::ResourceHeader { url, context, reply } => {
                    let context = context.into();
                    let result = match self.jar.resource_header(&url, &context) {
                        Ok(pending) => persist(&socket, pending).await,
                        Err(error) => Err(io::Error::other(error)),
                    };
                    let _ = reply.send(result).await;
                }
                Operation::ResourceReceive { url, context, values, reply } => {
                    let context = context.into();
                    let mut result = Ok(());
                    for value in values {
                        result = match self.jar.set_from_resource(&url, &value, &context) {
                            Ok(pending) => persist(&socket, pending).await.map(|_| ()),
                            Err(error) => Err(io::Error::other(error)),
                        };
                        if result.is_err() { break; }
                    }
                    let _ = reply.send(result).await;
                }
                Operation::Receive { url, values, reply } => {
                    let mut result = Ok(());
                    for value in values {
                        result = match self.jar.set_from_navigation(&url, &value) {
                            Ok(pending) => persist(&socket, pending).await.map(|_| ()),
                            Err(error) => Err(io::Error::other(error)),
                        };
                        if result.is_err() { break; }
                    }
                    // Cancellation may discard the reply; the persistence operation still completes.
                    let _ = reply.send(result).await;
                }
            }
        }
    }
}

async fn persist<T>(socket: &Socket, pending: cookies::PendingCookieOperation<'_, T>) -> io::Result<T> {
    if pending.changes().is_empty() { return Ok(pending.acknowledge_persisted()); }
    let sequence = socket.cookie_sequence.get().checked_add(1).ok_or_else(|| protocol("cookie sequence exhausted"))?;
    socket.cookie_sequence.set(sequence);
    let (send, receive) = smol::channel::bounded(1);
    if socket.cookie_ack.borrow_mut().replace((sequence, send)).is_some() { return Err(protocol("cookie persistence already pending")); }
    let changes = pending.changes().iter().map(Change::from).collect();
    if let Err(error) = send_bounded(socket, &ServerMessage::CookiePersist { sequence, changes }).await {
        socket.cookie_ack.borrow_mut().take();
        return Err(error);
    }
    let committed = receive.recv().await.map_err(|_| protocol("cookie persistence disconnected"))?;
    if !committed { return Err(protocol("cookie persistence failed")); }
    Ok(pending.acknowledge_persisted())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwinding_joins_both_starting_and_open_profile_workers() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        for starting in [true, false] {
            let finished = Arc::new(AtomicBool::new(false));
            let observed = Arc::clone(&finished);
            let result = std::panic::catch_unwind(move || {
                let cleanup = BrowserStoreCleanup::default();
                let (commands, incoming) = smol::channel::bounded::<StoreCommand>(1);
                let worker = std::thread::spawn(move || {
                    let _ = incoming.recv_blocking();
                    observed.store(true, Ordering::SeqCst);
                });
                if starting {
                    let (_ready, opened) = smol::channel::bounded(1);
                    let _store = StartingBrowserStore { commands: Some(commands), opened, thread: Some(worker), cleanup: Some(cleanup.clone()) };
                    panic!("exercise startup unwind");
                }
                let _store = BrowserStore { commands, thread: Some(worker), close_reply: None, close_result: None, joining: None, cleanup: cleanup.clone() };
                panic!("exercise store unwind");
            });
            assert!(result.is_err());
            assert!(finished.load(Ordering::SeqCst), "supervisor must join the worker during unwind");
        }
    }

    #[test]
    fn profile_open_failure_is_reported_and_joined() {
        let root = std::env::var_os("TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir)
            .join(format!("cookie-profile-start-error-{}", std::process::id()));
        std::fs::write(&root, b"not a directory").unwrap();
        let config = profile_cookies::StoreConfig::new(profile_cookies::SessionCookies::Restore, None);
        let cleanup = BrowserStoreCleanup::default();
        let mut starting = BrowserStore::start(root.join("Cookies"), config, &cleanup).unwrap();
        assert!(smol::block_on(starting.ready()).is_err());
        drop(starting);
        smol::block_on(cleanup.finish()).unwrap();
        std::fs::remove_file(root).unwrap();
    }

    #[test]
    fn cancelled_startup_hands_the_worker_to_owned_cleanup() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};
        let (commands, incoming) = smol::channel::bounded(1);
        let (ready, opened) = smol::channel::bounded(1);
        let owner = BrowserStoreCleanup::default();
        let (release, blocked) = std::sync::mpsc::sync_channel::<()>(1);
        let worker = std::thread::spawn(move || {
            let _inputs = (incoming, ready);
            blocked.recv().unwrap();
        });
        let mut starting = StartingBrowserStore { commands: Some(commands), opened, thread: Some(worker), cleanup: Some(owner.clone()) };
        {
            let mut wait = std::pin::pin!(starting.ready());
            let mut context = Context::from_waker(Waker::noop());
            assert!(matches!(wait.as_mut().poll(&mut context), Poll::Pending));
        }
        drop(starting);
        release.send(()).unwrap();
        smol::block_on(owner.finish()).unwrap();
    }

    #[test]
    fn cancelled_close_does_not_join_on_the_calling_thread() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};
        use std::time::Duration;
        let (commands, incoming) = smol::channel::bounded(1);
        let (release, blocked) = std::sync::mpsc::sync_channel::<()>(1);
        let worker = std::thread::spawn(move || { let _receiver = incoming; blocked.recv().unwrap(); });
        let cleanup_owner = BrowserStoreCleanup::default();
        let mut store = BrowserStore { commands, thread: Some(worker), close_reply: None, close_result: None, joining: None, cleanup: cleanup_owner.clone() };
        {
            let mut close = std::pin::pin!(store.close());
            let mut context = Context::from_waker(Waker::noop());
            assert!(matches!(close.as_mut().poll(&mut context), Poll::Pending));
        }
        let (dropped, observed) = std::sync::mpsc::sync_channel(1);
        let watchdog = std::thread::spawn(move || {
            let timely = observed.recv_timeout(Duration::from_secs(5)).is_ok();
            release.send(()).unwrap();
            timely
        });
        drop(store);
        dropped.send(()).unwrap();
        assert!(watchdog.join().unwrap(), "dropping a cancelled close blocked on the profile thread");
        smol::block_on(cleanup_owner.finish()).unwrap();
    }

    #[test]
    fn cancelled_close_can_resume_and_join_the_same_worker() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};
        let (commands, incoming) = smol::channel::bounded(1);
        let (release, blocked) = std::sync::mpsc::sync_channel::<()>(1);
        let worker = std::thread::spawn(move || {
            blocked.recv().unwrap();
            let StoreCommand::Close(reply) = incoming.recv_blocking().unwrap() else { panic!("expected close") };
            reply.try_send(Ok(())).unwrap();
        });
        let cleanup_owner = BrowserStoreCleanup::default();
        let mut store = BrowserStore { commands, thread: Some(worker), close_reply: None, close_result: None, joining: None, cleanup: cleanup_owner.clone() };
        {
            let mut close = std::pin::pin!(store.close());
            let mut context = Context::from_waker(Waker::noop());
            assert!(matches!(close.as_mut().poll(&mut context), Poll::Pending));
        }
        release.send(()).unwrap();
        smol::block_on(store.close()).unwrap();
        assert!(store.thread.is_none());
        drop(store);
        smol::block_on(cleanup_owner.finish()).unwrap();
    }

    #[test]
    fn startup_bounds_repeated_chunks_and_rejects_partial_seals() {
        let mut owner = cookies::StagedCookieJar::from_stored(Vec::new());
        let pending = owner.set_from_navigation("https://forms.test/", "part=one; Secure; Max-Age=3600").unwrap();
        let cookies::CookieChange::Add(cookie) = &pending.changes()[0] else { panic!("expected persistent cookie") };
        let mut row = CookieRow::from(cookie);
        row.value = "x".repeat(4_000);
        let size = row.footprint().unwrap();
        let total = size * 1_100;
        assert!(total > 4 * 1024 * 1024);
        let mut bootstrap = Bootstrap::new(1_100, total).unwrap();
        let chunk = vec![row.clone(); 100];
        assert!(bootstrap.finish().is_err());
        for _ in 0..11 { bootstrap.accept(&chunk).unwrap(); }
        bootstrap.finish().unwrap();
        assert!(bootstrap.accept(&chunk).is_err());
        assert!(Bootstrap::new(MAX_PROFILE_ROWS + 1, 0).is_err());
        assert!(Bootstrap::new(0, MAX_PROFILE_BYTES + 1).is_err());
    }

    #[test]
    fn private_cookie_row_round_trips_partition_key_and_rejects_unknown_enums() {
        let mut owner = cookies::StagedCookieJar::from_stored(Vec::new());
        let pending = owner.set_from_navigation("https://forms.test/", "part=one; Secure; Partitioned; Max-Age=3600").unwrap();
        let cookies::CookieChange::Add(cookie) = &pending.changes()[0] else { panic!("expected persistent cookie") };
        let bytes = serde_json_lenient::to_vec(&CookieRow::from(cookie)).unwrap();
        let row: CookieRow = serde_json_lenient::from_slice(&bytes).unwrap();
        assert_eq!(CanonicalCookie::try_from(row).unwrap(), *cookie);
        let mut row = CookieRow::from(cookie);
        row.priority = 42;
        assert!(CanonicalCookie::try_from(row).is_err());
    }
}
