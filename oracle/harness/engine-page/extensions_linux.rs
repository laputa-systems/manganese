//! Browser-side unpacked MV3 content scripts and extension documents. The renderer receives source and a
//! document-local world slot. It never sees a directory or a file descriptor.

use crate::network::dedicated::background::{Background, Documents, Mailbox, Route};
use base64::Engine as _;
use devtools_endpoint::{cbor::{Token, Tokenizer}, json_parser::to_cbor, registry::ExtensionInfo};
use graviola::hashing::{Hash, Sha256};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use std::fs::File;
use std::io::{self, Read};
use std::rc::Rc;
use url_parser::Url;
use web_protocol::{MAX_PRELOADS, MAX_SCRIPT, WorldSlot};

#[path = "still_png.rs"]
mod still_png;

#[path = "extension-permissions.rs"]
pub(crate) mod permissions;

#[path = "request-rules.rs"]
mod rules;
pub(crate) use rules::HeaderRule;

pub(crate) struct Loaded {
    pub inventory: Vec<ExtensionInfo>,
    pub scripts: Vec<Injection>,
    pub workers: Vec<Background>,
}

// Chromium encodes the first 128 bits of SHA-256 using digits a through p.
// A manifest key supplies the public identity bytes, never an installation grant.
fn extension_id(identity: &[u8]) -> String {
    let hash = Sha256::hash(identity);
    hash.as_ref()[..16].iter().flat_map(|b| [char::from(b'a' + (b >> 4)), char::from(b'a' + (b & 15))]).collect()
}

pub(crate) struct NotificationIcon {
    pub(crate) url: String,
    pub(crate) size: usize,
    pub(crate) rgba: Vec<u8>,
}

pub(crate) struct Injection {
    pub(crate) id: String,
    pub(crate) withheld: Vec<String>,
    pub(crate) offscreen: Option<String>,
    pub(crate) downloads: bool,
    pub(crate) notification_icons: Vec<Rc<NotificationIcon>>,
    clipboard_write: bool,
    groups: Vec<ContentScript>,
    external: Vec<Url>,
    request_hosts: Vec<Url>,
    rule: Option<HeaderRule>,
    runtime: Option<String>,
    package: Option<Rc<ExtensionPackage>>,
    route: Option<Route>,
    scripting: bool,
}

pub(crate) struct ExtensionPackage {
    pub(crate) allow_wasm: bool,
    pub(crate) id: String,
    pub(crate) storage: Option<profile_local_storage::StorageKey>,
    pub(crate) listeners: Documents,
    hosts: Option<std::cell::RefCell<permissions::OptionalHosts>>,
    pages: std::collections::HashMap<String, Vec<u8>>,
    assets: std::collections::HashMap<String, Vec<u8>>,
}

impl ExtensionPackage {
    fn read(dir: &File, id: &str, pages: &[&str], budget: &mut usize, scripting: bool,
            storage: Option<profile_local_storage::StorageKey>, allow_wasm: bool) -> io::Result<Self> {
        // Package only local documents and parser assets. After startup
        // neither a URL nor a renderer message can name a filesystem object.
        let filename = |s: &str| s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'));
        let mut documents = std::collections::HashMap::new();
        let mut document = |root: &File, prefix: &str, file: &str, budget: &mut usize| -> io::Result<()> {
            let url = format!("chrome-extension://{id}{prefix}/{file}");
            if let std::collections::hash_map::Entry::Vacant(slot) = documents.entry(url) {
                let html = read(root, file, (*budget).min(web_protocol::MAX_HTML))?.into_bytes();
                *budget -= html.len();
                slot.insert(html);
            }
            Ok(())
        };
        for name in pages {
            if !filename(name) || !name.ends_with(".html") { return Err(invalid()); }
            document(dir, "", name, budget)?;
        }
        let mut assets = std::collections::HashMap::new();
        let mut remaining = 512;
        let mut queue = vec![(dir.try_clone()?, String::new())];
        while let Some((root, prefix)) = queue.pop() {
            for entry in rustix::fs::Dir::read_from(&root)? {
                if remaining == 0 { return Err(invalid()); }
                remaining -= 1;
                let entry = entry?;
                let Ok(file) = entry.file_name().to_str() else { continue; };
                if !filename(file) || matches!(file, "." | "..") { continue; }
                let injection = prefix == "/inject" || prefix.starts_with("/inject/");
                let feature = prefix == "/features" || prefix.starts_with("/features/");
                if (prefix.is_empty() && (matches!(file, "chunks" | "features") || (scripting && file == "inject")))
                    || ((injection || feature) && entry.file_type() == rustix::fs::FileType::Directory)
                {
                    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
                    let child = openat2(&root, file, flags, Mode::empty(), ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS)?;
                    queue.push((File::from(child), format!("{prefix}/{file}")));
                    continue;
                }
                if feature && file.ends_with(".html") {
                    document(&root, &prefix, file, budget)?;
                    continue;
                }
                let body = if allow_wasm && prefix.is_empty() && file.ends_with(".wasm") {
                    let mut bytes = Vec::new();
                    package_file(&root, file)?.take(*budget as u64 + 1).read_to_end(&mut bytes)?;
                    if bytes.len() > *budget { return Err(invalid()); }
                    bytes
                } else if file.ends_with(".js") || (!injection && file.ends_with(".css")) {
                    read(&root, file, *budget)?.into_bytes()
                } else {
                    continue;
                };
                *budget -= body.len();
                if assets.insert(format!("{prefix}/{file}"), body).is_some() { return Err(invalid()); }
            }
        }
        Ok(Self { id: id.to_owned(), pages: documents, assets, storage, allow_wasm, listeners: Documents::default(), hosts: None })
    }

