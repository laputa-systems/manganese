mod storage;
pub use storage::SessionStorage;

use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

const MAX_SESSION_HISTORY_ENTRIES: usize = 50;

/// A tab recovered from a Chromium session command log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredTab {
    pub url: String,
    pub namespace: String,
}

#[derive(Default)]
struct Tab {
    window: Option<i32>,
    order: i32,
    selected: i32,
    namespace: Option<String>,
    navigations: BTreeMap<i32, String>,
}

struct ReplayedTab {
    id: i32,
    window: i32,
    order: i32,
    last: i32,
    retained_indices: Vec<i32>,
    tab: RestoredTab,
}

fn valid_namespace(namespace: &str) -> bool {
    let bytes = namespace.as_bytes();
    bytes.len() == 36 && bytes.iter().enumerate().all(|(index, byte)| {
        if [8, 13, 18, 23].contains(&index) { *byte == b'_' } else { byte.is_ascii_hexdigit() }
    })
}
fn invalid() -> io::Error { io::Error::new(ErrorKind::InvalidData, "invalid Chromium session log") }
fn int(data: &[u8], offset: usize) -> io::Result<i32> {
    let value: [u8; 4] = data.get(offset..offset + 4).ok_or_else(invalid)?.try_into().map_err(|_| invalid())?;
    Ok(i32::from_le_bytes(value))
}
fn pickle(data: &[u8]) -> io::Result<&[u8]> {
    let length = usize::try_from(int(data, 0)?).map_err(|_| invalid())?;
    if length != data.len().checked_sub(4).ok_or_else(invalid)? { return Err(invalid()); }
    Ok(&data[4..])
}
fn string(data: &[u8], offset: usize) -> io::Result<String> {
    let length = usize::try_from(int(data, offset)?).map_err(|_| invalid())?;
    let start = offset.checked_add(4).ok_or_else(invalid)?;
    let end = start.checked_add(length).ok_or_else(invalid)?;
    String::from_utf8(data.get(start..end).ok_or_else(invalid)?.to_vec()).map_err(|_| invalid())
}

fn string_end(data: &[u8], offset: usize, unit_bytes: usize) -> io::Result<usize> {
    let length = usize::try_from(int(data, offset)?).map_err(|_| invalid())?.checked_mul(unit_bytes).ok_or_else(invalid)?;
    let aligned = length.checked_add(3).ok_or_else(invalid)? & !3;
    let end = offset.checked_add(4).and_then(|start| start.checked_add(aligned)).ok_or_else(invalid)?;
    if end > data.len() { return Err(invalid()); }
    Ok(end)
}
fn exact(data: &[u8], length: usize) -> io::Result<()> {
    if data.len() == length { Ok(()) } else { Err(invalid()) }
}

/// Replays a cleartext Chromium session command log.
///
/// # Errors
/// Rejects malformed logs and unsupported window layouts.
pub fn decode(data: &[u8]) -> io::Result<Vec<RestoredTab>> {
    Ok(replay(data)?.0.into_iter().map(|entry| entry.tab).collect())
}

