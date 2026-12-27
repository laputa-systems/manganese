//! Copy the worker's light DOM, preserving node identity across inspections.
use std::collections::BTreeMap;
use std::ffi::{c_int, c_void};
use std::num::NonZeroU32;
use web_protocol::{Changes, Failure, FromPage, MAX_DOM, MAX_HEAP_BYTES, MAX_LISTENERS, MAX_NODES,
    Node, NodeKind, ToPage, decode_changes, decode_snapshot, encode_changes, encode_snapshot};

use super::{Browser, Host, Reply, ResultOf};
use crate::Span;

#[repr(C)]
struct Record {
    id: i64,
    parent: i64,
    kind: u16,
    name: Span,
    value: Span,
}

type Visit = unsafe extern "C" fn(*mut c_void, &Record) -> bool;

unsafe extern "C" {
    unsafe fn lb_snapshot(page: *mut c_void, context: *mut c_void, visit: Visit) -> c_int;
    unsafe fn lb_versions(page: *mut c_void, tree: &mut u64, text: &mut u64) -> c_int;
    unsafe fn lb_heap(page: *mut c_void, used: &mut usize, allocated: &mut usize) -> c_int;
    unsafe fn lb_counters(page: *mut c_void, nodes: &mut usize, listeners: &mut usize) -> c_int;
}

#[derive(Default)]
pub(super) struct Tree {
    keys: BTreeMap<i64, NonZeroU32>,
    baseline: Option<(u64, u64)>,
}

struct Snapshot<'a> {
    keys: &'a mut BTreeMap<i64, NonZeroU32>,
    positions: BTreeMap<i64, u32>,
    nodes: Vec<Node>,
    remaining: usize,
}

impl Snapshot<'_> {
    fn push(&mut self, record: &Record, name: String, value: String) -> Option<()> {
        if record.kind == 2 {
            let last = self.nodes.last_mut()?;
            if self.keys.get(&record.id) != Some(&last.key) { return None; }
            let NodeKind::Element { attributes, .. } = &mut last.kind else { return None; };
            if attributes.len() == 64 { return None; }
            attributes.push((name, value));
            return Some(());
        }
        if self.nodes.len() == MAX_NODES { return None; }
        let position = self.nodes.len() as u32;
        if self.positions.insert(record.id, position).is_some() { return None; }
        let parent = *self.positions.get(&record.parent)?;
        let next = NonZeroU32::new(self.keys.len() as u32 + 1)?;
        let key = match self.keys.entry(record.id) {
            std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                if next.get() as usize > MAX_NODES { return None; }
                *entry.insert(next)
            }
        };
        let kind = match record.kind {
            1 => NodeKind::Element { tag: name, attributes: Vec::new() },
            3 => NodeKind::Text(value),
            8 => NodeKind::Comment(value),
            9 => NodeKind::Document,
            10 => NodeKind::Doctype,
            _ => return None,
        };
        self.nodes.push(Node { key, parent, kind });
        Some(())
    }
}