    pub(crate) fn worker_asset(&self, path: &str) -> Option<&[u8]> {
        if !(path.ends_with(".js") || (self.allow_wasm && path.ends_with(".wasm"))) { return None; }
        self.assets.get(path).map(Vec::as_slice)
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
        if path.starts_with("/inject/") { return Err(FetchFailure::Resource); }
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
    pub(crate) fn allows_copy(&self, mailbox: &Mailbox, slot: WorldSlot) -> bool {
        self.clipboard_write && self.route.as_ref().is_some_and(|route| mailbox.world(route) == Some(slot))
    }

    pub(crate) fn script<'a>(&'a self, script: &'a web_protocol::ExtensionScript) -> Option<(&'a Route, &'a str, &'a str)> {
        if !self.scripting { return None; }
        let source = match script {
            web_protocol::ExtensionScript::File(path) | web_protocol::ExtensionScript::AllFramesFile(path)
                | web_protocol::ExtensionScript::MainFile(path) => {
                if !path.ends_with(".js") { return None; }
                let path = path.strip_prefix('/').unwrap_or(path);
                let bytes = self.package.as_ref()?.assets.get(&format!("/{path}"))?;
                std::str::from_utf8(bytes).ok()?
            }
            web_protocol::ExtensionScript::Function(source) => source,
        };
        if source.len() > MAX_SCRIPT { return None; }
        Some((self.route.as_ref()?, self.runtime.as_deref()?, source))
    }

    pub(crate) fn document(&self, address: &str, mailbox: &mut Mailbox) -> Option<(Rc<ExtensionPackage>, Vec<u8>, String)> {
        let package = self.package.as_ref()?;
        let html = package.pages.get(address)?;
        if let Some(route) = &self.route {
            package.listeners.register(mailbox)?;
            mailbox.bind(None, route);
        }
        Some((Rc::clone(package), html.clone(), self.runtime.clone()?))
    }

