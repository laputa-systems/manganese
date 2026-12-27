use std::fmt;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Weak;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use profile_sessions::{SessionHistory, SessionHistoryEntry, WindowBounds};
use crate::handler::SessionSink;

const MAX_SESSION_HISTORY_BYTES: usize = 1 << 20;
const MAX_NAVIGATION_ENTRIES: usize = 50;

#[derive(Clone, Copy, Debug)]
pub(crate) enum NavigationKind {
    New,
    Initial(i32),
    Reload(i32),
    Traverse(i32),
}

#[derive(Clone, Debug)]
pub(crate) struct NavigationEntry {
    pub(crate) id: i32,
    pub(crate) url: String,
    pub(crate) requested: String,
    pub(crate) title: String,
    pub(crate) transition: &'static str,
    source_index: Option<i32>,
}

#[derive(Clone, Debug)]
pub(crate) struct NavigationHistory {
    pub(crate) entries: Vec<NavigationEntry>,
    pub(crate) current: usize,
    next_id: i32,
}

impl NavigationHistory {
    fn new(url: &str) -> Self {
        Self { entries: vec![NavigationEntry { id: 1, url: url.into(), requested: url.into(),
            title: String::new(), transition: "auto_toplevel", source_index: None }],
            current: 0, next_id: 2 }
    }

    fn restore(history: SessionHistory) -> Self {
        let (restored_entries, current) = history.into_parts();
        let entries: Vec<_> = (1..).zip(restored_entries).map(|(id, entry)| NavigationEntry {
            id, requested: entry.url.clone(), url: entry.url, title: entry.title,
            transition: "reload", source_index: entry.source_index,
        }).collect();
        let next_id = entries.last().expect("a restored tab has a selected entry").id + 1;
        Self { entries, current, next_id }
    }

    fn session_history(&self) -> Option<SessionHistory> {
        let bytes = self.entries.iter().fold(0usize, |bytes, entry| {
            bytes.saturating_add(entry.url.len()).saturating_add(entry.title.len())
        });
        if bytes > MAX_SESSION_HISTORY_BYTES { return None; }
        let entries = self.entries.iter().map(|entry| SessionHistoryEntry {
            source_index: entry.source_index, url: entry.url.clone(), title: entry.title.clone(),
        }).collect();
        SessionHistory::new(entries, self.current)
    }