fn replay(data: &[u8]) -> io::Result<(Vec<ReplayedTab>, i32, Option<usize>)> {
    if data.get(..8) != Some(b"SNSS\x03\0\0\0") { return Err(invalid()); }
    let mut cursor = 8;
    let mut tabs = BTreeMap::<i32, Tab>::new();
    let mut selected_windows = BTreeMap::<i32, i32>::new();
    let mut marked = false;
    let mut max_id = 1_i32;
    while cursor < data.len() {
        let size = u16::from_le_bytes(data.get(cursor..cursor + 2).ok_or_else(invalid)?.try_into().map_err(|_| invalid())?) as usize;
        cursor += 2;
        let end = cursor.checked_add(size).ok_or_else(invalid)?;
        let record = data.get(cursor..end).ok_or_else(invalid)?;
        let (&id, payload) = record.split_first().ok_or_else(invalid)?;
        cursor = end;
        match id {
            0 => { exact(payload, 8)?; let window = int(payload, 0)?; let tab = int(payload, 4)?; max_id = max_id.max(window).max(tab); tabs.entry(tab).or_default().window = Some(window); }
            2 => { exact(payload, 8)?; tabs.entry(int(payload, 0)?).or_default().order = int(payload, 4)?; }
            6 => {
                let body = pickle(payload)?;
                let tab = int(body, 0)?;
                let index = int(body, 4)?;
                if index < 0 { return Err(invalid()); }
                let url = string(body, 8)?;
                let title = string_end(body, 8, 1)?;
                let state = string_end(body, title, 2)?;
                let transition = string_end(body, state, 1)?;
                int(body, transition)?;
                tabs.entry(tab).or_default().navigations.insert(index, url);
            }
            7 => { exact(payload, 8)?; let index = int(payload, 4)?; if index < 0 { return Err(invalid()); } tabs.entry(int(payload, 0)?).or_default().selected = index; }
            8 => { exact(payload, 8)?; selected_windows.insert(int(payload, 0)?, int(payload, 4)?); }
            9 => { exact(payload, 8)?; max_id = max_id.max(int(payload, 0)?); }
            16 => { exact(payload, 16)?; tabs.remove(&int(payload, 0)?); }
            17 => { exact(payload, 16)?; let window = int(payload, 0)?; tabs.retain(|_, tab| tab.window != Some(window)); }
            19 => {
                let body = pickle(payload)?;
                let tab = int(body, 0)?;
                let namespace = string(body, 4)?;
                max_id = max_id.max(tab);
                if !valid_namespace(&namespace) { return Err(invalid()); }
                tabs.entry(tab).or_default().namespace = Some(namespace);
            }
            5 => {
                exact(payload, 8)?;
                let tab = tabs.entry(int(payload, 0)?).or_default();
                let index = int(payload, 4)?;
                if index < 0 { return Err(invalid()); }
                tab.navigations.split_off(&index);
            }
            11 | 24 => {
                exact(payload, if id == 11 { 8 } else { 12 })?;
                let first = if id == 11 { 0 } else { int(payload, 4)? };
                let count = int(payload, payload.len() - 4)?;
                if first < 0 || count <= 0 { return Err(invalid()); }
                let end = first.checked_add(count).ok_or_else(invalid)?;
                let tab = tabs.entry(int(payload, 0)?).or_default();
                if tab.selected >= end { tab.selected -= count; }
                else if tab.selected >= first { tab.selected = first - 1; }
                let remaining = tab.navigations.split_off(&end);
                tab.navigations.split_off(&first);
                tab.navigations.extend(remaining.into_iter().map(|(index, url)| (index - count, url)));
            }
            255 => { exact(payload, 0)?; marked = true; },
            _ => {}
        }
    }
    if !marked { return Err(invalid()); }
    let mut restored = Vec::new();
    let mut windows = std::collections::BTreeSet::new();
    let mut namespaces = std::collections::BTreeSet::new();
    for (id, tab) in tabs {
        let Some(window) = tab.window else { continue };
        if tab.navigations.is_empty() { continue; }
        windows.insert(window);
        if windows.len() > 1 {
            return Err(io::Error::new(ErrorKind::Unsupported, "multiple windows are unsupported"));
        }
        if tab.navigations.len() > MAX_SESSION_HISTORY_ENTRIES {
            return Err(io::Error::new(ErrorKind::Unsupported, "session history exceeds Chromium's supported limit"));
        }
        let namespace = tab.namespace.ok_or_else(|| io::Error::new(ErrorKind::Unsupported, "tab has no session namespace"))?;
        if !namespaces.insert(namespace.clone()) { return Err(invalid()); }
        let (&selected, url) = tab.navigations.range(tab.selected..).next().or_else(|| tab.navigations.last_key_value()).ok_or_else(invalid)?;
        let last_index = *tab.navigations.last_key_value().ok_or_else(invalid)?.0;
        restored.push(ReplayedTab { id, window, order: tab.order, last: last_index,
            retained_indices: tab.navigations.range(..=selected).map(|(index, _)| *index).collect(), tab: RestoredTab { url: url.clone(), namespace } });
    }
    restored.sort_by_key(|entry| entry.order);
    for (index, tab) in restored.iter().enumerate() {
        if tab.order != i32::try_from(index).map_err(|_| invalid())? {
            return Err(io::Error::new(ErrorKind::Unsupported, "noncontiguous session tab order is unsupported"));
        }
    }
    let selected = if let Some(first) = restored.first() {
        let index = selected_windows.get(&first.window).copied().unwrap_or(0);
        let index = usize::try_from(index).map_err(|_| invalid())?;
        if index >= restored.len() { return Err(io::Error::new(ErrorKind::Unsupported, "selected session tab is out of range")); }
        Some(index)
    } else { None };
    Ok((restored, max_id, selected))
}

/// Opens the latest Chromium session file in a profile.
///
/// # Errors
/// Returns an error when the directory or selected log cannot be read or decoded.
pub fn read(profile: &Path) -> io::Result<Vec<RestoredTab>> {
    let (_, bytes) = read_log(profile)?.ok_or_else(|| io::Error::new(ErrorKind::NotFound, "no Chromium session log"))?;
    decode(&bytes)
}

fn read_log(profile: &Path) -> io::Result<Option<(PathBuf, Vec<u8>)>> {
    let directory = profile.join("Default/Sessions");
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => match std::fs::symlink_metadata(&directory) {
            Ok(_) => return Err(error),
            Err(missing) if missing.kind() == ErrorKind::NotFound => return Ok(None),
            Err(other) => return Err(other),
        },
        Err(error) => return Err(error),
    };
    let mut newest = None;
    for entry in entries {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        let Some(suffix) = name.strip_prefix("Session_") else { continue };
        let Ok(timestamp) = suffix.parse::<u64>() else { continue };
        if newest.as_ref().is_none_or(|(previous, _)| timestamp > *previous) { newest = Some((timestamp, path)); }
    }
    let Some((_, path)) = newest else { return Ok(None) };
    let bytes = std::fs::read(&path)?;
    Ok(Some((path, bytes)))
}

fn snapshot(profile: &Path) -> io::Result<Option<(PathBuf, Vec<u8>)>> {
    match read_log(profile)? {
        Some((path, bytes)) => { decode(&bytes)?; Ok(Some((path, bytes))) }
        None => Ok(None),
    }
}