    pub(crate) fn append(&self, url: &Url, batch: &mut Vec<(Option<WorldSlot>, String)>, mailbox: &mut Mailbox) {
        if let Some(route) = &self.route
            && self.external.iter().any(|p| p.scheme() == url.scheme() && p.host() == url.host())
        {
            mailbox.allow_external(&self.id, route);
        }
        if let Some(route) = &self.route
            && self.request_hosts.iter().any(|p| p.scheme() == url.scheme() && p.host() == url.host())
        {
            mailbox.watch_requests(route);
        }
        if let Some(rule) = &self.rule {
            mailbox.add_rule(rule.clone());
        }
        let mut runtime = self.runtime.as_ref();
        for group in &self.groups {
            if !group.origins.iter().any(|p| p.scheme() == url.scheme() && p.host() == url.host()) {
                continue;
            }
            if group.world.is_some() && let Some(source) = runtime.take() {
                if let Some(route) = &self.route { mailbox.bind(group.world, route); }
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

fn package_file(dir: &File, path: &str) -> io::Result<File> {
    if path.split('/').any(|part| matches!(part, "" | "." | "..")) { return Err(invalid()); }
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    let file = File::from(openat2(dir, path, flags, Mode::empty(), ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS)?);
    if !file.metadata()?.is_file() { return Err(invalid()); }
    Ok(file)
}

fn read(dir: &File, path: &str, limit: usize) -> io::Result<String> {
    let file = package_file(dir, path)?;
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

fn external_matches(tokens: &mut Tokenizer<'_>) -> io::Result<Vec<Url>> {
    begin(tokens, Token::MapStart)?;
    if string(tokens)? != "matches" { return Err(invalid()); }
    let matches = strings(tokens)?;
    if tokens.token() != Token::Stop { return Err(invalid()); }
    tokens.next();
    matches.iter().map(|s| pattern(s)).collect()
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

fn save_command(tokens: &mut Tokenizer<'_>) -> io::Result<String> {
    begin(tokens, Token::MapStart)?;
    let name = string(tokens)?;
    if name.is_empty() || name.len() > web_protocol::MAX_EXTENSION_COMMAND_NAME
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
        return Err(invalid());
    }
    begin(tokens, Token::MapStart)?;
    let (mut description, mut shortcut) = (false, false);
    while tokens.token() != Token::Stop {
        match string(tokens)?.as_str() {
            "description" if !description && !string(tokens)?.trim().is_empty() => description = true,
            "suggested_key" if !shortcut => {
                begin(tokens, Token::MapStart)?;
                let mut mac = false;
                while tokens.token() != Token::Stop {
                    match string(tokens)?.as_str() {
                        "default" if !shortcut && string(tokens)? == "Ctrl+Shift+S" => shortcut = true,
                        "mac" if !mac && string(tokens)? == "Command+Shift+S" => mac = true,
                        _ => return Err(invalid()),
                    }
                }
                tokens.next();
                if !shortcut { return Err(invalid()); }
            }
            _ => return Err(invalid()),
        }
    }
    tokens.next();
    if !shortcut || !description || tokens.token() != Token::Stop { return Err(invalid()); }
    tokens.next();
    Ok(name)
}

fn module_worker(tokens: &mut Tokenizer<'_>) -> io::Result<String> {
    begin(tokens, Token::MapStart)?;
    let (mut path, mut module) = (None, false);
    while tokens.token() != Token::Stop {
        match string(tokens)?.as_str() {
            "service_worker" if path.is_none() => path = Some(string(tokens)?),
            "type" if !module && string(tokens)? == "module" => module = true,
            _ => return Err(invalid()),
        }
    }
    tokens.next();
    let path = path.ok_or_else(invalid)?;
    if !module || !path.ends_with(".js") || !path.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b)) {
        return Err(invalid());
    }
    Ok(path)
}

fn icons(tokens: &mut Tokenizer<'_>, dir: &File) -> io::Result<Vec<NotificationIcon>> {
    begin(tokens, Token::MapStart)?;
    let mut paths = Vec::new();
    let mut sizes = std::collections::HashSet::new();
    while tokens.token() != Token::Stop {
        let key = string(tokens)?;
        let size = key.parse::<u32>().map_err(|_| invalid())?;
        let path = string(tokens)?;
        if !matches!(size, 16 | 32 | 48 | 128) || key != size.to_string() || !sizes.insert(size)
            || !path.ends_with(".png") {
            return Err(invalid());
        }
        const MAX_ICON_BYTES: usize = 256 << 10;
        let mut bytes = Vec::new();
        package_file(dir, &path)?.take(MAX_ICON_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_ICON_BYTES { return Err(invalid()); }
        let (_, _, rgba) = still_png::decode(&bytes, |width, height| {
            (width == size && height == size).then_some((size * size) as usize)
        }).ok_or_else(invalid)?;
        paths.push(NotificationIcon { url: path, size: size as usize, rgba });
    }
    tokens.next();
    if paths.is_empty() { return Err(invalid()); }
    Ok(paths)
}

fn extension_policy(tokens: &mut Tokenizer<'_>) -> io::Result<bool> {
    begin(tokens, Token::MapStart)?;
    // The page process applies the stricter built-in policy to every package document.
    if string(tokens)? != "extension_pages" { return Err(invalid()); }
    let allow_wasm = match string(tokens)?.as_str() {
        "script-src 'self'; object-src 'none'" => false,
        "script-src 'self' 'wasm-unsafe-eval'; object-src 'none'" => true,
        _ => return Err(invalid()),
    };
    if tokens.token() != Token::Stop { return Err(invalid()); }
    tokens.next();
    Ok(allow_wasm)
}

fn supported_major(value: &str) -> bool {
    if value.contains('.') || !version(value) { return false; }
    let product = devtools_endpoint::launch::identity().product;
    let Some((_, release)) = product.split_once('/') else { return false; };
    let Some((major, _)) = release.split_once('.') else { return false; };
    matches!((value.parse::<u16>(), major.parse::<u16>()), (Ok(min), Ok(current)) if min <= current)
}

fn action_popup(tokens: &mut Tokenizer<'_>, dir: &File) -> io::Result<(String, Option<String>)> {
    begin(tokens, Token::MapStart)?;
    let mut title = None;
    let mut popup = None;
    let mut icon = false;
    while tokens.token() != Token::Stop {
        match string(tokens)?.as_str() {
            "default_icon" if !icon => {
                icons(tokens, dir)?;
                icon = true;
            }
            "default_title" if title.is_none() => title = Some(string(tokens)?),
            "default_popup" if popup.is_none() => popup = Some(string(tokens)?),
            _ => return Err(invalid()),
        }
    }
    tokens.next();
    Ok((popup.ok_or_else(invalid)?, title))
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
    Ok(Loaded { inventory: Vec::new(), scripts: Vec::new(), workers: Vec::new() })
}

fn read_extensions<'a>(paths: impl Iterator<Item = &'a std::path::Path>, enabled: bool) -> io::Result<Loaded> {
    let mut inventory = Vec::<ExtensionInfo>::new();
    let mut workers = Vec::new();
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
        let mut background = None;
        let mut command = None;
        let mut external = Vec::new();
        let mut request_hosts = Vec::new();
        let mut web_request = false;
        let mut offscreen = false;
        let mut downloads = false;
        let mut notification_icons = Vec::new();
        let mut modify_headers = false;
        let mut ruleset = None;
        let mut popup = None;
        let mut action_title = None;
        let mut storage = false;
        let mut alarms = false;
        let mut allow_wasm = false;
        let mut active_tab = false;
        let mut permissions = false;
        let mut scripting = false;
        let mut groups = Vec::new();
        let mut metadata = std::collections::HashSet::new();
        let mut withheld = Vec::new();
        while tokens.token() != Token::Stop {
            let field = string(&mut tokens)?;
            match field.as_str() {
                "short_name" | "description" if metadata.insert(field.clone()) => { string(&mut tokens)?; }
                "minimum_chrome_version" if metadata.insert(field.clone()) => {
                    if !supported_major(&string(&mut tokens)?) { return Err(invalid()); }
                }
                "icons" if metadata.insert(field.clone()) => notification_icons = icons(&mut tokens, &dir)?,
                "content_security_policy" if metadata.insert(field.clone()) => allow_wasm = extension_policy(&mut tokens)?,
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
                "permissions" if !permissions => {
                    permissions = true;
                    for permission in strings(&mut tokens)? {
                        match permission.as_str() {
                            "declarativeNetRequestWithHostAccess" if !modify_headers => modify_headers = true,
                            "webRequest" if !web_request => web_request = true,
                            "storage" if !storage => storage = true,
                            "alarms" if !alarms => alarms = true,
                            "activeTab" if !active_tab => active_tab = true,
                            "scripting" if !scripting => scripting = true,
                            "offscreen" if !offscreen => offscreen = true,
                            "downloads" if !downloads => downloads = true,
                            "clipboardWrite" | "notifications" | "cookies"
                                if !withheld.contains(&permission) => withheld.push(permission),
                            _ => return Err(invalid()),
                        }
                    }
                }
                "declarative_net_request" if ruleset.is_none() => ruleset = Some(rules::resource(&mut tokens)?),
                "optional_host_permissions" if metadata.insert(field.clone()) => {
                    let hosts = strings(&mut tokens)?;
                    if hosts != ["https://*/*"] { return Err(invalid()); }
                    withheld.extend(hosts);
                }
                "host_permissions" if request_hosts.is_empty() => {
                    request_hosts = strings(&mut tokens)?.iter().map(|s| pattern(s)).collect::<io::Result<_>>()?;
                }
                "externally_connectable" if external.is_empty() => external = external_matches(&mut tokens)?,
                "commands" if command.is_none() => command = Some(save_command(&mut tokens)?),
                "background" if background.is_none() => background = Some(module_worker(&mut tokens)?),
                "action" if popup.is_none() => {
                    let (path, title) = action_popup(&mut tokens, &dir)?;
                    popup = Some(path);
                    action_title = title;
                }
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
        if !mv3 || (groups.is_empty() && pages.is_empty() && external.is_empty()) { return Err(invalid()); }
        if allow_wasm && (pages.is_empty() || background.is_none()) { return Err(invalid()); }
        if (!external.is_empty() || web_request) && background.is_none() { return Err(invalid()); }
        let script_origins: Vec<_> = request_hosts.iter()
            .filter(|url| scripting && url.scheme() == "https")
            .map(Url::origin).collect();
        if web_request || modify_headers {
            if request_hosts.is_empty() { return Err(invalid()); }
        } else if script_origins.len() != request_hosts.len() {
            return Err(invalid());
        }
        if modify_headers != ruleset.is_some() { return Err(invalid()); }
        let rule = ruleset.map(|path| HeaderRule::read(&dir, &path, &request_hosts)).transpose()?;
        if !web_request { request_hosts.clear(); }
        if storage && (pages.is_empty() || !groups.is_empty()) { return Err(invalid()); }
        if (alarms || command.is_some()) && background.is_none() { return Err(invalid()); }
        if active_tab && popup.is_none() { return Err(invalid()); }
        if downloads && !offscreen { return Err(invalid()); }
        if (scripting || offscreen) && (background.is_none() || pages.is_empty()) { return Err(invalid()); }
        let id = extension_id(key.as_deref().unwrap_or(identity));
        if inventory.iter().any(|item| item.id == id) { return Err(invalid()); }
        let clipboard_write = scripting && withheld.iter().any(|permission| permission == "clipboardWrite");
        if clipboard_write { withheld.retain(|permission| permission != "clipboardWrite"); }
        if background.is_some() && !notification_icons.is_empty()
            && let Some(index) = withheld.iter().position(|permission| permission == "notifications")
        {
            withheld.remove(index);
            for icon in &mut notification_icons {
                icon.url = format!("chrome-extension://{id}/{}", icon.url);
            }
        } else {
            notification_icons.clear();
        }
        let package = if pages.is_empty() { None } else {
            let area = storage.then(|| profile_local_storage::StorageKey::extension_local(
                &id, &extension_id(identity))).transpose().map_err(|_| invalid())?;
            let mut package = ExtensionPackage::read(&dir, &id, &pages, &mut package_bytes, scripting, area, allow_wasm)?;
            if withheld.iter().any(|item| item == "https://*/*") {
                package.hosts = Some(Default::default());
            }
            Some(Rc::new(package))
        };
        let isolated = groups.iter().any(|group| group.world.is_some());
        let route = if let Some(path) = background {
            if !isolated && package.is_none() && external.is_empty() { return Err(invalid()); }
            let settings = package.as_ref().and_then(|package| package.storage.clone());
            let mut preload = runtime_script(&id, &text);
            preload.push_str(";\n");
            preload.push('(');
            preload.push_str(include_str!("extension-listener.js"));
            preload.push_str(")(");
            preload.push_str(include_str!("extension-ports.js"));
            for (enabled, install) in [
                (settings.is_some(), include_str!("extension-storage.js")),
                (scripting, include_str!("extension-scripting.js")),
                (popup.is_some(), include_str!("extension-badge.js")),
                (web_request, include_str!("extension-request.js")),
                (offscreen, include_str!("extension-offscreen.js")),
                (downloads, include_str!("extension-downloads.js")),
                (!notification_icons.is_empty(), include_str!("extension-notifications.js")),
                (alarms, include_str!("extension-alarms.js")),
                (package.is_some(), include_str!("extension-permissions.js")),
            ] {
                preload.push(',');
                preload.push_str(if enabled { install } else { "undefined" });
            }
            preload.push_str(if command.is_some() { ",true)" } else { ",false)" });
            let source = read(&dir, &path, package_bytes.min(MAX_SCRIPT))?;
            package_bytes = package_bytes.checked_sub(preload.len() + source.len()).ok_or_else(invalid)?;
            let (route, worker) = Background::module(&id, &path, preload, &source, settings, package.clone(), &request_hosts, alarms, command)?;
            workers.push(worker);
            Some(route)
        } else { None };
        let offscreen = if offscreen {
            let source = format!("{};\n({})({}, () => {{}})", runtime_script(&id, &text),
                include_str!("extension-send.js"), include_str!("extension-ports.js"));
            remaining = remaining.checked_sub(source.encode_utf16().count() * 2).ok_or_else(invalid)?;
            Some(source)
        } else { None };
        let runtime = if package.is_some() || isolated {
            count = count.checked_sub(1).ok_or_else(invalid)?;
            let mut source = runtime_script(&id, &text);
            if route.is_some() || package.is_some() {
                source.push_str(";\n");
                if route.is_some() {
                    source.push('(');
                    source.push_str(include_str!("extension-send.js"));
                    source.push_str(")(");
                    source.push_str(include_str!("extension-ports.js"));
                    source.push(',');
                }
                if package.is_some() {
                    source.push('(');
                    source.push_str(include_str!("extension-action.js"));
                    source.push_str(")(");
                    if storage { source.push_str(include_str!("extension-storage.js")); }
                    source.push(')');
                    if route.is_some() {
                        source.push_str(if clipboard_write { ",true," } else { ",false," });
                        source.push_str(include_str!("extension-permissions.js"));
                    }
                }
                if route.is_some() { source.push(')'); }
            }
            remaining = remaining.checked_sub(source.encode_utf16().count() * 2).ok_or_else(invalid)?;
            Some(source)
        } else {
            None
        };
        inventory.push(ExtensionInfo {
            script_origins,
            pages: package.iter().flat_map(|package| package.pages.keys().cloned()).collect(),
            observer: route.clone().map(|route| Box::new(route) as Box<dyn devtools_endpoint::registry::TabObserver>),
            action_title,
            popup: popup.map(|page| format!("chrome-extension://{id}/{page}")),
            options: options_page.map(|page| format!("chrome-extension://{id}/{page}")), active_tab,
            id: id.clone(), enabled, path: canonical, name: name.ok_or_else(invalid)?,
            version: number.filter(|value| version(value)).ok_or_else(invalid)?,
        });
        let notification_icons = notification_icons.into_iter().map(Rc::new).collect();
        scripts.push(Injection { id, withheld, offscreen, downloads, notification_icons, clipboard_write, groups, external, request_hosts, rule, runtime, package, route, scripting });
    }
    Ok(Loaded { inventory, scripts, workers })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimum_major_and_policy_match_browser_capabilities() {
        assert!(supported_major("120"));
        assert!(supported_major("156"));
        for input in ["0", "0120", "120.5", "157", "999999"] { assert!(!supported_major(input)); }
        let policy = |input: &str| {
            let data = to_cbor(input.as_bytes()).unwrap();
            extension_policy(&mut Tokenizer::new(&data))
        };
        assert!(!policy(r#"{"extension_pages":"script-src 'self'; object-src 'none'"}"#).unwrap());
        assert!(policy(r#"{"extension_pages":"script-src 'self' 'wasm-unsafe-eval'; object-src 'none'"}"#).unwrap());
        assert!(policy(r#"{"extension_pages":"script-src 'self' 'unsafe-eval'; object-src 'none'"}"#).is_err());
        assert!(policy(r#"{"extension_pages":"script-src 'self' 'wasm-unsafe-eval'; object-src 'self'"}"#).is_err());
        assert!(policy(r#"{"extension_pages":"script-src 'self' 'unsafe-eval'"}"#).is_err());
        assert!(policy(r#"{"extension_pages":"script-src 'self'; object-src 'none'","sandbox":"none"}"#).is_err());
    }

    #[test]
    fn require_one_declared_save_shortcut() {
        let parse = |input: &str| {
            let data = to_cbor(input.as_bytes()).unwrap();
            save_command(&mut Tokenizer::new(&data))
        };
        let entry = r#""save-page":{"suggested_key":{"default":"Ctrl+Shift+S","mac":"Command+Shift+S"},"description":"Save"}"#;
        let valid = format!("{{{entry}}}");
        assert_eq!(parse(&valid).unwrap(), "save-page");
        assert!(parse(&format!("{{{entry},{entry}}}")).is_err());
        for invalid in [valid.replace("save-page", ""), valid.replace("save-page", "a b"),
            valid.replace("Ctrl+Shift+S", "Ctrl+S"), valid.replace("default", "linux"),
            valid.replace("description", "global"), valid.replace("Save", " ")] {
            assert!(parse(&invalid).is_err());
        }
    }

    #[test]
    fn require_one_local_module_worker_entry() {
        let parse = |input: &str| {
            let data = to_cbor(input.as_bytes()).unwrap();
            module_worker(&mut Tokenizer::new(&data))
        };
        assert_eq!(parse(r#"{"type":"module","service_worker":"orders/app.js"}"#).unwrap(), "orders/app.js");
        for invalid in [
            r#"{"service_worker":"app.js"}"#,
            r#"{"type":"classic","service_worker":"app.js"}"#,
            r#"{"type":"module","scripts":["app.js"]}"#,
            r#"{"type":"module","service_worker":"https://example.com/app.js"}"#,
            r#"{"type":"module","service_worker":"app.js?ver=1"}"#,
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn match_on_final_scheme_and_exact_host_across_ports() {
        let world = Some(WorldSlot::new(1).unwrap());
        let group = |world, file: &str| ContentScript {
            origins: vec![pattern("https://example.com/*").unwrap()],
            scripts: vec![file.to_owned()],
            world,
        };
        let injection = Injection {
            id: "orders".into(), withheld: Vec::new(), offscreen: None, downloads: false, notification_icons: Vec::new(), clipboard_write: false, external: Vec::new(), request_hosts: Vec::new(), rule: None,
            groups: vec![group(None, "ordinary"), group(world, "1"), group(world, "2")],
            runtime: Some("init".into()), package: None, route: None, scripting: false,
        };
        let mut batch = Vec::new();
        let mut mailbox = Mailbox::default();
        for url in ["http://example.com/", "https://a.example.com/", "https://example.com@else.test/"] {
            injection.append(&Url::parse(url).unwrap(), &mut batch, &mut mailbox);
        }
        assert!(batch.is_empty());
        injection.append(&Url::parse("https://example.com:4433/checkout").unwrap(), &mut batch, &mut mailbox);
        assert_eq!(batch, [(None, "ordinary".into()), (world, "init".into()), (world, "1".into()), (world, "2".into())]);
        for value in ["*://example.com/*", "http://*/*", "http://a:80/*", "http://a/path/*", "file://a/*", "http://127.1/*"] {
            assert!(pattern(value).is_err(), "{value}");
        }
    }

    #[test]
    fn script_hosts_are_independent_of_request_observation() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("script-origins-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        fs::write(root.join("popup.html"), "open").unwrap();
        fs::write(root.join("worker.js"), "export {};").unwrap();
        let read = |permission, scheme| {
            let manifest = format!(r#"{{"manifest_version":3,"name":"Orders","version":"1",
                "action":{{"default_popup":"popup.html"}},
                "background":{{"service_worker":"worker.js","type":"module"}},
                "permissions":["{permission}"],"host_permissions":["{scheme}://a.test/*"]}}"#);
            fs::write(root.join("manifest.json"), manifest).unwrap();
            read_extensions(std::iter::once(root.as_path()), true)
        };
        let scripts = read("scripting", "https").unwrap();
        assert_eq!(scripts.inventory[0].script_origins, [Url::parse("https://a.test/").unwrap().origin()]);
        assert!(scripts.scripts[0].request_hosts.is_empty());
        let observer = read("webRequest", "https").unwrap();
        assert!(observer.inventory[0].script_origins.is_empty());
        assert_eq!(observer.scripts[0].request_hosts.len(), 1);
        assert!(read("scripting", "http").is_err());
        assert!(read("activeTab", "https").is_err());
        let optional = |origins: &str| {
            let manifest = format!(r#"{{"manifest_version":3,"name":"Orders","version":"1",
                "action":{{"default_popup":"popup.html"}},
                "background":{{"service_worker":"worker.js","type":"module"}},
                "permissions":["scripting","webRequest"],"host_permissions":["https://a.test/*"],
                "optional_host_permissions":{origins}}}"#);
            fs::write(root.join("manifest.json"), manifest).unwrap();
            read_extensions(std::iter::once(root.as_path()), true)
        };
        let pending = optional(r#"["https://*/*"]"#).unwrap();
        assert_eq!(pending.scripts[0].withheld, ["https://*/*"]);
        assert_eq!(pending.inventory[0].script_origins, scripts.inventory[0].script_origins);
        assert_eq!(pending.scripts[0].request_hosts, observer.scripts[0].request_hosts);
        assert!(!pending.inventory[0].active_tab);
        for unsupported in [r#"["http://*/*"]"#, r#"["https://*/*","https://*/*"]"#, "[]"] {
            assert!(optional(unsupported).is_err());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_the_granted_worker_can_request_a_manifest_icon() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("notifications-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        fs::write(root.join("popup.html"), "orders").unwrap();
        fs::write(root.join("worker.js"), "export {};").unwrap();
        let pixels = [11, 22, 33, 128].repeat(16 * 16);
        let png = crate::png(16, 16, &pixels).unwrap();
        fs::write(root.join("cup.png"), &png).unwrap();
        let install = |permission: bool, worker: bool, icon: bool| {
            let mut fields = Vec::from([
                r#""manifest_version":3,"name":"Orders","version":"1""#,
                r#""action":{"default_popup":"popup.html"}"#,
            ]);
            if permission { fields.push(r#""permissions":["notifications"]"#); }
            if worker { fields.push(r#""background":{"service_worker":"worker.js","type":"module"}"#); }
            if icon { fields.push(r#""icons":{"16":"cup.png"}"#); }
            fs::write(root.join("manifest.json"), format!("{{{}}}", fields.join(","))).unwrap();
            read_extensions(std::iter::once(root.as_path()), true).unwrap().scripts.remove(0)
        };
        let enabled = install(true, true, true);
        let [icon] = &enabled.notification_icons[..] else { panic!("expected one notification icon"); };
        assert_eq!(icon.url, format!("chrome-extension://{}/cup.png", enabled.id));
        assert_eq!(icon.size, 16);
        assert_eq!(icon.rgba, pixels);
        assert!(enabled.withheld.is_empty());
        let denied = install(false, true, true);
        assert!(denied.notification_icons.is_empty() && denied.withheld.is_empty());
        for other in [install(true, false, true), install(true, true, false)] {
            assert!(other.notification_icons.is_empty());
            assert_eq!(other.withheld, ["notifications"]);
        }
        install(true, true, true);
        fs::write(root.join("cup.png"), &png[..24]).unwrap();
        assert!(read_extensions(std::iter::once(root.as_path()), true).is_err());
        assert_eq!(icon.rgba, pixels);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn clipboard_requires_the_scripting_grant_and_the_installations_own_world() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("clipboard-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        fs::write(root.join("popup.html"), "orders").unwrap();
        fs::write(root.join("worker.js"), "export {};").unwrap();
        let install = |permissions: &str| {
            fs::write(root.join("manifest.json"), format!(r#"{{
                "manifest_version":3,"name":"Orders","version":"1",
                "action":{{"default_popup":"popup.html"}},"permissions":[{permissions}],
                "background":{{"service_worker":"worker.js","type":"module"}}
            }}"#)).unwrap();
            read_extensions(std::iter::once(root.as_path()), true).unwrap().scripts.remove(0)
        };
        let granted = install(r#""scripting","clipboardWrite""#);
        let other = install(r#""scripting","clipboardWrite""#);
        let denied = install(r#""scripting""#);
        let no_scripts = install(r#""clipboardWrite""#);
        let slot = WorldSlot::new(1).unwrap();
        let another = WorldSlot::new(2).unwrap();
        let mut mailbox = Mailbox::default();
        mailbox.bind(Some(slot), granted.route.as_ref().unwrap());
        mailbox.bind(Some(another), denied.route.as_ref().unwrap());
        assert!(granted.withheld.is_empty() && granted.allows_copy(&mailbox, slot));
        assert!(!granted.allows_copy(&mailbox, another));
        assert!(!other.allows_copy(&mailbox, slot));
        assert!(!denied.allows_copy(&mailbox, another));
        assert_eq!(no_scripts.withheld, ["clipboardWrite"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn installed_feature_snapshot_keeps_documents_separate_from_assets() {
        use std::fs;
        use web_protocol::Destination::{ClassicScript, Style};
        let root = std::env::temp_dir().join(format!("package-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let feature = root.join("features/orders");
        fs::create_dir_all(&feature).unwrap();
        fs::write(root.join("popup.html"), "open").unwrap();
        fs::write(root.join("secret.html"), "other").unwrap();
        fs::write(feature.join("dashboard.html"), "tea").unwrap();
        fs::write(feature.join("dashboard.js"), "script").unwrap();
        fs::write(feature.join("dashboard.css"), "css").unwrap();
        let directory = File::open(&root).unwrap();
        let id = "a".repeat(32);
        fs::write(root.join("tool.wasm"), [0, 255, 42]).unwrap();
        let read = |bytes: &mut usize| ExtensionPackage::read(&directory, &id, &["popup.html"], bytes, false, None, false);
        assert!(read(&mut 15).is_err());
        let mut bytes = 16;
        let package = read(&mut bytes).unwrap();
        assert_eq!(bytes, 0);
        assert!(package.worker_asset("/tool.wasm").is_none());
        let granted = |bytes: &mut usize| ExtensionPackage::read(&directory, &id, &["popup.html"], bytes, false, None, true);
        assert!(granted(&mut 18).is_err());
        let snapshot = granted(&mut 19).unwrap();
        fs::write(root.join("tool.wasm"), [1]).unwrap();
        assert_eq!(snapshot.worker_asset("/tool.wasm"), Some([0, 255, 42].as_slice()));
        assert!(snapshot.worker_asset("/tool.wasm?q").is_none());
        assert!(snapshot.resource("/tool.wasm", ClassicScript).is_err());
        fs::write(feature.join("dashboard.html"), "changed").unwrap();
        std::os::unix::fs::symlink("../../secret.html", feature.join("link.html")).unwrap();
        assert!(read(&mut 100).is_err());
        fs::remove_dir_all(&root).unwrap();
        let path = "/features/orders/dashboard";
        assert_eq!(package.pages.len(), 2);
        assert_eq!(package.pages[&format!("chrome-extension://{id}{path}.html")], b"tea");
        assert_eq!(package.resource(&format!("{path}.js"), ClassicScript).unwrap().body, b"script");
        assert_eq!(package.resource(&format!("{path}.css"), Style).unwrap().body, b"css");
        assert!(package.resource(&format!("{path}.html"), ClassicScript).is_err());
    }

    #[test]
    fn packaged_resources_require_the_declared_type_and_exact_name() {
        use web_protocol::Destination::{ChildDocument, ClassicScript, Image, Style};
        let page = ExtensionPackage {
            allow_wasm: false,
            id: "a".repeat(32), storage: None, hosts: None,
            pages: Default::default(), listeners: Documents::default(),
            assets: [("/options.js".into(), vec![1]), ("/options.css".into(), vec![2]),
                ("/inject/controls.js".into(), vec![3])].into(),
        };
        assert_eq!(page.resource("/options.js", ClassicScript).unwrap().body, [1]);
        assert_eq!(page.resource("/options.css", Style).unwrap().body, [2]);
        assert!(page.resource("/inject/controls.js", ClassicScript).is_err());
        assert_eq!(page.worker_asset("/inject/controls.js"), Some([3].as_slice()));
        for name in ["/inject/../options.js", "/options.css", "/options.js?q", "/missing.js", "//other/options.js"] {
            assert!(page.worker_asset(name).is_none());
        }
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