    fn commit(&mut self, kind: NavigationKind, url: &str, requested: &str) -> bool {
        match kind {
            NavigationKind::New => {
                let Some(next_id) = self.next_id.checked_add(1) else { return false; };
                self.entries.truncate(self.current + 1);
                self.entries.push(NavigationEntry { id: self.next_id, url: url.into(),
                    requested: requested.into(), title: String::new(), transition: "typed", source_index: None });
                self.next_id = next_id;
                if self.entries.len() > MAX_NAVIGATION_ENTRIES { self.entries.remove(0); }
                self.current = self.entries.len() - 1;
            }
            NavigationKind::Traverse(id) | NavigationKind::Reload(id) | NavigationKind::Initial(id) => {
                let Some(index) = self.entries.iter().position(|entry| entry.id == id) else { return false; };
                if !matches!(kind, NavigationKind::Traverse(_)) && index != self.current { return false; }
                self.current = index;
                self.entries[index].url = url.into();
                if matches!(kind, NavigationKind::Reload(_)) { self.entries[index].transition = "reload"; }
            }
        }
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiscoveryFilter(pub Vec<(Option<String>, bool)>);

impl DiscoveryFilter {
    pub(crate) fn matches(&self, target: &Target) -> bool {
        self.0.iter().find(|(kind, _)| kind.as_deref().is_none_or(|kind| kind == target.kind.as_str()))
            .is_some_and(|(_, exclude)| !exclude)
    }
}

struct DiscoverySubscription {
    sink: Weak<SessionSink>,
    filter: DiscoveryFilter,
    known: HashSet<String>,
}

/// Where the endpoint gets the random identifiers a browser generates: its UUID, its default
/// browser context and the targets it creates.
pub trait IdSource: Send {
    fn browser_id(&mut self) -> String;
    fn context_id(&mut self) -> String;
    fn target_id(&mut self) -> String;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    Page,
    BrowserUi,
}

impl TargetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TargetKind::Page => "page",
            TargetKind::BrowserUi => "browser_ui",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Target {
    pub id: String,
    pub kind: TargetKind,
    pub title: String,
    pub url: String,
    pub description: String,
    pub(crate) lifecycle: crate::lifecycle::Lifecycle,
    activity: u64,
    window_id: i32,
    session_namespace: String,
    pub(crate) history: NavigationHistory,
    closed: smol::channel::Receiver<()>,
    close: smol::channel::Sender<()>,
    pub(crate) attachments: Arc<AtomicUsize>,
    pub(crate) verified_chain: Option<Vec<Vec<u8>>>,
}

impl Target {
    pub(crate) fn set_title(&mut self, title: String) -> bool {
        let label = if title.is_empty() { &self.url } else { &title };
        let changed = self.title != *label;
        if changed { self.title.clone_from(label); }
        self.history.entries[self.history.current].title = title;
        changed
    }

    pub fn new(id: &str, kind: TargetKind, title: &str, url: &str) -> Self {
        let (close, closed) = smol::channel::bounded(1);
        let initial = (kind == TargetKind::Page && url == "about:blank").then(|| RandomIds.target_id());
        Self { lifecycle: crate::lifecycle::Lifecycle::new(initial), id: id.to_owned(), kind, title: title.to_owned(), url: url.to_owned(), description: String::new(), activity: 0, window_id: 1, session_namespace: RandomIds.browser_id().replace('-', "_"), history: NavigationHistory::new(url), close, closed,
            attachments: Arc::new(AtomicUsize::new(0)), verified_chain: None }
    }

    /// The persistent namespace associated with this tab.
    pub fn session_namespace(&self) -> &str { &self.session_namespace }
    pub fn window_id(&self) -> i32 { self.window_id }
    pub(crate) fn session_history(&self) -> Option<SessionHistory> { self.history.session_history() }

    pub(crate) fn closed(&self) -> smol::channel::Receiver<()> { self.closed.clone() }
    pub(crate) fn is_attached(&self) -> bool { self.attachments.load(Ordering::SeqCst) != 0 }

    /// Marks the target as last used at `activity`; larger values are more recent.
    pub fn used_at(mut self, activity: u64) -> Self {
        self.activity = activity;
        self
    }
}

pub struct Registry {
    browser_id: String,
    context_id: String,
    targets: Vec<Target>,
    clock: u64,
    ids: Box<dyn IdSource>,
    discovery: Vec<DiscoverySubscription>,
    active_window: i32,
    next_window_id: i32,
    window_bounds: std::collections::BTreeMap<i32, WindowBounds>,
    window_creation_ordinal: usize,
}

impl fmt::Debug for Registry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Registry").field("browser_id", &self.browser_id).field("targets", &self.targets).finish_non_exhaustive()
    }
}

impl Registry {
    /// A registry holding `targets` in creation order, each with the time it was last used.
    pub fn new(mut ids: Box<dyn IdSource>, browser_id: Option<String>, targets: Vec<Target>) -> Self {
        let browser_id = browser_id.unwrap_or_else(|| ids.browser_id());
        let context_id = ids.context_id();
        let clock = targets.iter().map(|target| target.activity).max().unwrap_or(0);
        let active_window = targets.iter().max_by_key(|target| target.activity).map_or(1, |target| target.window_id);
        let next_window_id = targets.iter().map(|target| target.window_id).max().unwrap_or(1);
        let windows: std::collections::BTreeSet<_> = targets.iter()
            .filter(|target| target.kind == TargetKind::Page)
            .map(Target::window_id)
            .collect();
        let mut window_bounds = std::collections::BTreeMap::new();
        for (ordinal, window) in windows.into_iter().enumerate() {
            window_bounds.insert(window, WindowBounds::default_for_ordinal(ordinal));
        }
        let window_creation_ordinal = window_bounds.len();
        Self { browser_id, context_id, targets, clock, ids, discovery: Vec::new(), active_window, next_window_id, window_bounds, window_creation_ordinal }
    }