/// An exclusive Manganese restore session bound to the log seen at startup.
/// The advisory lock serializes Manganese writers; other browsers must not use the profile concurrently.
/// Snapshot checks reject observed external changes but cannot make other browsers honor the lock.
pub struct SessionLease {
    profile: PathBuf,
    expected: Option<(PathBuf, Vec<u8>)>,
    tabs: Vec<RestoredTab>,
    selected: Option<usize>,
    _lock: std::fs::File,
}

impl SessionLease {
    /// Acquires the restore lease and reads the latest supported session.
    ///
    /// # Errors
    /// Rejects unsupported sessions, concurrent leases, and profile I/O errors.
    pub fn open(profile: &Path) -> io::Result<Self> {
        let expected = snapshot(profile)?;
        let default = profile.join("Default");
        std::fs::create_dir_all(&default)?;
        let lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
            .open(default.join(".manganese-session-lock"))?;
        lock.try_lock().map_err(io::Error::from)?;
        if snapshot(profile)? != expected { return Err(io::Error::new(ErrorKind::AlreadyExists, "session changed while acquiring restore lease")); }
        let (tabs, selected) = match &expected {
            Some((_, bytes)) => { let (tabs, _, selected) = replay(bytes)?; (tabs.into_iter().map(|entry| entry.tab).collect(), selected) }
            None => (Vec::new(), None),
        };
        Ok(Self { profile: profile.to_owned(), expected, tabs, selected, _lock: lock })
    }

    /// The tabs selected from the session present when this lease was acquired.
    pub fn tabs(&self) -> &[RestoredTab] { &self.tabs }

    /// Index of the selected tab in [`Self::tabs`], or `None` for an empty session.
    pub fn selected_index(&self) -> Option<usize> { self.selected }

    /// Saves tabs only if the selected session is still unchanged.
    ///
    /// # Errors
    /// Rejects a changed session or an unavailable profile.
    pub fn save(&self, tabs: &[RestoredTab]) -> io::Result<()> {
        let changes: Vec<_> = tabs.iter().cloned().map(|tab| SessionUpdate { tab, navigations: Vec::new() }).collect();
        self.save_updates(&changes)
    }

    /// Saves committed navigations, replacing forward history after a branch.
    ///
    /// # Errors
    /// Rejects a changed session or an unavailable profile.
    pub fn save_updates(&self, tabs: &[SessionUpdate]) -> io::Result<()> {
        let selected = self.selected.and_then(|index| self.tabs.get(index)).and_then(|old| tabs.iter().position(|item| item.tab.namespace == old.namespace))
            .or_else(|| (!tabs.is_empty()).then_some(0));
        self.save_updates_with_selection(tabs, selected)
    }

    /// Saves the tabs and the selected tab index in creation order.
    ///
    /// # Errors
    /// Rejects invalid selection, a changed session, or an unavailable profile.
    pub fn save_updates_with_selection(&self, tabs: &[SessionUpdate], selected: Option<usize>) -> io::Result<()> {
        if selected.is_some_and(|index| index >= tabs.len()) || selected.is_none() != tabs.is_empty() { return Err(invalid()); }
        if snapshot(&self.profile)? != self.expected {
            return Err(io::Error::new(ErrorKind::AlreadyExists, "session changed while the browser was running"));
        }
        write_snapshot(&self.profile, &self.expected, tabs, selected)
    }
}

/// A tab's current state and navigations committed since the restore began.
#[derive(Debug, Clone)]
pub struct SessionUpdate {
    pub tab: RestoredTab,
    pub navigations: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn record(log: &mut Vec<u8>, id: u8, body: &[u8]) {
        log.extend_from_slice(&u16::try_from(body.len() + 1).unwrap().to_le_bytes());
        log.push(id);
        log.extend_from_slice(body);
    }
    fn pair(a: i32, b: i32) -> Vec<u8> { [a.to_le_bytes(), b.to_le_bytes()].concat() }
    fn pickled(values: &[i32], text: &str) -> Vec<u8> {
        let mut body = Vec::new();
        for value in values { body.extend_from_slice(&value.to_le_bytes()); }
        body.extend_from_slice(&(text.len() as i32).to_le_bytes());
        body.extend_from_slice(text.as_bytes());
        while body.len() % 4 != 0 { body.push(0); }
        [(body.len() as u32).to_le_bytes().as_slice(), &body].concat()
    }
    #[test]
    fn selected_tab_is_preserved_and_changes_without_reordering() {
        let tabs = vec![
            RestoredTab { url: "http://first.test/".into(), namespace: "00000000_0000_0000_0000_000000000001".into() },
            RestoredTab { url: "http://second.test/".into(), namespace: "00000000_0000_0000_0000_000000000002".into() },
        ];
        let mut log = encode(&tabs).unwrap();
        record(&mut log, 8, &pair(1, 0));
        let (restored, _, selected) = replay(&log).unwrap();
        assert_eq!(selected, Some(0));
        assert_eq!(restored.iter().map(|entry| &entry.tab).collect::<Vec<_>>(), tabs.iter().collect::<Vec<_>>());
        let updates: Vec<_> = tabs.iter().cloned().map(|tab| SessionUpdate { tab, navigations: Vec::new() }).collect();
        let log = update_log(log, &updates, Some(1)).unwrap();
        let (restored, _, selected) = replay(&log).unwrap();
        assert_eq!(selected, Some(1));
        assert_eq!(restored.iter().map(|entry| &entry.tab).collect::<Vec<_>>(), tabs.iter().collect::<Vec<_>>());
        let log = update_log(log, &[updates[1].clone()], Some(0)).unwrap();
        let (restored, _, selected) = replay(&log).unwrap();
        assert_eq!(selected, Some(0));
        assert_eq!(restored[0].tab, tabs[1]);
    }

