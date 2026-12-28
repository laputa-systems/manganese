//! Browser-side unpacked MV3 content scripts and extension documents. The renderer receives source and a
//! document-local world slot. It never sees a directory or a file descriptor.

use base64::Engine as _;
use devtools_endpoint::{cbor::{Token, Tokenizer}, json_parser::to_cbor, registry::ExtensionInfo};
use graviola::hashing::{Hash, Sha256};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use std::fs::File;
use std::io::{self, Read};
use std::rc::Rc;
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
    package: Option<Rc<ExtensionPackage>>,
}

pub(crate) struct ExtensionPackage {
    pub(crate) id: String,
    pub(crate) storage: Option<profile_local_storage::StorageKey>,
    pages: std::collections::HashMap<String, Vec<u8>>,
    assets: std::collections::HashMap<String, Vec<u8>>,
}

impl ExtensionPackage {
    fn read(dir: &File, id: &str, pages: &[&str], budget: &mut usize,
            storage: Option<profile_local_storage::StorageKey>) -> io::Result<Self> {
        // Package only local documents and parser assets. After startup
        // neither a URL nor a renderer message can name a filesystem object.
        let filename = |s: &str| s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'));
        let mut documents = std::collections::HashMap::new();
        for name in pages {
            if !filename(name) || !name.ends_with(".html") { return Err(invalid()); }
            let url = format!("chrome-extension://{id}/{name}");
            if documents.contains_key(&url) { continue; }
            let html = read(dir, name, (*budget).min(web_protocol::MAX_HTML))?.into_bytes();
            *budget -= html.len();
            documents.insert(url, html);
        }
        let mut assets = std::collections::HashMap::new();
        let mut remaining = 512;
        let mut queue = vec![(dir.try_clone()?, "")];
        while let Some((root, prefix)) = queue.pop() {
            for entry in rustix::fs::Dir::read_from(&root)? {
                if remaining == 0 { return Err(invalid()); }
                remaining -= 1;
                let entry = entry?;
                let Ok(file) = entry.file_name().to_str() else { continue; };
                if file == "chunks" && prefix.is_empty() {
                    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
                    let child = openat2(&root, file, flags, Mode::empty(), ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS)?;
                    queue.push((File::from(child), "/chunks"));
                    continue;
                }
                if !filename(file) || !(file.ends_with(".css") || file.ends_with(".js")) { continue; }
                let body = read(&root, file, *budget)?.into_bytes();
                *budget -= body.len();
                if assets.insert(format!("{prefix}/{file}"), body).is_some() { return Err(invalid()); }
            }
        }
        Ok(Self { id: id.to_owned(), pages: documents, assets, storage })
    }

    pub(crate) fn resource(&self, path: &str, destination: web_protocol::Destination)
        -> Result<crate::network::Resource, web_protocol::FetchFailure>
    {
        use web_protocol::{Destination, FetchFailure};
        match destination {
            Destination::Style if path.ends_with(".css") => {}
            Destination::ClassicScript if path.ends_with(".js") => {}
            _ => return Err(FetchFailure::Unsupported),
        }
        let body = self.assets.get(path).ok_or(FetchFailure::Resource)?;
        Ok(crate::network::Resource { path: path.to_owned(), body: body.clone(), child: None })
    }
}

struct ContentScript {
    origins: Vec<Url>,
    scripts: Vec<String>,
    world: Option<WorldSlot>,
}

impl Injection {
    pub(crate) fn document(&self, address: &str) -> Option<(Rc<ExtensionPackage>, Vec<u8>, String)> {
        let package = self.package.as_ref()?;
        let html = package.pages.get(address)?;
        Some((Rc::clone(package), html.clone(), self.runtime.clone()?))
    }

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
    io::Error::new(io::ErrorKind::InvalidData, "invalid or unsupported unpacked MV3 extension")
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

fn action_popup(tokens: &mut Tokenizer<'_>) -> io::Result<String> {
    begin(tokens, Token::MapStart)?;
    let mut title = None;
    let mut popup = None;
    while tokens.token() != Token::Stop {
        match string(tokens)?.as_str() {
            "default_title" if title.is_none() => title = Some(string(tokens)?),
            "default_popup" if popup.is_none() => popup = Some(string(tokens)?),
            _ => return Err(invalid()),
        }
    }
    tokens.next();
    popup.ok_or_else(invalid)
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
    let mut package_bytes = web_protocol::MAX_RESOURCE;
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
        let mut options_page = None;
        let mut popup = None;
        let mut storage = false;
        let mut active_tab = false;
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
                "permissions" if !storage && !active_tab => {
                    for permission in strings(&mut tokens)? {
                        match permission.as_str() {
                            "storage" if !storage => storage = true,
                            "activeTab" if !active_tab => active_tab = true,
                            _ => return Err(invalid()),
                        }
                    }
                }
                "action" if popup.is_none() => popup = Some(action_popup(&mut tokens)?),
                "options_page" if options_page.is_none() => options_page = Some(string(&mut tokens)?),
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
        let pages: Vec<_> = options_page.iter().chain(&popup).map(String::as_str).collect();
        if !mv3 || (groups.is_empty() && pages.is_empty()) { return Err(invalid()); }
        if storage && (pages.is_empty() || !groups.is_empty()) { return Err(invalid()); }
        if active_tab && popup.is_none() { return Err(invalid()); }
        let id = extension_id(key.as_deref().unwrap_or(identity));
        if inventory.iter().any(|item| item.id == id) { return Err(invalid()); }
        let package = if pages.is_empty() { None } else {
            let area = storage.then(|| profile_local_storage::StorageKey::extension_local(
                &id, &extension_id(identity))).transpose().map_err(|_| invalid())?;
            Some(Rc::new(ExtensionPackage::read(&dir, &id, &pages, &mut package_bytes, area)?))
        };
        let runtime = if package.is_some() || groups.iter().any(|group| group.world.is_some()) {
            count = count.checked_sub(1).ok_or_else(invalid)?;
            let mut source = runtime_script(&id, &text);
            if package.is_some() {
                source.push_str(";\n(");
                source.push_str(include_str!("extension-action.js"));
                source.push_str(")(");
                if storage { source.push_str(include_str!("extension-storage.js")); }
                source.push(')');
            }
            remaining = remaining.checked_sub(source.encode_utf16().count() * 2).ok_or_else(invalid)?;
            Some(source)
        } else {
            None
        };
        scripts.push(Injection { id: id.clone(), groups, runtime, package });
        inventory.push(ExtensionInfo {
            popup: popup.map(|page| format!("chrome-extension://{id}/{page}")),
            options: options_page.map(|page| format!("chrome-extension://{id}/{page}")), active_tab,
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
            runtime: Some("init".into()), package: None,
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
    fn packaged_resources_require_the_declared_type_and_exact_name() {
        use web_protocol::Destination::{ChildDocument, ClassicScript, Image, Style};
        let page = ExtensionPackage {
            id: "a".repeat(32), storage: None,
            pages: Default::default(),
            assets: [("/options.js".into(), vec![1]), ("/options.css".into(), vec![2])].into(),
        };
        assert_eq!(page.resource("/options.js", ClassicScript).unwrap().body, [1]);
        assert_eq!(page.resource("/options.css", Style).unwrap().body, [2]);
        for destination in [Image, Style, ChildDocument] {
            assert!(page.resource("/options.js", destination).is_err());
        }
        for name in ["/options.css", "/options.js?q", "/other.js"] {
            assert!(page.resource(name, ClassicScript).is_err());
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