    pub(crate) fn set_discovery(&mut self, sink: &Arc<SessionSink>, filter: Option<DiscoveryFilter>) {
        self.discovery.retain(|entry| entry.sink.strong_count() > 0);
        let index = self.discovery.iter().position(|entry| entry.sink.ptr_eq(&Arc::downgrade(sink)));
        let Some(filter) = filter else {
            if let Some(index) = index { self.discovery.remove(index); }
            return;
        };
        let index = index.unwrap_or_else(|| {
            self.discovery.push(DiscoverySubscription { sink: Arc::downgrade(sink), filter: filter.clone(), known: HashSet::new() });
            self.discovery.len() - 1
        });
        let entry = &mut self.discovery[index];
        entry.filter = filter;
        let mut targets: Vec<_> = self.targets.iter().collect();
        targets.sort_by_key(|target| target.kind == TargetKind::Page);
        for target in targets {
            if entry.filter.matches(target) && entry.known.insert(target.id.clone()) {
                sink.push(discovery_target_event("Target.targetCreated", target, &self.context_id).as_bytes());
            }
        }
    }

    pub(crate) fn publish_created(&mut self, target: &Target) {
        self.discovery.retain(|entry| entry.sink.strong_count() > 0);
        for entry in &mut self.discovery {
            if entry.filter.matches(target) && entry.known.insert(target.id.clone())
                && let Some(sink) = entry.sink.upgrade() {
                sink.push(discovery_target_event("Target.targetCreated", target, &self.context_id).as_bytes());
            }
        }
    }

    pub(crate) fn publish_changed(&mut self, id: &str) {
        let Some(target) = self.targets.iter().find(|target| target.id == id) else { return; };
        self.discovery.retain(|entry| entry.sink.strong_count() > 0);
        for entry in &self.discovery {
            if entry.known.contains(id) && entry.filter.matches(target) && let Some(sink) = entry.sink.upgrade() {
                sink.push(discovery_target_event("Target.targetInfoChanged", target, &self.context_id).as_bytes());
            }
        }
    }

    pub(crate) fn publish_detached(&mut self, target: &Target) {
        self.discovery.retain(|entry| entry.sink.strong_count() > 0);
        for entry in &self.discovery {
            if entry.known.contains(&target.id) && entry.filter.matches(target) && let Some(sink) = entry.sink.upgrade() {
                sink.push(discovery_target_event("Target.targetInfoChanged", target, &self.context_id).as_bytes());
            }
        }
    }

    pub fn browser_id(&self) -> &str {
        &self.browser_id
    }

    pub fn context_id(&self) -> &str {
        &self.context_id
    }

    pub(crate) fn session_id(&mut self) -> String {
        self.ids.target_id()
    }

    pub(crate) fn get_mut(&mut self, id: &str) -> Option<&mut Target> { self.targets.iter_mut().find(|target| target.id == id) }

    pub fn get(&self, id: &str) -> Option<&Target> {
        self.targets.iter().find(|target| target.id == id)
    }

    pub(crate) fn commit_navigation(&mut self, id: &str, lifetime: &smol::channel::Receiver<()>,
        kind: NavigationKind, url: &str, requested: &str, chain: Option<Vec<Vec<u8>>>) -> Option<(&mut Target, bool)> {
        let target = self.targets.iter_mut().find(|target| target.id == id)?;
        if target.kind != TargetKind::Page || !target.closed.same_channel(lifetime) || target.closed.is_closed() {
            return None;
        }
        if !target.history.commit(kind, url, requested) { return None; }
        let changed = target.url != url;
        target.url = url.to_owned();
        target.verified_chain = chain;
        Some((target, changed))
    }

    /// Targets in creation order.
    pub fn targets(&self) -> &[Target] {
        &self.targets
    }

    /// Targets with the most recently used first.
    pub fn by_activity(&self) -> Vec<&Target> {
        let mut targets: Vec<&Target> = self.targets.iter().collect();
        targets.sort_by_key(|target| std::cmp::Reverse(target.activity));
        targets
    }

    pub fn create(&mut self, url: &str) -> Target {
        self.create_in_window(url, self.active_window)
    }

    fn create_in_window(&mut self, url: &str, window_id: i32) -> Target {
        if !self.window_bounds.contains_key(&window_id) {
            self.window_bounds.insert(window_id, WindowBounds::default_for_ordinal(self.window_creation_ordinal));
            self.window_creation_ordinal = self.window_creation_ordinal.saturating_add(1);
        }
        self.clock += 1;
        let id = (0..1024).find_map(|_| {
            let id = self.ids.target_id();
            self.get(&id).is_none().then_some(id)
        }).expect("the identifier source provides unique target ids");
        let mut target = Target::new(&id, TargetKind::Page, "", url);
        target.activity = self.clock;
        target.window_id = window_id;
        self.targets.push(target.clone());
        target
    }

