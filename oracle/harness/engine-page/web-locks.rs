//! Browser arbitration for the renderer agents in one profile.

use std::cell::RefCell;
use std::num::NonZeroU32;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};

use smol::channel::{self, Receiver, Sender};
use smol::stream::Stream;
use web_protocol::{LockCommand, LockMode, LockNotice, StorageResult};

use crate::browser::Document;
use crate::storage::PageReply;

const MAX_ENTRIES: usize = 512;
const PER_RENDERER: usize = 64;

#[derive(Clone, Default)]
pub(crate) struct Managers(Rc<RefCell<Queue>>);

pub(crate) struct Client {
    managers: Managers,
    notices: Sender<LockNotice>,
    incoming: Pin<Box<Receiver<LockNotice>>>,
}

struct Entry {
    origin: String,
    name: Vec<u16>,
    label: Vec<u16>,
    number: NonZeroU32,
    notices: Sender<LockNotice>,
    shared: bool,
    held: bool,
}

impl Entry {
    fn matches(&self, owner: &Sender<LockNotice>, number: NonZeroU32) -> bool {
        self.number == number && self.notices.same_channel(owner)
    }

    fn same_resource(&self, other: &Self) -> bool {
        self.origin == other.origin && self.name == other.name
    }

    fn blocked_by(&self, earlier: &[Self]) -> bool {
        earlier.iter().any(|item| self.same_resource(item) && !(item.shared && self.shared))
    }
}

#[derive(Default)]
struct Queue(Vec<Entry>);

impl Queue {
    fn grant_waiters(&mut self) {
        for i in 0..self.0.len() {
            let (earlier, rest) = self.0.split_at_mut(i);
            let entry = &mut rest[0];
            if !entry.held && !entry.blocked_by(earlier) {
                entry.held = entry.notices.try_send(LockNotice::Grant(entry.number)).is_ok();
            }
        }
    }

    fn remove(&mut self, matches: impl Fn(&Entry) -> bool) -> bool {
        let before = self.0.len();
        self.0.retain(|item| !matches(item));
        if self.0.len() == before { return false; }
        self.grant_waiters();
        true
    }

    fn enqueue(&mut self, entry: Entry, mode: LockMode) -> Result<PageReply, StorageResult> {
        if self.0.iter().any(|item| item.matches(&entry.notices, entry.number)) {
            return Err(StorageResult::Denied);
        }
        if matches!(mode, LockMode::TryExclusive | LockMode::TryShared) && entry.blocked_by(&self.0) {
            return Ok(PageReply::Text(None));
        }
        let owned = self.0.iter().filter(|item| item.notices.same_channel(&entry.notices)).count();
        // Reserve a grant and a possible displacement for every admitted request.
        if self.0.len() >= MAX_ENTRIES || entry.notices.len() + 2 * (owned + 1) > 2 * PER_RENDERER {
            return Err(StorageResult::Limit);
        }
        if mode == LockMode::Steal {
            self.0.retain(|item| {
                if !item.held || !item.same_resource(&entry) { return true; }
                let _ = item.notices.try_send(LockNotice::Stolen(item.number));
                false
            });
            self.0.insert(0, entry);
        } else {
            self.0.push(entry);
        }
        self.grant_waiters();
        Ok(PageReply::Done(None))
    }

    fn snapshot(&self, origin: &str) -> Vec<u16> {
        // The protocol bounds each name at 2048 units and each client label at 128.
        let mut text = Vec::new();
        for item in self.0.iter().filter(|item| item.origin == origin) {
            text.extend([u16::from(item.held), u16::from(item.shared), item.name.len() as u16, item.label.len() as u16]);
            text.extend_from_slice(&item.name);
            text.extend_from_slice(&item.label);
        }
        text
    }
}

impl Client {
    pub(crate) fn new(managers: Managers) -> Self {
        let (notices, incoming) = channel::bounded(2 * PER_RENDERER);
        Self { managers, notices, incoming: Box::pin(incoming) }
    }

    pub(crate) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<LockNotice>> {
        self.incoming.as_mut().poll_next(cx)
    }

    pub(crate) fn handle(&self, document: &Document, command: LockCommand, text: Vec<u16>)
        -> Result<PageReply, StorageResult>
    {
        let origin = match document {
            Document::Extension(package) => format!("chrome-extension://{}", package.id),
            Document::Network(doc) if matches!(doc.url.scheme(), "http" | "https") => doc.url.origin().ascii_serialization(),
            _ => return Err(StorageResult::Denied),
        };
        self.dispatch(origin, command, text)
    }

