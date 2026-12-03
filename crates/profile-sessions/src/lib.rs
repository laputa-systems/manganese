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
    if data.get(..8) != Some(b"SNSS\x03\0\0\0") { return Err(invalid()); }
    let mut cursor = 8;
    let mut tabs = BTreeMap::<i32, Tab>::new();
    let mut marked = false;
    while cursor < data.len() {
        let size = u16::from_le_bytes(data.get(cursor..cursor + 2).ok_or_else(invalid)?.try_into().map_err(|_| invalid())?) as usize;
        cursor += 2;
        let end = cursor.checked_add(size).ok_or_else(invalid)?;
        let record = data.get(cursor..end).ok_or_else(invalid)?;
        let (&id, payload) = record.split_first().ok_or_else(invalid)?;
        cursor = end;
        match id {
            0 => { let window = int(payload, 0)?; tabs.entry(int(payload, 4)?).or_default().window = Some(window); }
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
                if namespace.len() != 36 || !namespace.is_ascii() { return Err(invalid()); }
                tabs.entry(tab).or_default().namespace = Some(namespace);
            }
            5 | 11 | 24 => return Err(io::Error::new(ErrorKind::Unsupported, "session navigation pruning is unsupported")),
            255 => marked = true,
            _ => {}
        }
    }
    if !marked { return Err(invalid()); }
    let mut restored = Vec::new();
    for (_, tab) in tabs {
        let (Some(_), Some(namespace)) = (tab.window, tab.namespace) else { continue };
        let Some((_, url)) = tab.navigations.range(tab.selected..).next().or_else(|| tab.navigations.last_key_value()) else { continue };
        restored.push((tab.order, RestoredTab { url: url.clone(), namespace }));
    }
    restored.sort_by_key(|(order, _)| *order);
    Ok(restored.into_iter().map(|(_, tab)| tab).collect())
}

/// Opens the latest Chromium session file in a profile.
///
/// # Errors
/// Returns an error when the directory or selected log cannot be read or decoded.
pub fn read(profile: &Path) -> io::Result<Vec<RestoredTab>> {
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
    decode(&std::fs::read(path)?)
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
            record(&mut log, 6, &pickled(&[tab, 0], "http://one.test/"));
            record(&mut log, 6, &pickled(&[tab, 1], "http://two.test/"));
            record(&mut log, 7, &pair(tab, 1));
        }
        record(&mut log, 16, &pair(2, 0));
        record(&mut log, 255, &[]);
        assert_eq!(decode(&log).unwrap(), vec![RestoredTab { url: "http://two.test/".into(), namespace: namespace.into() }]);
        log.pop();
        assert!(decode(&log).is_err());
    }
}