    pub fn create_window(&mut self, url: &str) -> Option<Target> {
        self.next_window_id = self.next_window_id.checked_add(1)?;
        self.active_window = self.next_window_id;
        self.window_bounds.insert(self.active_window, WindowBounds::default_for_ordinal(self.window_creation_ordinal));
        self.window_creation_ordinal = self.window_creation_ordinal.saturating_add(1);
        Some(self.create_in_window(url, self.active_window))
    }

    /// Creates a page with its previously persisted storage namespace.
    pub fn restore(&mut self, url: &str, namespace: String) -> Target {
        let target = self.create(url);
        let entry = self.get_mut(&target.id).expect("the restored target was created");
        entry.session_namespace = namespace;
        entry.clone()
    }

    pub fn restore_in_window(&mut self, url: &str, namespace: String, window_id: i32) -> Target {
        self.restore_in_window_with_bounds(url, namespace, window_id, None)
    }

    pub fn restore_in_window_with_bounds(&mut self, url: &str, namespace: String, window_id: i32, bounds: Option<WindowBounds>) -> Target {
        self.next_window_id = self.next_window_id.max(window_id);
        if !self.window_bounds.contains_key(&window_id) {
            self.window_bounds.insert(window_id, bounds.unwrap_or_else(|| WindowBounds::default_for_ordinal(self.window_creation_ordinal)));
            self.window_creation_ordinal = self.window_creation_ordinal.max(self.window_bounds.len());
        }
        let target = self.create_in_window(url, window_id);
        let entry = self.get_mut(&target.id).expect("the restored target was created");
        entry.session_namespace = namespace;
        entry.clone()
    }

    /// Restores the selected navigation and its back and forward entries into a page.
    pub fn restore_history(&mut self, history: SessionHistory, namespace: String, window_id: i32,
        bounds: Option<WindowBounds>) -> Target {
        let url = &history.selected().url;
        let target = self.restore_in_window_with_bounds(url, namespace, window_id, bounds);
        let entry = self.get_mut(&target.id).expect("the restored target was created");
        entry.history = NavigationHistory::restore(history);
        entry.clone()
    }
    pub fn active_window(&self) -> i32 { self.active_window }

    pub fn window_bounds(&self, window_id: i32) -> Option<WindowBounds> { self.window_bounds.get(&window_id).copied() }

    /// Keeps newly allocated window identifiers beyond IDs already used in a persisted session.
    pub fn reserve_window_ids_through(&mut self, id: i32) { self.next_window_id = self.next_window_id.max(id); }

    pub fn activate(&mut self, id: &str) -> bool {
        self.clock += 1;
        let clock = self.clock;
        if let Some(target) = self.targets.iter_mut().find(|target| target.id == id) {
            target.activity = clock;
            self.active_window = target.window_id;
            true
        } else { false }
    }

    pub fn close(&mut self, id: &str) -> bool {
        let removed_window = self.targets.iter().find(|target| target.id == id).map(|target| target.window_id);
        if let Some(target) = self.targets.iter().find(|target| target.id == id) {
            target.close.close();
        }
        let before = self.targets.len();
        self.targets.retain(|target| target.id != id);
        if let Some(window) = removed_window.filter(|window| !self.targets.iter().any(|target| target.window_id == *window)) {
            self.window_bounds.remove(&window);
        }
        if !self.targets.iter().any(|target| target.window_id == self.active_window)
            && let Some(target) = self.targets.iter().max_by_key(|target| target.activity) {
            self.active_window = target.window_id;
        } else if self.targets.is_empty() {
            self.active_window = 1;
        }
        self.targets.len() != before
    }

    pub(crate) fn publish_destroyed(&mut self, id: &str) {
        self.discovery.retain(|entry| entry.sink.strong_count() > 0);
        let mut event = String::from("{\"method\":\"Target.targetDestroyed\",\"params\":{\"targetId\":");
        crate::json::protocol_string(id, &mut event);
        event.push_str("}}");
        for entry in &mut self.discovery {
            if entry.known.remove(id) && let Some(sink) = entry.sink.upgrade() { sink.push(event.as_bytes()); }
        }
    }
}

fn discovery_target_event(method: &str, target: &Target, context_id: &str) -> String {
    format!("{{\"method\":\"{method}\",\"params\":{{\"targetInfo\":{}}}}}", crate::cdp::target_info(target, context_id))
}

/// Identifiers from the operating system's random source, as a browser generates them.
#[derive(Debug, Default)]
pub struct RandomIds;

