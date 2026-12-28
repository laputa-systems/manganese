//! Browser-side unpacked MV3 scripts. The renderer receives source and a
//! document-local world slot. It never sees a directory or a file descriptor.

use base64::Engine as _;
use devtools_endpoint::{cbor::{Token, Tokenizer}, json_parser::to_cbor, registry::ExtensionInfo};
use graviola::hashing::{Hash, Sha256};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use std::fs::File;
use std::io::{self, Read};
use url_parser::Url;
use web_protocol::{MAX_PRELOADS, MAX_SCRIPT, WorldSlot};

pub(crate) struct Loaded {
    pub inventory: Vec<ExtensionInfo>,
    pub scripts: Vec<Injection>,
}

// Chromium encodes the first 128 bits of SHA-256 using digits a through p.
// A manifest key supplies the public identity bytes, never an installation grant.
fn extension_id(identity: &[u8]) -> String {
    let hash = Sha256::hash(identity);
    hash.as_ref()[..16].iter().flat_map(|b| [char::from(b'a' + (b >> 4)), char::from(b'a' + (b & 15))]).collect()
}

pub(crate) struct Injection {
    pub(crate) id: String,
    groups: Vec<ContentScript>,
    runtime: Option<String>,
}

struct ContentScript {
    origins: Vec<Url>,
    scripts: Vec<String>,
    world: Option<WorldSlot>,
}

impl Injection {
    pub(crate) fn append(&self, url: &Url, batch: &mut Vec<(Option<WorldSlot>, String)>) {
        let mut runtime = self.runtime.as_ref();
        for group in &self.groups {
            if !group.origins.iter().any(|p| p.scheme() == url.scheme() && p.host() == url.host()) {
                continue;
            }
            if group.world.is_some() && let Some(source) = runtime.take() {
                batch.push((group.world, source.clone()));
            }
            batch.extend(group.scripts.iter().map(|script| (group.world, script.clone())));
        }
    }
}

fn runtime_script(id: &str, manifest: &str) -> String {
    use devtools_endpoint::json::protocol_string;
    let mut source = String::from(include_str!("extension-runtime.js"));
    source.push('(');
    protocol_string(id, &mut source);
    source.push(',');
    protocol_string(manifest, &mut source);
    source.push(')');
    source
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid or unsupported unpacked MV3 content script")
}

fn read(dir: &File, path: &str, limit: usize) -> io::Result<String> {
    if path.split('/').any(|part| matches!(part, "" | "." | "..")) { return Err(invalid()); }
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    let file = File::from(openat2(dir, path, flags, Mode::empty(), ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS)?);
    if !file.metadata()?.is_file() { return Err(invalid()); }
    let mut text = String::new();
    file.take(limit as u64 + 1).read_to_string(&mut text)?;
    if text.len() > limit { return Err(invalid()); }
    Ok(text)
}

fn string(tokens: &mut Tokenizer<'_>) -> io::Result<String> {
    let value = match tokens.token() {
        Token::String8 => String::from_utf8(tokens.string8().to_vec()).map_err(|_| invalid())?,
        Token::String16 => tokens.string16(),
        _ => return Err(invalid()),
    };
    tokens.next();
    if value.is_empty() || value.contains(['\0', char::REPLACEMENT_CHARACTER]) { return Err(invalid()); }
    Ok(value)
}

fn begin(tokens: &mut Tokenizer<'_>, start: Token) -> io::Result<()> {
    if tokens.token() != Token::Envelope { return Err(invalid()); }
    tokens.enter_envelope();
    if tokens.token() != start { return Err(invalid()); }
    tokens.next();
    Ok(())
}

fn strings(tokens: &mut Tokenizer<'_>) -> io::Result<Vec<String>> {
    begin(tokens, Token::ArrayStart)?;
    let mut list = Vec::new();
    while tokens.token() != Token::Stop {
        list.push(string(tokens)?);
    }
    tokens.next();
    if list.is_empty() { return Err(invalid()); }
    Ok(list)
}