    #[test]
    #[ignore = "requires a pinned Hydrogen two-tab capture"]
    fn selected_first_tab_from_hydrogen_capture() {
        let root = std::path::PathBuf::from(std::env::var_os("MANGANESE_SESSION_SELECTED_CAPTURE").expect("the two-tab Hydrogen profile"));
        let lease = SessionLease::open(&root).unwrap();
        assert_eq!(lease.tabs().len(), 2);
        assert_eq!(lease.selected_index(), Some(0));
        assert!(lease.tabs()[0].url.ends_with("/first"));
        assert!(lease.tabs()[1].url.ends_with("/second"));
    }

    #[test]
    #[ignore = "requires a disposable pinned Hydrogen two-tab capture"]
    fn change_selected_tab_in_hydrogen_capture() {
        let root = std::path::PathBuf::from(std::env::var_os("MANGANESE_SESSION_SELECTED_CAPTURE").expect("the disposable two-tab Hydrogen profile"));
        let lease = SessionLease::open(&root).unwrap();
        assert_eq!(lease.selected_index(), Some(0));
        let updates: Vec<_> = lease.tabs().iter().cloned().map(|tab| SessionUpdate { tab, navigations: Vec::new() }).collect();
        lease.save_updates_with_selection(&updates, Some(1)).unwrap();
        drop(lease);
        let after = SessionLease::open(&root).unwrap();
        assert_eq!(after.selected_index(), Some(1));
        assert!(after.tabs()[0].url.ends_with("/first"));
        assert!(after.tabs()[1].url.ends_with("/second"));
    }

    #[test]
    fn unsupported_tab_selection_and_order_are_rejected() {
        let tab = RestoredTab { url: "http://first.test/".into(), namespace: "00000000_0000_0000_0000_000000000001".into() };
        let mut log = encode(&[tab]).unwrap();
        record(&mut log, 8, &pair(1, 1));
        assert_eq!(decode(&log).unwrap_err().kind(), ErrorKind::Unsupported);
        let mut log = encode(&[RestoredTab { url: "http://first.test/".into(), namespace: "00000000_0000_0000_0000_000000000001".into() }]).unwrap();
        record(&mut log, 2, &pair(2, 1));
        assert_eq!(decode(&log).unwrap_err().kind(), ErrorKind::Unsupported);
        let mut log = encode(&[]).unwrap();
        record(&mut log, 8, &[1, 2, 3]);
        assert_eq!(decode(&log).unwrap_err().kind(), ErrorKind::InvalidData);
    }

