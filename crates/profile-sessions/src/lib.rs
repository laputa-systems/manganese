mod storage;
pub use storage::SessionStorage;

use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::path::Path;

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

/// Replays a cleartext Chromium session command log.
///
/// # Errors
/// Rejects invalid headers, truncated records, and unsupported navigation pruning.
pub fn decode(data: &[u8]) -> io::Result<Vec<RestoredTab>> {
    Ok(replay(data)?.0.into_iter().map(|(_, _, _, tab)| tab).collect())
}

fn replay(data: &[u8]) -> io::Result<(Vec<(i32, i32, i32, RestoredTab)>, i32)> {
    if data.get(..8) != Some(b"SNSS\x03\0\0\0") { return Err(invalid()); }
    let mut cursor = 8;
    let mut tabs = BTreeMap::<i32, Tab>::new();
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
            0 => { let window = int(payload, 0)?; let tab = int(payload, 4)?; max_id = max_id.max(window).max(tab); tabs.entry(tab).or_default().window = Some(window); }
            2 => { tabs.entry(int(payload, 0)?).or_default().order = int(payload, 4)?; }
            6 => {
                let body = pickle(payload)?;
                let tab = int(body, 0)?;
                let index = int(body, 4)?;
                let url = string(body, 8)?;
                tabs.entry(tab).or_default().navigations.insert(index, url);
            }
            7 => { tabs.entry(int(payload, 0)?).or_default().selected = int(payload, 4)?; }
            16 => { tabs.remove(&int(payload, 0)?); }
            17 => { let window = int(payload, 0)?; tabs.retain(|_, tab| tab.window != Some(window)); }
            19 => {
                let body = pickle(payload)?;
                let tab = int(body, 0)?;
                let namespace = string(body, 4)?;
                max_id = max_id.max(tab);
                if !valid_namespace(&namespace) { return Err(invalid()); }
                tabs.entry(tab).or_default().namespace = Some(namespace);
            }
            5 | 11 | 24 => return Err(io::Error::new(ErrorKind::Unsupported, "session navigation pruning is unsupported")),
            255 => marked = true,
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
        if windows.len() > 1 || tab.navigations.len() > 1 {
            return Err(io::Error::new(ErrorKind::Unsupported, "multiple windows or navigation history are unsupported"));
        }
        let namespace = tab.namespace.ok_or_else(|| io::Error::new(ErrorKind::Unsupported, "tab has no session namespace"))?;
        if !namespaces.insert(namespace.clone()) { return Err(invalid()); }
        let (_, url) = tab.navigations.range(tab.selected..).next().or_else(|| tab.navigations.last_key_value()).ok_or_else(invalid)?;
        restored.push((tab.order, id, window, RestoredTab { url: url.clone(), namespace }));
    }
    restored.sort_by_key(|(order, _, _, _)| *order);
    Ok((restored.into_iter().map(|(order, id, window, tab)| (id, window, order, tab)).collect(), max_id))
}

/// Opens the latest Chromium session file in a profile.
///
/// # Errors
/// Returns an error when the directory or selected log cannot be read or decoded.
pub fn read(profile: &Path) -> io::Result<Vec<RestoredTab>> {
    decode(&read_log(profile)?)
}

fn read_log(profile: &Path) -> io::Result<Vec<u8>> {
    let directory = profile.join("Default/Sessions");
    let mut newest = None;
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        let Some(suffix) = name.strip_prefix("Session_") else { continue };
        let Ok(timestamp) = suffix.parse::<u64>() else { continue };
        if newest.as_ref().is_none_or(|(previous, _)| timestamp > *previous) { newest = Some((timestamp, path)); }
    }
    let (_, path) = newest.ok_or_else(|| io::Error::new(ErrorKind::NotFound, "no Chromium session log"))?;
    std::fs::read(path)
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
    fn replays_navigation_and_namespace_and_excludes_closed_tabs() {
        let mut log = b"SNSS\x03\0\0\0".to_vec();
        let namespace = "1841bc88_e4bd_4a45_b447_7f4c8720c6b2";
        for tab in [1, 2] {
            record(&mut log, 0, &pair(8, tab));
            record(&mut log, 19, &pickled(&[tab], namespace));
            record(&mut log, 6, &pickled(&[tab, 0], "http://two.test/"));
            record(&mut log, 7, &pair(tab, 0));
        }
        record(&mut log, 16, &pair(2, 0));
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

fn update_log(mut log: Vec<u8>, tabs: &[RestoredTab]) -> io::Result<Vec<u8>> {
    let (previous, mut next_id) = replay(&log)?;
    let Some(window) = previous.first().map(|(_, window, _, _)| *window) else {
        return Err(io::Error::new(ErrorKind::Unsupported, "restoring an empty session is unsupported"));
    };
    let mut seen = std::collections::BTreeSet::new();
    for tab in tabs {
        if !valid_namespace(&tab.namespace) || !seen.insert(&tab.namespace) { return Err(invalid()); }
    }
    for (id, _, _, old) in &previous {
        match tabs.iter().find(|tab| tab.namespace == old.namespace) {
            Some(tab) if tab.url == old.url => {}
            Some(_) => return Err(io::Error::new(ErrorKind::Unsupported, "changing restored navigation is unsupported")),
            None => {
                let mut closed = vec![0; 16];
                closed[..4].copy_from_slice(&id.to_le_bytes());
                append_record(&mut log, 16, &closed)?;
            }
        }
    }
    for (order, tab) in tabs.iter().enumerate() {
        if previous.iter().any(|(_, _, _, old)| old.namespace == tab.namespace) { continue; }
        next_id = next_id.checked_add(1).ok_or_else(invalid)?;
        append_tab(&mut log, window, next_id, i32::try_from(order).map_err(|_| invalid())?, tab)?;
    }
    Ok(log)
}

/// Writes a clean tab session to the Chromium profile.
///
/// # Errors
/// Returns an error when the log cannot be encoded or durably written.
pub fn write(profile: &Path, tabs: &[RestoredTab]) -> io::Result<()> {
    use std::io::Write;
    let log = match read_log(profile) {
        Ok(previous) => update_log(previous, tabs)?,
        Err(error) if error.kind() == ErrorKind::NotFound => encode(tabs)?,
        Err(error) => return Err(error),
    };
    let directory = profile.join("Default/Sessions");
    std::fs::create_dir_all(&directory)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(io::Error::other)?;
    let mut timestamp = now.as_micros().checked_add(11_644_473_600_000_000).ok_or_else(invalid)?;
    for entry in std::fs::read_dir(&directory)? {
        let name = entry?.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(previous) = name.strip_prefix("Session_").and_then(|value| value.parse::<u128>().ok()) else { continue };
        timestamp = timestamp.max(previous.checked_add(1).ok_or_else(invalid)?);
    }
    let destination = directory.join(format!("Session_{timestamp}"));
    let temporary = directory.join(format!(".Session_{timestamp}.tmp"));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
        file.write_all(&log)?;
        file.sync_all()?;
        std::fs::rename(&temporary, &destination)?;
        std::fs::File::open(&directory)?.sync_all()
    })();
    if result.is_err() && let Err(error) = std::fs::remove_file(&temporary) && error.kind() != ErrorKind::NotFound {
        eprintln!("could not remove session log temporary file: {error}");
    }
    result
}
