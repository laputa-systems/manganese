//! Private, bounded persistence handoff for the experimental network cookie owner.

use std::io;
use serde::{Deserialize, Serialize};
use profile_cookies::{CanonicalCookie, ChromeTime, PartitionKey, Priority, SameSite, SourceScheme, SourceType};

use super::{ClientMessage, ServerMessage, Socket, protocol};

// The bound applies to the encoded message, including JSON escaping and metadata.
const MAX_COOKIE_MESSAGE: usize = 4 * 1024 * 1024;
pub(super) const MAX_STARTUP_MESSAGE: usize = 64 * 1024;
pub(super) const MAX_STARTUP_ROWS: usize = 128;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct CookieRow {
    name: String, value: String, domain: String, path: String,
    creation: i64, expiry: i64, access: i64, update: i64,
    secure: bool, http_only: bool, same_site: i64, priority: i64,
    partition: Option<(String, bool)>, scheme: i64, port: i32, source: i64,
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

#[derive(Serialize, Deserialize)]
pub(crate) enum Change { Add(CookieRow), Delete(CookieRow), UpdateAccess(CookieRow) }

impl From<&cookies::CookieChange> for Change {
    fn from(change: &cookies::CookieChange) -> Self {
        match change { cookies::CookieChange::Add(c) => Self::Add(c.into()), cookies::CookieChange::Delete(c) => Self::Delete(c.into()),
            cookies::CookieChange::UpdateAccess(c) => Self::UpdateAccess(c.into()) }
    }
}

#[cfg(test)]
enum StoreCommand {
    Load(smol::channel::Sender<io::Result<Vec<CanonicalCookie>>>),
    Apply(Vec<cookies::CookieChange>, smol::channel::Sender<io::Result<()>>),
    Close(smol::channel::Sender<io::Result<()>>),
}

/// The sole browser-side SQLite owner; commands are bounded and execute in order.
#[cfg(test)]
pub(super) struct BrowserStore {
    commands: smol::channel::Sender<StoreCommand>,
    thread: Option<std::thread::JoinHandle<()>>,
}
#[cfg(test)]
impl BrowserStore {
    pub(super) fn open(path: std::path::PathBuf, config: profile_cookies::StoreConfig) -> io::Result<Self> {
        let (commands, incoming) = smol::channel::bounded(1);
        let (ready, opened) = std::sync::mpsc::sync_channel(1);
        let thread = std::thread::Builder::new().name("cookie-profile".into()).spawn(move || {
            let mut store = match profile_cookies::CookieStore::open(&path, config) {
                Ok(store) => { let _ = ready.send(Ok(())); store }
                Err(error) => { let _ = ready.send(Err(io::Error::other(error))); return; }
            };
            while let Ok(command) = incoming.recv_blocking() {
                match command {
                    StoreCommand::Load(reply) => {
                        let result = store.load().map(|loaded| loaded.cookies).map_err(io::Error::other);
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
                }
            }
            // Fallback cleanup when the browser abandons the owner.
        })?;
        match opened.recv() {
            Ok(Ok(())) => Ok(Self { commands, thread: Some(thread) }),
            Ok(Err(error)) => { let _ = thread.join(); Err(error) }
            Err(_) => { let _ = thread.join(); Err(protocol("cookie profile worker failed to start")) }
        }
    }
    pub(super) async fn close(mut self) -> io::Result<()> {
        let (reply, result) = smol::channel::bounded(1);
        self.commands.send(StoreCommand::Close(reply)).await.map_err(|_| protocol("cookie profile worker closed"))?;
        let closed = result.recv().await.map_err(|_| protocol("cookie profile worker closed"))?;
        self.commands.close();
        let thread = self.thread.take().ok_or_else(|| protocol("cookie profile worker already joined"))?;
        let joined = smol::unblock(move || thread.join()).await;
        joined.map_err(|_| protocol("cookie profile worker panicked"))?;
        closed
    }
    pub(super) async fn initialize(&self, socket: &Socket) -> io::Result<()> {
        let (reply, result) = smol::channel::bounded(1);
        self.commands.send(StoreCommand::Load(reply)).await.map_err(|_| protocol("cookie profile worker closed"))?;
        let rows = result.recv().await.map_err(|_| protocol("cookie profile worker closed"))??;
        socket.send(&ClientMessage::CookieOwnerStart).await?;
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
    pub(super) async fn apply(&self, socket: &Socket, sequence: u64, changes: Vec<Change>) -> io::Result<()> {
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
impl Drop for BrowserStore {
    fn drop(&mut self) {
        self.commands.close();
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
    }
}

async fn send_bounded(socket: &Socket, message: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json_lenient::to_vec(message).map_err(io::Error::other)?;
    if bytes.len() > MAX_COOKIE_MESSAGE { return Err(protocol("cookie persistence message exceeds limit")); }
    socket.send(message).await
}

enum Operation {
    Header { url: String, reply: smol::channel::Sender<io::Result<String>> },
    Receive { url: String, values: Vec<String>, reply: smol::channel::Sender<io::Result<()>> },
}

pub(super) struct Owner { send: smol::channel::Sender<Operation> }
pub(super) struct Actor { jar: cookies::StagedCookieJar, receive: smol::channel::Receiver<Operation> }
impl Owner {
    pub(super) fn new(rows: Vec<CanonicalCookie>) -> (Self, Actor) {
        let (send, receive) = smol::channel::bounded(super::MAX_ACTIVE_REQUESTS);
        (Self { send }, Actor { jar: cookies::StagedCookieJar::from_stored(rows), receive })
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
}
impl Actor {
    pub(super) async fn run(mut self, socket: std::rc::Rc<Socket>) {
        while let Ok(operation) = self.receive.recv().await {
            match operation {
                Operation::Header { url, reply } => {
                    let result = match self.jar.navigation_header(&url) {
                        Ok(pending) => persist(&socket, pending).await,
                        Err(error) => Err(io::Error::other(error)),
                    };
                    // Cancellation may discard the reply; the persistence operation still completes.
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