impl RandomIds {
    fn random_bytes() -> [u8; 16] {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).expect("the operating system provides random bytes");
        bytes
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02X}")).collect()
    }
}

/// CDP's unique execution context identifier. A new document or isolated
/// world gets a fresh pair, independent of the target and browser context IDs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UniqueContextId(i64, i64);

impl UniqueContextId {
    /// Allocate an opaque identifier for a live JavaScript realm.
    pub fn random() -> Self {
        loop {
            let bits = u128::from_ne_bytes(RandomIds::random_bytes());
            let id = Self((bits >> 64) as i64, bits as i64);
            if id != Self(0, 0) { return id; }
        }
    }

    /// Parse the two signed decimal fields accepted by Runtime.evaluate.
    pub fn parse(text: &str) -> Option<Self> {
        let (high, low) = text.split_once('.')?;
        let part = |s: &str| if s.is_empty() { Some(0) } else {
            s.trim_start_matches(|c: char| c.is_ascii_whitespace()).parse::<i64>().ok()
        };
        let id = Self(part(high)?, part(low)?);
        (id != Self(0, 0)).then_some(id)
    }
}

impl fmt::Display for UniqueContextId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.0, self.1)
    }
}

impl IdSource for RandomIds {
    fn browser_id(&mut self) -> String {
        let mut bytes = Self::random_bytes();
        bytes[6] = bytes[6] & 0x0f | 0x40;
        bytes[8] = bytes[8] & 0x3f | 0x80;
        let hex = Self::hex(&bytes).to_ascii_lowercase();
        format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
    }

    fn context_id(&mut self) -> String {
        Self::hex(&Self::random_bytes())
    }

    fn target_id(&mut self) -> String {
        Self::hex(&Self::random_bytes())
    }
}

#[derive(Debug)]
pub struct SequenceIds {
    next: u64,
}

impl SequenceIds {
    pub fn new() -> Self {
        Self { next: 0 }
    }

    fn next_hex(&mut self) -> String {
        self.next += 1;
        format!("{:032X}", self.next)
    }
}

impl Default for SequenceIds {
    fn default() -> Self {
        Self::new()
    }
}

impl IdSource for SequenceIds {
    fn browser_id(&mut self) -> String {
        let id = self.next_hex();
        format!("{}-{}-4{}-8{}-{}", &id[..8], &id[8..12], &id[13..16], &id[17..20], &id[20..32])
    }

    fn context_id(&mut self) -> String {
        self.next_hex()
    }