unsafe extern "C" fn visit(context: *mut c_void, record: &Record) -> bool {
    // SAFETY: read_document lends the snapshot exclusively until lb_snapshot returns.
    let snapshot = unsafe { &mut *context.cast::<Snapshot<'_>>() };
    let mut copy = |span: &Span| -> Option<String> {
        snapshot.remaining = snapshot.remaining.checked_sub(span.size)?;
        if span.size == 0 { return Some(String::new()); }
        if span.data.is_null() { return None; }
        // SAFETY: the traversal lends each nonempty string for this callback.
        let bytes = unsafe { std::slice::from_raw_parts(span.data, span.size) };
        std::str::from_utf8(bytes).ok().map(str::to_owned)
    };
    let (Some(name), Some(value)) = (copy(&record.name), copy(&record.value)) else { return false; };
    snapshot.push(record, name, value).is_some()
}

impl Host {
    fn versions(&self) -> Result<(u64, u64), Failure> {
        let mut stamps = (0, 0);
        // SAFETY: the live document is on its owning thread with distinct writable outputs.
        if unsafe { lb_versions(self.page, &mut stamps.0, &mut stamps.1) } != 0 { return Err(Failure::Internal); }
        Ok(stamps)
    }

    pub(super) fn read_document(&mut self, request: ToPage) -> Result<Reply, Failure> {
        let id = request.id();
        let mut counts = (0, 0);
        let message = match request {
            ToPage::HeapUsage { .. } => {
                // SAFETY: only the page thread reads its heap and owns both output slots.
                if unsafe { lb_heap(self.page, &mut counts.0, &mut counts.1) } != 0 { return Err(Failure::Internal); }
                if counts.0 > counts.1 || counts.1 > MAX_HEAP_BYTES as usize { return Err(Failure::Limit); }
                FromPage::HeapUsage { id, used: counts.0 as u32, allocated: counts.1 as u32 }
            }
            ToPage::Counters { .. } => {
                // SAFETY: the open page and outputs remain live and exclusive during traversal.
                if unsafe { lb_counters(self.page, &mut counts.0, &mut counts.1) } != 0 { return Err(Failure::Internal); }
                if !(1..=MAX_NODES).contains(&counts.0) || counts.1 > MAX_LISTENERS as usize { return Err(Failure::Limit); }
                FromPage::Counters { id, nodes: counts.0 as u32, listeners: counts.1 as u32 }
            }
            ToPage::ObserveChanges { .. } | ToPage::Snapshot { .. } => {
                let observe = matches!(request, ToPage::ObserveChanges { .. });
                if observe { self.tree.baseline = None; }
                let prior = self.tree.keys.len();
                let mut snapshot = Snapshot {
                    keys: &mut self.tree.keys, positions: BTreeMap::new(), nodes: Vec::new(), remaining: MAX_DOM,
                };
                // SAFETY: the traversal is synchronous. The callback copies data and never enters the VM.
                let status = unsafe { lb_snapshot(self.page, std::ptr::from_mut(&mut snapshot).cast(), visit) };
                let data = if status == 0 { encode_snapshot(&snapshot.nodes).ok() } else { None };
                let Some(data) = data else {
                    snapshot.keys.retain(|_, key| key.get() as usize <= prior);
                    return Err(Failure::Unsupported);
                };
                if observe { self.tree.baseline = Some(self.versions()?); }
                return Ok((FromPage::Snapshot { id, bytes: data.len() as u32 }, Some(data)));
            }
            ToPage::DrainChanges { .. } => {
                let changes = match self.tree.baseline {
                    None => Changes::Disabled,
                    Some(stamps) if self.versions()? == stamps => Changes::Batch(Vec::new()),
                    Some(_) => {
                        self.tree.baseline = None;
                        Changes::Overflow
                    }
                };
                let data = encode_changes(&changes).map_err(|_| Failure::Internal)?;
                return Ok((FromPage::Changes { id, bytes: data.len() as u32 }, Some(data)));
            }
            ToPage::DisableChanges { .. } => {
                self.tree.baseline = None;
                FromPage::ChangesDisabled { id }
            }
            _ => return Err(Failure::Unsupported),
        };
        Ok((message, None))
    }
}

impl Browser {
    fn drain(&mut self) -> ResultOf<Changes> {
        let reply = self.exchange(ToPage::DrainChanges { id: self.next_id }, None)?;
        let (FromPage::Changes { .. }, Some(data)) = reply else { return Err("no change state".into()); };
        Ok(decode_changes(&data)?)
    }

    pub(super) fn check_tree(&mut self) -> ResultOf<()> {
        let reply = self.exchange(ToPage::HeapUsage { id: self.next_id }, None)?;
        let (FromPage::HeapUsage { used, allocated, .. }, None) = reply else { return Err("no heap usage".into()); };
        if used == 0 || used > allocated { return Err("bad heap usage".into()); }
        let counters = self.exchange(ToPage::Counters { id: self.next_id }, None)?;
        let (FromPage::Counters { nodes, listeners: 0, .. }, None) = counters else { return Err("bad counters".into()); };
        let baseline = self.exchange(ToPage::ObserveChanges { id: self.next_id }, None)?;
        let (FromPage::Snapshot { .. }, Some(data)) = baseline else { return Err("no baseline".into()); };
        let before = decode_snapshot(&data)?;
        if before.len() != nodes as usize || self.drain()? != Changes::Batch(Vec::new()) {
            return Err("unstable baseline".into());
        }
        self.evaluate("document.querySelector('p').setAttribute('data-x', 'λ'); 'changed'", "changed")?;
        let reply = self.exchange(ToPage::Snapshot { id: self.next_id }, None)?;
        let (FromPage::Snapshot { .. }, Some(data)) = reply else { return Err("no snapshot".into()); };
        let after = decode_snapshot(&data)?;
        if !before.iter().map(|n| n.key).eq(after.iter().map(|n| n.key))
            || !after.iter().any(|n| matches!(&n.kind, NodeKind::Element { tag, attributes }
                if tag == "p" && attributes == &[("data-x".into(), "λ".into())]))
            || self.drain()? != Changes::Overflow || self.drain()? != Changes::Disabled {
            return Err("missed document change".into());
        }
        self.evaluate("document.querySelector('p').removeAttribute('data-x'); 'restored'", "restored")?;
        println!("Heap: {used}/{allocated} bytes, {nodes} nodes, stable keys and invalidation");
        Ok(())
    }
}