fn pattern(value: &str) -> io::Result<Url> {
    let (scheme, authority) = value.strip_suffix("/*").and_then(|s| s.split_once("://")).ok_or_else(invalid)?;
    if !matches!(scheme, "http" | "https") || authority.is_empty()
        || !authority.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-')) {
        return Err(invalid());
    }
    let url = Url::parse(value).map_err(|_| invalid())?;
    if !url.host_str().is_some_and(|host| host.eq_ignore_ascii_case(authority)) { return Err(invalid()); }
    Ok(url)
}

fn content_script(
    tokens: &mut Tokenizer<'_>, dir: &File, slot: WorldSlot, remaining: &mut usize, count: &mut usize,
) -> io::Result<ContentScript> {
    begin(tokens, Token::MapStart)?;
    let (mut matches, mut files, mut world) = (None, None, None);
    let mut start = false;
    while tokens.token() != Token::Stop {
        match string(tokens)?.as_str() {
            "matches" if matches.is_none() => matches = Some(strings(tokens)?),
            "js" if files.is_none() => files = Some(strings(tokens)?),
            "run_at" if !start && string(tokens)? == "document_start" => start = true,
            "world" if world.is_none() => world = Some(string(tokens)?),
            _ => return Err(invalid()),
        }
    }
    tokens.next();
    if !start { return Err(invalid()); }
    let world = match world.as_deref() {
        None | Some("ISOLATED") => Some(slot),
        Some("MAIN") => None,
        Some(_) => return Err(invalid()),
    };
    let origins = matches.ok_or_else(invalid)?.iter().map(|s| pattern(s)).collect::<io::Result<_>>()?;
    let mut scripts = Vec::new();
    for path in files.ok_or_else(invalid)? {
        *count = count.checked_sub(1).ok_or_else(invalid)?;
        let source = read(dir, &path, *remaining / 2 * 3)?;
        *remaining = remaining.checked_sub(source.encode_utf16().count() * 2).ok_or_else(invalid)?;
        scripts.push(source);
    }
    Ok(ContentScript { origins, scripts, world })
}

fn version(value: &str) -> bool {
    let mut nonzero = false;
    for (index, part) in value.split('.').enumerate() {
        if index >= 4 || (part.len() > 1 && part.starts_with('0')) || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let Ok(number) = part.parse::<u16>() else { return false; };
        nonzero |= number != 0;
    }
    nonzero
}

pub(crate) fn load(paths: Option<&str>, profile: Option<&std::path::Path>) -> io::Result<Loaded> {
    if let Some(paths) = paths {
        return read_extensions(paths.split(',').map(std::path::Path::new), true);
    }
    // The appliance places its CDP install under the profile before launch.
    // Never interpret a CDP path as a request for browser filesystem access.
    if let Some(profile) = profile {
        let path = profile.join("extension");
        if path.try_exists()? {
            return read_extensions(std::iter::once(path.as_path()), false);
        }
    }
    Ok(Loaded { inventory: Vec::new(), scripts: Vec::new() })
}