    fn target_id(&mut self) -> String {
        self.next_hex()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execution_context_ids_are_signed_pairs_with_a_reserved_zero() {
        let id = UniqueContextId(i64::MIN, i64::MAX);
        assert_eq!(UniqueContextId::parse(&id.to_string()), Some(id));
        assert_eq!(UniqueContextId::parse(" -02.+03"), Some(UniqueContextId(-2, 3)));
        assert_eq!(UniqueContextId::parse("1."), Some(UniqueContextId(1, 0)));
        assert_eq!(UniqueContextId::parse(".-1"), Some(UniqueContextId(0, -1)));
        for bad in ["", ".", "0.0", "0.-0", "1", "1. ", "1.1 ", ".1.2", "1.1x", "1.9223372036854775808"] {
            assert_eq!(UniqueContextId::parse(bad), None, "{bad:?}");
        }
    }

    fn launch() -> Registry {
        Registry::new(
            Box::new(SequenceIds::new()),
            Some("00000000-0000-4000-8000-000000000001".into()),
            vec![
                Target::new("1", TargetKind::Page, "about:blank", "about:blank").used_at(2),
                Target::new("2", TargetKind::BrowserUi, "Omnibox Popup", "chrome://omnibox-popup.top-chrome/").used_at(1),
            ],
        )
    }

    #[test]
    fn listing_follows_activity_and_creation_order_is_kept() {
        let mut registry = launch();
        let created = registry.create("about:blank");
        let closed = created.closed();
        assert!(!closed.is_closed());
        assert_eq!(registry.by_activity().iter().map(|target| target.id.as_str()).collect::<Vec<_>>(), [created.id.as_str(), "1", "2"]);
        assert!(registry.activate("2"));
        assert_eq!(registry.by_activity()[0].id, "2");
        assert_eq!(registry.targets().iter().map(|target| target.id.as_str()).collect::<Vec<_>>(), ["1", "2", created.id.as_str()]);
        assert!(registry.close("2") && !registry.close("2"));
        assert!(registry.get("2").is_none());
        assert!(!closed.is_closed());
        assert!(registry.close(&created.id));
        assert!(closed.is_closed());
    }

    #[test]
    fn restore_history_retains_recent_commits_and_rejects_excessive_url_bytes() {
        let mut registry = launch();
        let lifetime = registry.get("1").unwrap().closed();
        for index in 0..=MAX_NAVIGATION_ENTRIES {
            let url = format!("https://example.test/{index}");
            assert!(registry.commit_navigation("1", &lifetime, NavigationKind::New, &url, &url, None).is_some());
        }
        let (entries, current) = registry.get("1").unwrap().session_history().unwrap().into_parts();
        assert_eq!(entries.len(), MAX_NAVIGATION_ENTRIES);
        assert_eq!(entries[0].url, "https://example.test/1");
        assert_eq!(current, entries.len() - 1);
        let url = "x".repeat(MAX_SESSION_HISTORY_BYTES + 1);
        assert!(registry.commit_navigation("1", &lifetime, NavigationKind::New, &url, &url, None).is_some());
        assert!(registry.get("1").unwrap().session_history().is_none());
    }

    #[test]
    fn history_traversal_preserves_entry_ids_until_a_new_branch_commits() {
        let mut registry = launch();
        let lifetime = registry.get("1").unwrap().closed();
        let [first, second, third] = ["https://example.test/first", "https://example.test/second", "https://example.test/third"];
        for url in [first, second] {
            assert!(registry.commit_navigation("1", &lifetime, NavigationKind::New, url, url, None).is_some());
        }
        let history = &registry.get("1").unwrap().history;
        let first_id = history.entries.iter().find(|entry| entry.url == first).unwrap().id;
        let second_id = history.entries[history.current].id;
        assert!(registry.commit_navigation("1", &lifetime, NavigationKind::Traverse(first_id), first, first, None).is_some());
        let history = registry.get("1").unwrap().session_history().unwrap();
        assert_eq!(history.selected().url, first);
        assert_eq!(history.into_parts().0.last().unwrap().url, second);
        assert!(registry.commit_navigation("1", &lifetime, NavigationKind::Traverse(second_id), second, second, None).is_some());
        assert!(registry.commit_navigation("1", &lifetime, NavigationKind::Reload(second_id), second, second, None).is_some());
        assert_eq!(registry.get("1").unwrap().session_history().unwrap().selected().url, second);
        assert!(registry.commit_navigation("1", &lifetime, NavigationKind::Traverse(first_id), first, first, None).is_some());
        assert!(registry.commit_navigation("1", &lifetime, NavigationKind::New, third, third, None).is_some());
        assert!(registry.commit_navigation("1", &lifetime, NavigationKind::Traverse(second_id), second, second, None).is_none());
        let target = registry.get("1").unwrap();
        assert_eq!(target.history.entries[target.history.current].url, third);
        let (entries, _) = target.session_history().unwrap().into_parts();
        assert_eq!(entries.iter().map(|entry| entry.url.as_str()).collect::<Vec<_>>(), ["about:blank", first, third]);
    }

    #[test]
    fn a_closed_target_lifetime_cannot_commit_into_a_reused_identifier() {
        let mut registry = launch();
        let original = registry.get("1").expect("the first page").closed();
        assert!(registry.close("1"));
        registry.targets.push(Target::new("1", TargetKind::Page, "new", "about:blank"));
        assert!(registry.commit_navigation("1", &original, NavigationKind::New,
            "https://old.test/", "https://old.test/", Some(vec![vec![1]])).is_none());
        assert_eq!(registry.get("1").expect("the replacement page").url, "about:blank");
    }

    #[test]
    fn a_new_document_clears_the_previous_verified_chain() {
        let mut registry = launch();
        let lifetime = registry.get("1").unwrap().closed();
        assert!(registry.commit_navigation("1", &lifetime, NavigationKind::New,
            "https://verified.test/", "https://verified.test/", Some(vec![vec![1]])).is_some());
        assert!(registry.get("1").unwrap().verified_chain.is_some());
        assert!(registry.commit_navigation("1", &lifetime, NavigationKind::New,
            "http://other.test/", "http://other.test/", None).is_some());
        assert!(registry.get("1").unwrap().verified_chain.is_none());
    }
}