    #[test]
    fn unsupported_selected_tab_is_rejected_before_profile_writes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
            .join(format!("session-selected-invalid-{}", std::process::id()));
        let directory = root.join("Default/Sessions");
        std::fs::create_dir_all(&directory).unwrap();
        let tab = RestoredTab { url: "http://first.test/".into(), namespace: "00000000_0000_0000_0000_000000000001".into() };
        let mut bytes = encode(&[tab]).unwrap();
        record(&mut bytes, 8, &pair(1, 1));
        let path = directory.join("Session_1");
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(SessionLease::open(&root).err().unwrap().kind(), ErrorKind::Unsupported);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        assert!(!root.join("Default/.manganese-session-lock").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dangling_latest_session_is_an_error_and_never_replaced() {
        use std::os::unix::fs::symlink;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
            .join(format!("session-dangling-{}", std::process::id()));
        let directory = root.join("Default/Sessions");
        std::fs::create_dir_all(&directory).unwrap();
        let prior = directory.join("Session_1");
        let bytes = encode(&[]).unwrap();
        std::fs::write(&prior, &bytes).unwrap();
        let dangling = directory.join("Session_2");
        symlink("missing", &dangling).unwrap();
        assert_eq!(SessionLease::open(&root).err().expect("the newest session is unavailable").kind(), ErrorKind::NotFound);
        assert_eq!(write(&root, &[]).unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(std::fs::read(&prior).unwrap(), bytes);
        assert_eq!(std::fs::read_link(&dangling).unwrap(), Path::new("missing"));
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 2);
        assert!(!root.join("Default/.manganese-session-lock").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_session_directory_and_empty_directory_are_distinct_from_a_dangling_directory() {
        use std::os::unix::fs::symlink;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
            .join(format!("session-directory-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Default")).unwrap();
        assert!(snapshot(&root).unwrap().is_none());
        let directory = root.join("Default/Sessions");
        std::fs::create_dir(&directory).unwrap();
        assert!(snapshot(&root).unwrap().is_none());
        std::fs::remove_dir(&directory).unwrap();
        symlink("missing", &directory).unwrap();
        assert_eq!(snapshot(&root).unwrap_err().kind(), ErrorKind::NotFound);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_temporary_creation_preserves_the_existing_file() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
            .join(format!("session-log-collision-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let temporary = directory.join(".Session_42.tmp");
        std::fs::write(&temporary, b"another writer").unwrap();
        assert_eq!(write_at(&directory, 42, b"candidate").unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&temporary).unwrap(), b"another writer");
        std::fs::remove_dir_all(directory).unwrap();
    }
    #[test]
    fn concurrent_destination_is_never_replaced() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
            .join(format!("session-log-destination-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let destination = directory.join("Session_42");
        std::fs::write(&destination, b"another session").unwrap();
        assert_eq!(write_at(&directory, 42, b"candidate").unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&destination).unwrap(), b"another session");
        assert!(!directory.join(".Session_42.tmp").exists());
        std::fs::remove_dir_all(directory).unwrap();
    }
    #[test]
    fn rejected_publication_cleans_its_temporary_file() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
            .join(format!("session-log-stale-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let result = write_at_checked(&directory, 42, b"candidate", || Err(io::Error::new(ErrorKind::AlreadyExists, "session changed")));
        assert_eq!(result.unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert!(!directory.join(".Session_42.tmp").exists());
        assert!(!directory.join("Session_42").exists());
        std::fs::remove_dir_all(directory).unwrap();
    }
    #[test]
    fn restore_lease_excludes_another_writer_and_refuses_a_newer_session() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
            .join(format!("session-lease-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let tab = RestoredTab { url: "http://first.test/".into(), namespace: "11111111_1111_4111_8111_111111111111".into() };
        write(&root, &[tab.clone()]).unwrap();
        let lease = SessionLease::open(&root).unwrap();
        assert_eq!(SessionLease::open(&root).err().unwrap().kind(), ErrorKind::WouldBlock);
        let other = RestoredTab { url: "http://newer.test/".into(), namespace: "22222222_2222_4222_8222_222222222222".into() };
        let (path, original) = read_log(&root).unwrap().unwrap();
        std::fs::write(&path, encode(&[other.clone()]).unwrap()).unwrap();
        assert_eq!(lease.save(&[tab.clone()]).unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(read(&root).unwrap(), vec![other.clone()]);
        std::fs::write(path, original).unwrap();
        let directory = root.join("Default/Sessions");
        write_at(&directory, u64::MAX as u128, &encode(&[other.clone()]).unwrap()).unwrap();
        assert_eq!(lease.save(&[tab]).unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(read(&root).unwrap(), vec![other]);
        drop(lease);
        assert!(SessionLease::open(&root).is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn restores_an_empty_session_and_appends_navigations() {
        let tab = RestoredTab { url: "http://first.test/".into(), namespace: "11111111_1111_4111_8111_111111111111".into() };
        let empty = encode(&[]).unwrap();
        let created = update_log(empty.clone(), &[SessionUpdate { tab: tab.clone(), navigations: vec![tab.url.clone()] }], Some(0)).unwrap();
        assert!(created.starts_with(&empty));
        assert_eq!(decode(&created).unwrap(), vec![tab.clone()]);
        let next = RestoredTab { url: "http://second.test/".into(), ..tab.clone() };
        let updated = update_log(created.clone(), &[SessionUpdate { tab: next.clone(), navigations: vec![tab.url, next.url.clone()] }], Some(0)).unwrap();
        assert!(updated.starts_with(&created));
        assert_eq!(decode(&updated).unwrap(), vec![next]);
        assert_eq!(replay(&updated).unwrap().0[0].last, 1);
    }
    #[test]
    fn saves_the_last_fifty_browser_initiated_navigations() {
        let first = RestoredTab { url: "http://example.test/0".into(), namespace: "11111111_1111_4111_8111_111111111111".into() };
        let sequence: Vec<_> = (0..140).map(|i| format!("http://example.test/{i}")).collect();
        let last = RestoredTab { url: sequence.last().unwrap().clone(), ..first.clone() };
        for prior in [0, 49] {
            let mut log = if prior == 0 { encode(&[]).unwrap() } else { encode(&[first.clone()]).unwrap() };
            for i in 1..prior { append_navigation(&mut log, 2, i as i32, &sequence[i]).unwrap(); }
            let saved = update_log(log, &[SessionUpdate { tab: last.clone(), navigations: sequence[prior.saturating_sub(1)..].to_vec() }], Some(0)).unwrap();
            let entries = replay(&saved).unwrap().0;
            assert_eq!(entries[0].retained_indices.len(), 50);
            for (index, expected) in sequence[90..].iter().enumerate() {
                let mut selected = saved.clone();
                append_record(&mut selected, 7, &pair(entries[0].id, index as i32)).unwrap();
                assert_eq!(decode(&selected).unwrap()[0].url, *expected);
            }
        }
    }
    #[test]
    fn partially_evicts_sparse_history_without_losing_retained_entries() {
        let first = RestoredTab { url: "http://example.test/0".into(), namespace: "11111111_1111_4111_8111_111111111111".into() };
        let mut log = encode(&[first.clone()]).unwrap();
        for index in 1..50 {
            append_navigation(&mut log, 2, index * 2, &format!("http://example.test/{index}")).unwrap();
        }
        let urls: Vec<_> = (50..53).map(|index| format!("http://example.test/{index}")).collect();
        let tab = RestoredTab { url: urls.last().unwrap().clone(), ..first };
        let saved = update_log(log, &[SessionUpdate { tab, navigations: urls }], Some(0)).unwrap();
        let entries = replay(&saved).unwrap().0;
        assert_eq!(entries[0].retained_indices.len(), 50);
        for (index, &record_index) in entries[0].retained_indices.iter().enumerate() {
            let mut selected = saved.clone();
            append_record(&mut selected, 7, &pair(2, record_index)).unwrap();
            assert_eq!(decode(&selected).unwrap()[0].url, format!("http://example.test/{}", index + 3));
        }
    }
    #[test]
    fn rejects_negative_navigation_indices() {
        let tab = RestoredTab { url: "http://example.test/".into(), namespace: "11111111_1111_4111_8111_111111111111".into() };
        for kind in [5, 7] {
            let mut log = encode(&[tab.clone()]).unwrap();
            append_record(&mut log, kind, &pair(2, -1)).unwrap();
            assert_eq!(decode(&log).unwrap_err().kind(), ErrorKind::InvalidData);
        }
        let mut log = encode(&[tab]).unwrap();
        append_navigation(&mut log, 2, -1, "http://example.test/bad").unwrap();
        assert_eq!(decode(&log).unwrap_err().kind(), ErrorKind::InvalidData);
    }
    #[test]
    fn navigation_from_an_earlier_history_entry_replaces_forward_history() {
        let original = RestoredTab { url: "http://first.test/".into(), namespace: "11111111_1111_4111_8111_111111111111".into() };
        let mut log = encode(&[original.clone()]).unwrap();
        append_navigation(&mut log, 2, 1, "http://second.test/").unwrap();
        append_record(&mut log, 7, &pair(2, 0)).unwrap();
        let next = RestoredTab { url: "http://third.test/".into(), ..original.clone() };
        let branched = update_log(log, &[SessionUpdate { tab: next.clone(), navigations: vec![original.url.clone(), next.url.clone()] }], Some(0)).unwrap();
        assert_eq!(decode(&branched).unwrap(), vec![next]);
        let mut back = branched;
        append_record(&mut back, 7, &pair(2, 0)).unwrap();
        assert_eq!(decode(&back).unwrap(), vec![original]);
        assert_eq!(replay(&back).unwrap().0[0].last, 1);
    }

    #[test]
    fn pruning_renumbers_sparse_navigation_indices_and_preserves_selection() {
        let tab = RestoredTab { url: "http://example.test/a".into(), namespace: "11111111_1111_4111_8111_111111111111".into() };
        let mut log = encode(&[tab]).unwrap();
        for index in [3, 4, 7] { append_navigation(&mut log, 2, index, &format!("http://example.test/{index}")).unwrap(); }
        let mut middle = pair(2, 2);
        append_int(&mut middle, 3);
        append_record(&mut log, 24, &middle).unwrap();
        let (restored, _, _) = replay(&log).unwrap();
        assert_eq!((*restored[0].retained_indices.last().unwrap(), restored[0].last), (4, 4));
        assert_eq!(restored[0].tab.url, "http://example.test/7");
        append_record(&mut log, 11, &pair(2, 1)).unwrap();
        append_navigation(&mut log, 2, 4, "http://example.test/new").unwrap();
        append_record(&mut log, 5, &pair(2, 4)).unwrap();
        let (restored, _, _) = replay(&log).unwrap();
        assert_eq!((*restored[0].retained_indices.last().unwrap(), restored[0].last), (3, 3));
        assert_eq!(restored[0].tab.url, "http://example.test/7");
        for (index, count) in [(-1, 1), (0, 0), (i32::MAX, 1)] {
            let mut malformed = log.clone();
            let mut payload = pair(2, index);
            append_int(&mut payload, count);
            append_record(&mut malformed, 24, &payload).unwrap();
            assert_eq!(decode(&malformed).unwrap_err().kind(), ErrorKind::InvalidData);
        }
    }
    #[test]
    fn replays_navigation_and_namespace_and_excludes_closed_tabs() {
        let mut log = b"SNSS\x03\0\0\0".to_vec();
        let namespace = "1841bc88_e4bd_4a45_b447_7f4c8720c6b2";
        for tab in [1, 2] {
            record(&mut log, 0, &pair(8, tab));
            record(&mut log, 19, &pickled(&[tab], namespace));
            append_navigation(&mut log, tab, 0, "http://two.test/").unwrap();
        }
        let mut closed = vec![0; 16];
        closed[..4].copy_from_slice(&2_i32.to_le_bytes());
        record(&mut log, 16, &closed);
        record(&mut log, 255, &[]);
        let expected = vec![RestoredTab { url: "http://two.test/".into(), namespace: namespace.into() }];
        assert_eq!(decode(&log).unwrap(), expected);
        assert_eq!(decode(&encode(&expected).unwrap()).unwrap(), expected);
        log.pop();
        assert!(decode(&log).is_err());
    }
}

fn append_record(log: &mut Vec<u8>, id: u8, payload: &[u8]) -> io::Result<()> {
    let length = u16::try_from(payload.len() + 1).map_err(|_| invalid())?;
    log.extend_from_slice(&length.to_le_bytes());
    log.push(id);
    log.extend_from_slice(payload);
    Ok(())
}
fn append_int(bytes: &mut Vec<u8>, value: i32) { bytes.extend_from_slice(&value.to_le_bytes()); }
fn append_string(bytes: &mut Vec<u8>, value: &str) -> io::Result<()> {
    append_int(bytes, i32::try_from(value.len()).map_err(|_| invalid())?);
    bytes.extend_from_slice(value.as_bytes());
    while bytes.len() % 4 != 0 { bytes.push(0); }
    Ok(())
}
fn pickle_command(log: &mut Vec<u8>, id: u8, body: Vec<u8>) -> io::Result<()> {
    let mut payload = Vec::new();
    append_int(&mut payload, i32::try_from(body.len()).map_err(|_| invalid())?);
    payload.extend_from_slice(&body);
    append_record(log, id, &payload)
}

/// Encodes the current tabs as a clean Chromium session.
///
/// # Errors
/// Rejects URLs or tab counts that cannot fit a session command.
pub fn encode(tabs: &[RestoredTab]) -> io::Result<Vec<u8>> {
    let mut log = b"SNSS\x03\0\0\0".to_vec();
    append_record(&mut log, 9, &[1, 0, 0, 0, 0, 0, 0, 0])?;
    let mut namespaces = std::collections::BTreeSet::new();
    for (index, tab) in tabs.iter().enumerate() {
        if !namespaces.insert(&tab.namespace) { return Err(invalid()); }
        let id = i32::try_from(index + 2).map_err(|_| invalid())?;
        let order = i32::try_from(index).map_err(|_| invalid())?;
        append_tab(&mut log, 1, id, order, tab)?;
    }
    append_record(&mut log, 255, &[])?;
    Ok(log)
}

fn append_tab(log: &mut Vec<u8>, window: i32, id: i32, order: i32, tab: &RestoredTab) -> io::Result<()> {
    if !valid_namespace(&tab.namespace) { return Err(invalid()); }
    let mut pair = Vec::new();
    append_int(&mut pair, window);
    append_int(&mut pair, id);
    append_record(log, 0, &pair)?;
    pair.clear();
    append_int(&mut pair, id);
    append_int(&mut pair, order);
    append_record(log, 2, &pair)?;
    let mut association = Vec::new();
    append_int(&mut association, id);
    append_string(&mut association, &tab.namespace)?;
    pickle_command(log, 19, association)?;
    pair.clear();
    append_int(&mut pair, id);
    append_int(&mut pair, 0);
    append_record(log, 7, &pair)?;
    let mut navigation = Vec::new();
    append_int(&mut navigation, id);
    append_int(&mut navigation, 0);
    append_string(&mut navigation, &tab.url)?;
    append_string(&mut navigation, "")?;
    append_string(&mut navigation, "")?;
    append_int(&mut navigation, 0);
    pickle_command(log, 6, navigation)
}

fn append_navigation(log: &mut Vec<u8>, id: i32, index: i32, url: &str) -> io::Result<()> {
    let mut navigation = Vec::new();
    append_int(&mut navigation, id);
    append_int(&mut navigation, index);
    append_string(&mut navigation, url)?;
    append_string(&mut navigation, "")?;
    append_string(&mut navigation, "")?;
    append_int(&mut navigation, 0);
    pickle_command(log, 6, navigation)?;
    let mut selected = Vec::new();
    append_int(&mut selected, id);
    append_int(&mut selected, index);
    append_record(log, 7, &selected)
}

fn append_prune(log: &mut Vec<u8>, id: i32, first: i32, count: i32) -> io::Result<()> {
    let mut payload = Vec::new();
    for value in [id, first, count] { append_int(&mut payload, value); }
    append_record(log, 24, &payload)
}

fn append_history(log: &mut Vec<u8>, id: i32, retained: &[i32], last: i32,
                  current_url: &str, urls: &[String], final_url: &str) -> io::Result<()> {
    let extra = (urls.last().map_or(current_url, String::as_str) != final_url).then_some(final_url);
    let added = urls.len().checked_add(usize::from(extra.is_some())).ok_or_else(invalid)?;
    if added == 0 { return Ok(()); }

    let mut index = *retained.last().ok_or_else(invalid)?;
    if index < last {
        let first = index.checked_add(1).ok_or_else(invalid)?;
        let end = last.checked_add(1).ok_or_else(invalid)?;
        append_prune(log, id, first, end.checked_sub(first).ok_or_else(invalid)?)?;
    }
    let keep_old = MAX_SESSION_HISTORY_ENTRIES.saturating_sub(added);
    let evicted = retained.len().saturating_sub(keep_old);
    if evicted > 0 {
        let end = retained[evicted - 1].checked_add(1).ok_or_else(invalid)?;
        append_prune(log, id, 0, end)?;
        index = index.checked_sub(end).ok_or_else(invalid)?;
    }
    for url in urls.iter().map(String::as_str).chain(extra).skip(added.saturating_sub(MAX_SESSION_HISTORY_ENTRIES)) {
        index = index.checked_add(1).ok_or_else(invalid)?;
        append_navigation(log, id, index, url)?;
    }
    Ok(())
}

fn update_log(mut log: Vec<u8>, tabs: &[SessionUpdate], selected_index: Option<usize>) -> io::Result<Vec<u8>> {
    let (previous, mut next_id, _) = replay(&log)?;
    if previous.is_empty() && tabs.is_empty() { return Ok(log); }
    let window = match previous.first() {
        Some(entry) => entry.window,
        None => {
            next_id = next_id.checked_add(1).ok_or_else(invalid)?;
            let mut payload = Vec::new();
            append_int(&mut payload, next_id);
            append_int(&mut payload, 0);
            append_record(&mut log, 9, &payload)?;
            next_id
        }
    };
    let mut seen = std::collections::BTreeSet::new();
    for update in tabs {
        if !valid_namespace(&update.tab.namespace) || !seen.insert(&update.tab.namespace) { return Err(invalid()); }
    }
    for entry in &previous {
        match tabs.iter().find(|update| update.tab.namespace == entry.tab.namespace) {
            Some(update) => {
                let mut urls = update.navigations.as_slice();
                if urls.first() == Some(&entry.tab.url) { urls = &urls[1..]; }
                append_history(&mut log, entry.id, &entry.retained_indices, entry.last,
                    &entry.tab.url, urls, &update.tab.url)?;
            }
            None => {
                let mut closed = vec![0; 16];
                closed[..4].copy_from_slice(&entry.id.to_le_bytes());
                append_record(&mut log, 16, &closed)?;
            }
        }
    }
    for (order, update) in tabs.iter().enumerate() {
        if previous.iter().any(|entry| entry.tab.namespace == update.tab.namespace) { continue; }
        next_id = next_id.checked_add(1).ok_or_else(invalid)?;
        let initial = update.navigations.first().unwrap_or(&update.tab.url);
        let first = RestoredTab { url: initial.clone(), namespace: update.tab.namespace.clone() };
        append_tab(&mut log, window, next_id, i32::try_from(order).map_err(|_| invalid())?, &first)?;
        append_history(&mut log, next_id, &[0], 0, initial,
            update.navigations.get(1..).unwrap_or_default(), &update.tab.url)?;
    }
    for (order, update) in tabs.iter().enumerate() {
        if let Some(entry) = previous.iter().find(|entry| entry.tab.namespace == update.tab.namespace) {
            let mut position = Vec::new();
            append_int(&mut position, entry.id);
            append_int(&mut position, i32::try_from(order).map_err(|_| invalid())?);
            append_record(&mut log, 2, &position)?;
        }
    }
    if let Some(index) = selected_index {
        let mut selected = Vec::new();
        append_int(&mut selected, window);
        append_int(&mut selected, i32::try_from(index).map_err(|_| invalid())?);
        append_record(&mut log, 8, &selected)?;
        if previous.is_empty() { append_record(&mut log, 20, &window.to_le_bytes())?; }
    }
    Ok(log)
}

/// Writes a clean tab session to the Chromium profile.
///
/// # Errors
/// Returns an error when the log cannot be encoded or durably written.
pub fn write(profile: &Path, tabs: &[RestoredTab]) -> io::Result<()> {
    SessionLease::open(profile)?.save(tabs)
}

fn write_snapshot(profile: &Path, expected: &Option<(PathBuf, Vec<u8>)>, tabs: &[SessionUpdate], selected: Option<usize>) -> io::Result<()> {
    let log = match expected {
        Some((_, bytes)) => update_log(bytes.clone(), tabs, selected)?,
        None => {
            let empty = encode(&[])?;
            update_log(empty, tabs, selected)?
        }
    };
    let directory = profile.join("Default/Sessions");
    std::fs::create_dir_all(&directory)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(io::Error::other)?;
    let mut timestamp = u64::try_from(now.as_micros().checked_add(11_644_473_600_000_000).ok_or_else(invalid)?).map_err(|_| invalid())?;
    for entry in std::fs::read_dir(&directory)? {
        let name = entry?.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(previous) = name.strip_prefix("Session_").and_then(|value| value.parse::<u64>().ok()) else { continue };
        timestamp = timestamp.max(previous.checked_add(1).ok_or_else(invalid)?);
    }
    write_at_checked(&directory, u128::from(timestamp), &log, || {
        if &snapshot(profile)? != expected {
            return Err(io::Error::new(ErrorKind::AlreadyExists, "session changed before publication"));
        }
        Ok(())
    })
}

#[cfg(test)]
fn write_at(directory: &Path, timestamp: u128, log: &[u8]) -> io::Result<()> {
    write_at_checked(directory, timestamp, log, || Ok(()))
}

fn write_at_checked(directory: &Path, timestamp: u128, log: &[u8], check: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    use std::io::Write;
    let destination = directory.join(format!("Session_{timestamp}"));
    let temporary = directory.join(format!(".Session_{timestamp}.tmp"));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
    let mut temporary_owned = true;
    let result = (|| {
        file.write_all(log)?;
        file.sync_all()?;
        check()?;
        std::fs::hard_link(&temporary, &destination)?;
        std::fs::remove_file(&temporary)?;
        temporary_owned = false;
        std::fs::File::open(&directory)?.sync_all()
    })();
    if result.is_err() && temporary_owned && let Err(error) = std::fs::remove_file(&temporary) && error.kind() != ErrorKind::NotFound {
        eprintln!("could not remove session log temporary file: {error}");
    }
    result
}