fn read_extensions<'a>(paths: impl Iterator<Item = &'a std::path::Path>, enabled: bool) -> io::Result<Loaded> {
    let mut inventory = Vec::<ExtensionInfo>::new();
    let mut scripts = Vec::new();
    let mut remaining = MAX_SCRIPT;
    let mut count = MAX_PRELOADS;
    let mut roots = std::collections::HashSet::new();
    for (index, path) in paths.enumerate() {
        let slot = WorldSlot::new(u8::try_from(index + 1).map_err(|_| invalid())?).map_err(|_| invalid())?;
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let dir = File::from(openat2(CWD, path, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS)?);
        let canonical = std::fs::canonicalize(path)?;
        if enabled && canonical.as_os_str() != path.as_os_str() { return Err(invalid()); }
        let identity = canonical.as_os_str().as_encoded_bytes();
        use std::os::unix::fs::MetadataExt;
        let metadata = dir.metadata()?;
        if !roots.insert((metadata.dev(), metadata.ino())) { return Err(invalid()); }
        let text = read(&dir, "manifest.json", 64 << 10)?;
        let data = to_cbor(text.as_bytes()).map_err(|_| invalid())?;
        let mut tokens = Tokenizer::new(&data);
        begin(&mut tokens, Token::MapStart)?;
        let (mut mv3, mut name, mut number) = (false, None, None);
        let mut key = None;
        let mut groups = Vec::new();
        while tokens.token() != Token::Stop {
            match string(&mut tokens)?.as_str() {
                "manifest_version" if !mv3 && tokens.token() == Token::Int32(3) => {
                    tokens.next();
                    mv3 = true;
                }
                "key" if key.is_none() => {
                    let bytes = base64::engine::general_purpose::STANDARD.decode(string(&mut tokens)?)
                        .map_err(|_| invalid())?;
                    if bytes.is_empty() { return Err(invalid()); }
                    key = Some(bytes);
                }
                "name" if name.is_none() => name = Some(string(&mut tokens)?),
                "version" if number.is_none() => number = Some(string(&mut tokens)?),
                "content_scripts" if groups.is_empty() => {
                    begin(&mut tokens, Token::ArrayStart)?;
                    while tokens.token() != Token::Stop {
                        groups.push(content_script(&mut tokens, &dir, slot, &mut remaining, &mut count)?);
                    }
                    if groups.is_empty() { return Err(invalid()); }
                    tokens.next();
                }
                _ => return Err(invalid()),
            }
        }
        if !mv3 || groups.is_empty() { return Err(invalid()); }
        let id = extension_id(key.as_deref().unwrap_or(identity));
        if inventory.iter().any(|item| item.id == id) { return Err(invalid()); }
        let runtime = if groups.iter().any(|group| group.world.is_some()) {
            count = count.checked_sub(1).ok_or_else(invalid)?;
            let source = runtime_script(&id, &text);
            remaining = remaining.checked_sub(source.encode_utf16().count() * 2).ok_or_else(invalid)?;
            Some(source)
        } else {
            None
        };
        scripts.push(Injection { id: id.clone(), groups, runtime });
        inventory.push(ExtensionInfo {
            id, enabled, path: canonical, name: name.ok_or_else(invalid)?,
            version: number.filter(|value| version(value)).ok_or_else(invalid)?,
        });
    }
    Ok(Loaded { inventory, scripts })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_on_final_scheme_and_exact_host_across_ports() {
        let world = Some(WorldSlot::new(1).unwrap());
        let group = |world, file: &str| ContentScript {
            origins: vec![pattern("https://example.com/*").unwrap()],
            scripts: vec![file.to_owned()],
            world,
        };
        let injection = Injection {
            id: "orders".into(),
            groups: vec![group(None, "ordinary"), group(world, "1"), group(world, "2")],
            runtime: Some("init".into()),
        };
        let mut batch = Vec::new();
        for url in ["http://example.com/", "https://a.example.com/", "https://example.com@else.test/"] {
            injection.append(&Url::parse(url).unwrap(), &mut batch);
        }
        assert!(batch.is_empty());
        injection.append(&Url::parse("https://example.com:4433/checkout").unwrap(), &mut batch);
        assert_eq!(batch, [(None, "ordinary".into()), (world, "init".into()), (world, "1".into()), (world, "2".into())]);
        for value in ["*://example.com/*", "http://*/*", "http://a:80/*", "http://a/path/*", "file://a/*", "http://127.1/*"] {
            assert!(pattern(value).is_err(), "{value}");
        }
    }

    #[test]
    fn bounded_version_components() {
        for value in ["0", "01", "1.1.1.1.1", "1.2.", "+1", "65536"] {
            assert!(!version(value), "{value}");
        }
        assert!(version("0.1.0.65535"));
    }
}