    fn dispatch(&self, origin: String, command: LockCommand, mut text: Vec<u16>) -> Result<PageReply, StorageResult> {
        let mut queue = self.managers.0.borrow_mut();
        match command {
            LockCommand::Acquire { number, mode, name_bytes, .. } => {
                let label = text.split_off(name_bytes as usize / 2);
                if text.first() == Some(&u16::from(b'-')) { return Err(StorageResult::Denied); }
                let shared = matches!(mode, LockMode::Shared | LockMode::TryShared);
                let entry = Entry {
                    origin, name: text, label, number, notices: self.notices.clone(), shared, held: false,
                };
                return queue.enqueue(entry, mode);
            }
            LockCommand::Release(number) => {
                queue.remove(|item| item.held && item.matches(&self.notices, number));
            }
            LockCommand::Abort(number) => {
                if !queue.remove(|item| !item.held && item.matches(&self.notices, number)) {
                    return Ok(PageReply::Text(None));
                }
            }
            LockCommand::Retire { .. } => {
                queue.remove(|item| item.notices.same_channel(&self.notices) && item.label == text);
            }
            LockCommand::Query => return Ok(PageReply::Text(Some(queue.snapshot(&origin)))),
        }
        Ok(PageReply::Done(None))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.managers.0.borrow_mut().remove(|item| item.notices.same_channel(&self.notices));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use LockCommand::{Abort, Acquire, Query, Release, Retire};
    use LockMode::{Exclusive, Shared, Steal, TryExclusive, TryShared};
    use LockNotice::{Grant, Stolen};

    const A: NonZeroU32 = NonZeroU32::MIN;
    const B: NonZeroU32 = NonZeroU32::MAX;
    const SITE: &str = "https://shop.test";

    fn ask(client: &Client, mode: LockMode, number: NonZeroU32) -> Result<PageReply, StorageResult> {
        let command = Acquire { number, mode, name_bytes: 2, client_bytes: 2 };
        client.dispatch(SITE.into(), command, vec![0xd800, 33])
    }

    #[test]
    fn closing_each_reader_advances_the_writer_before_later_readers() {
        let managers = Managers::default();
        let one = Client::new(managers.clone());
        let two = Client::new(managers.clone());
        let next = Client::new(managers);
        ask(&one, Shared, A).unwrap();
        ask(&two, TryShared, A).unwrap();
        assert_eq!(one.incoming.try_recv(), Ok(Grant(A)));
        assert_eq!(two.incoming.try_recv(), Ok(Grant(A)));
        assert!(matches!(ask(&one, Exclusive, A), Err(StorageResult::Denied)));
        assert!(matches!(ask(&next, TryExclusive, A), Ok(PageReply::Text(None))));
        ask(&next, Exclusive, A).unwrap();
        assert!(matches!(ask(&next, TryShared, B), Ok(PageReply::Text(None))));
        ask(&next, Shared, B).unwrap();
        drop(one);
        next.dispatch(SITE.into(), Release(A), vec![]).unwrap();
        assert!(next.incoming.is_empty());
        let held = [1, 1, 1, 1, 0xd800, 33];
        let pending = [0, 0, 1, 1, 0xd800, 33];
        let later = [0, 1, 1, 1, 0xd800, 33];
        let Ok(PageReply::Text(Some(snapshot))) = next.dispatch(SITE.into(), Query, vec![]) else { panic!() };
        assert_eq!(snapshot, [held, pending, later].concat());
        assert!(matches!(next.dispatch("https://other.test".into(), Query, vec![]),
            Ok(PageReply::Text(Some(result))) if result.is_empty()));
        drop(two);
        assert_eq!(next.incoming.try_recv(), Ok(Grant(A)));
        assert!(matches!(next.dispatch(SITE.into(), Abort(A), vec![]), Ok(PageReply::Text(None))));
        next.dispatch(SITE.into(), Release(A), vec![]).unwrap();
        assert_eq!(next.incoming.try_recv(), Ok(Grant(B)));
    }

    #[test]
    fn agent_scoped_retirement_abort_and_steal_preserve_queued_peers() {
        let managers = Managers::default();
        let owner = Client::new(managers.clone());
        let waiter = Client::new(managers.clone());
        let other = Client::new(managers);
        ask(&owner, Exclusive, A).unwrap();
        ask(&waiter, Exclusive, A).unwrap();
        ask(&other, Exclusive, A).unwrap();
        assert!(matches!(other.dispatch(SITE.into(), Abort(A), vec![]), Ok(PageReply::Done(None))));
        ask(&other, Steal, B).unwrap();
        assert_eq!(owner.incoming.try_recv(), Ok(Grant(A)));
        assert_eq!(owner.incoming.try_recv(), Ok(Stolen(A)));
        assert_eq!(other.incoming.try_recv(), Ok(Grant(B)));
        owner.dispatch(SITE.into(), Release(A), vec![]).unwrap();
        assert!(waiter.incoming.is_empty());
        other.dispatch(SITE.into(), Retire { client_bytes: 2 }, vec![33]).unwrap();
        assert_eq!(waiter.incoming.try_recv(), Ok(Grant(A)));
    }

    #[test]
    fn stalled_consumer_cannot_accumulate_unbounded_lock_notices() {
        let client = Client::new(Managers::default());
        for _ in 0..2 * PER_RENDERER - 1 {
            ask(&client, Exclusive, A).unwrap();
            client.dispatch(SITE.into(), Release(A), vec![]).unwrap();
        }
        assert!(matches!(ask(&client, Exclusive, B), Err(StorageResult::Limit)));
        assert!(client.managers.0.borrow().0.is_empty());
    }
}
