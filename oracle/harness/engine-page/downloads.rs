use std::fs::File;
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::Arc;

use devtools_endpoint::endpoint::{DOWNLOAD_DIRECTORY, DownloadBehavior, DownloadCancellation, EventPublisher};
use devtools_endpoint::json::protocol_string;
use devtools_endpoint::registry::{IdSource, RandomIds};
use rustix::fs::{AtFlags, CWD, Mode, OFlags, ResolveFlags, mkdirat, openat, openat2, renameat, renameat_with, RenameFlags, unlinkat};
use url_parser::Url;

fn extended_filename(value: &[u8]) -> Option<String> {
    let mut fields = value.splitn(3, |&b| b == b'\'');
    let charset = fields.next()?;
    let language = fields.next()?;
    let encoded = fields.next()?;
    if !language.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-') { return None; }
    for (i, &byte) in encoded.iter().enumerate() {
        match byte {
            b'%' if encoded.get(i + 1..i + 3)?.iter().all(u8::is_ascii_hexdigit) => (),
            b'%' | b'\'' | b'*' => return None,
            _ if !http1::http_util::is_token_char(byte) => return None,
            _ => (),
        }
    }
    let decoded = percent_encoding::percent_decode(encoded);
    if charset.eq_ignore_ascii_case(b"utf-8") {
        decoded.decode_utf8().ok().map(|name| name.into_owned())
    } else if charset.eq_ignore_ascii_case(b"iso-8859-1") {
        Some(decoded.map(char::from).collect())
    } else {
        None
    }
}

fn filename(value: &[u8]) -> Option<String> {
    if http1::http_util::is_token(value) { return Some(str::from_utf8(value).ok()?.to_owned()); }
    let mut bytes = value.strip_prefix(b"\"")?.strip_suffix(b"\"")?.iter().copied();
    let mut name = Vec::new();
    while let Some(byte) = bytes.next() {
        name.push(match byte {
            b'\\' => bytes.next()?,
            b'"' => return None,
            _ => byte,
        });
    }
    String::from_utf8(name).ok()
}

pub(crate) fn attachment(value: &[u8]) -> io::Result<web_protocol::DownloadName> {
    use http1::http_util::{quoted_values, trim_lws};

    let invalid = io::ErrorKind::InvalidData;
    let mut fields = quoted_values(value, b';').into_iter().map(|(a, b)| &value[a..b]);
    if !fields.next().is_some_and(|kind| kind.eq_ignore_ascii_case(b"attachment")) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let mut ordinary = None;
    let mut extended = None;
    for field in fields {
        let equal = field.iter().position(|&b| b == b'=').ok_or(invalid)?;
        let key = trim_lws(&field[..equal]);
        let value = trim_lws(&field[equal + 1..]);
        if !http1::http_util::is_token(key) { return Err(invalid.into()); }
        if key.eq_ignore_ascii_case(b"filename*") {
            if extended.is_some() { return Err(invalid.into()); }
            extended = Some(extended_filename(value).ok_or(invalid)?);
        } else if key.eq_ignore_ascii_case(b"filename") {
            if ordinary.is_some() { return Err(invalid.into()); }
            ordinary = Some(filename(value).ok_or(invalid)?);
        }
    }
    let name = extended.or(ordinary).unwrap_or_else(|| "download".into());
    if name.trim() != name { return Err(invalid.into()); }
    web_protocol::DownloadName::try_from(name).map_err(|_| invalid.into())
}

pub(crate) struct Offer {
    address: String,
    filename: String,
    contents: Vec<u8>,
}

impl Offer {
    pub(crate) fn from_page(base: &Url, address: String, filename: String, contents: Vec<u8>) -> io::Result<Self> {
        let origin = base.origin().ascii_serialization();
        let token = address.strip_prefix("blob:").and_then(|url| url.strip_prefix(&origin)).and_then(|path| path.strip_prefix('/'));
        if !matches!(base.scheme(), "http" | "https") || !token.is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self { address, filename, contents })
    }

    pub(crate) fn archive(address: String, filename: web_protocol::DownloadName, contents: Vec<u8>) -> io::Result<Self> {
        if contents.len() > web_protocol::MAX_RESOURCE { return Err(io::ErrorKind::InvalidData.into()); }
        Ok(Self { address, filename: filename.into_string(), contents })
    }

    pub(crate) fn deliver_archive(self, events: &EventPublisher, frame: &str) -> io::Result<Option<String>> {
        transfer(events, frame, self, events.download_behavior(), Conflict::Uniquify)
    }

    pub(crate) fn label(&self) -> Option<&str> {
        let name = self.filename.as_str();
        (!name.is_empty() && name.len() <= 96 && !name.starts_with('.') && !name.contains(['/', '\\'])
            && name.trim() == name && name.bytes().all(|b| b == b' ' || b.is_ascii_graphic()))
            .then_some(name)
    }

    pub(crate) fn save(&self, home: &Path) -> io::Result<String> {
        if !home.is_absolute() || self.label().is_none() { return Err(io::ErrorKind::InvalidInput.into()); }
        let root = openat2(CWD, home, OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(), ResolveFlags::NO_SYMLINKS)?;
        if let Err(error) = mkdirat(&root, "Downloads", Mode::RWXU) && error != rustix::io::Errno::EXIST {
            return Err(error.into());
        }
        let directory = openat2(&root, "Downloads", OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(), ResolveFlags::NO_SYMLINKS)?;
        publish_in(directory, &RandomIds.browser_id(), &self.filename, &self.contents,
            &DownloadCancellation::default(), Conflict::Uniquify)
    }
}

#[derive(Default)]
pub(crate) struct Batch {
    count: usize,
    bytes: usize,
}

enum Conflict {
    Replace,
    Uniquify,
}

impl Batch {
    pub(crate) fn deliver(&mut self, events: &EventPublisher, frame: &str, offer: Offer, pending: &mut Option<Offer>) -> io::Result<()> {
        self.count += 1;
        self.bytes += offer.contents.len();
        if self.count > 8 || self.bytes > web_protocol::MAX_RESOURCE { return Err(io::ErrorKind::InvalidData.into()); }
        let policy = events.download_behavior();
        if policy == DownloadBehavior::Default {
            if pending.is_none() { *pending = Some(offer); }
            return Ok(());
        }
        transfer(events, frame, offer, policy, Conflict::Replace).map(|_| ())
    }
}

fn transfer(events: &EventPublisher, frame: &str, offer: Offer, policy: DownloadBehavior, conflict: Conflict) -> io::Result<Option<String>> {
    transfer_in(events, frame, offer, policy, conflict, Path::new(DOWNLOAD_DIRECTORY), Arc::new(DownloadCancellation::default()))
}

fn transfer_in(events: &EventPublisher, frame: &str, offer: Offer, policy: DownloadBehavior, conflict: Conflict, directory: &Path, cancellation: Arc<DownloadCancellation>) -> io::Result<Option<String>> {
    if policy == DownloadBehavior::Default { return Ok(None); }
    let guid = RandomIds.browser_id();
    events.start_download(&guid, cancellation.clone());
    events.publish_download(&format!(
        r#"{{"method":"Browser.downloadWillBegin","params":{{"frameId":{},"guid":"{guid}","url":{},"suggestedFilename":{}}}}}"#,
        quoted(frame), quoted(&offer.address), quoted(&offer.filename)));
    let destination = match policy {
        DownloadBehavior::Allow => Some(offer.filename.as_str()),
        DownloadBehavior::AllowAndName => Some(guid.as_str()),
        _ => None,
    };
    let total = offer.contents.len();
    let progress = |state: &str, received: usize, path: &str| events.publish_download(&format!(
        r#"{{"method":"Browser.downloadProgress","params":{{"guid":"{guid}","totalBytes":{total},"receivedBytes":{received},"state":"{state}"{path}}}}}"#));
    progress("inProgress", 0, "");
    let saved = match destination {
        Some(name) => match publish(directory, &guid, name, &offer.contents, &cancellation, conflict) {
            Ok(name) => Ok(Some(name)),
            Err(error) if error.kind() == io::ErrorKind::Interrupted && cancellation.is_canceled() => Ok(None),
            Err(error) => Err(error),
        },
        None => Ok(None),
    };
    if let Ok(Some(name)) = &saved {
        let path = quoted(&format!("{DOWNLOAD_DIRECTORY}/{name}"));
        progress("completed", total, &format!(r#","filePath":{path}"#));
    } else {
        progress("canceled", 0, "");
    }
    events.end_download(&guid);
    saved
}

fn quoted(text: &str) -> String {
    let mut value = String::new();
    protocol_string(text, &mut value);
    value
}

fn publish(directory: &Path, guid: &str, name: &str, body: &[u8], cancellation: &DownloadCancellation, conflict: Conflict) -> io::Result<String> {
    let directory = openat2(CWD, directory, OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(), ResolveFlags::NO_SYMLINKS)?;
    publish_in(directory, guid, name, body, cancellation, conflict)
}

fn publish_in(directory: OwnedFd, guid: &str, name: &str, body: &[u8], cancellation: &DownloadCancellation, conflict: Conflict) -> io::Result<String> {
    if name.starts_with('.') || Path::new(name).file_name().is_none_or(|part| part != name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let temporary = format!(".{guid}.part");
    let mut file = File::from(openat(&directory, temporary.as_str(),
        OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::WRONLY, Mode::RUSR | Mode::WUSR)?);
    let mut selected = name.to_owned();
    let save = || -> io::Result<()> {
        for part in body.chunks(65536) {
            if cancellation.is_canceled() { return Err(io::ErrorKind::Interrupted.into()); }
            file.write_all(part)?;
        }
        drop(file);
        if matches!(conflict, Conflict::Replace) {
            return cancellation.publish(|| Ok(renameat(&directory, temporary.as_str(), &directory, name)?));
        }
        let (stem, suffix) = name.rfind('.').map_or((name, ""), |dot| name.split_at(dot));
        for attempt in 0..=100 {
            if attempt > 0 { selected = format!("{stem} ({attempt}){suffix}"); }
            let result = cancellation.publish(|| Ok(renameat_with(&directory, temporary.as_str(),
                &directory, selected.as_str(), RenameFlags::NOREPLACE)?));
            if !matches!(&result, Err(error) if error.kind() == io::ErrorKind::AlreadyExists) {
                return result;
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    };
    save().inspect_err(|_| {
        if let Err(cleanup) = unlinkat(&directory, temporary.as_str(), AtFlags::empty()) {
            eprintln!("manganese: removing partial download also failed: {cleanup}");
        }
    })?;
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn publication_failure_is_distinct_from_denial_and_cancellation() {
        let endpoint = devtools_endpoint::endpoint::Endpoint::start(
            "127.0.0.1:0".parse().unwrap(), devtools_endpoint::launch::config(),
            devtools_endpoint::launch::random_registry(),
        ).unwrap();
        let events = endpoint.event_publisher();
        let root = std::env::temp_dir().join(format!("download-transfer-{}", RandomIds.browser_id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("occupied")).unwrap();
        let offer = || Offer { address: "https://example.test/file".into(), filename: "occupied".into(), contents: b"data".to_vec() };
        let send = |policy, cancellation| transfer_in(&events, "frame", offer(), policy, Conflict::Replace, &root, cancellation);
        let failed = Arc::new(DownloadCancellation::default());
        let error = send(DownloadBehavior::Allow, failed.clone()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::IsADirectory);
        assert_eq!(error.raw_os_error(), Some(rustix::io::Errno::ISDIR.raw_os_error()));
        let denied = Arc::new(DownloadCancellation::default());
        assert!(send(DownloadBehavior::Deny, denied.clone()).unwrap().is_none());
        let canceled = Arc::new(DownloadCancellation::default());
        canceled.cancel();
        assert!(send(DownloadBehavior::Allow, canceled).unwrap().is_none());
        events.cancel_downloads_for_shutdown();
        assert!(!failed.is_canceled());
        assert!(!denied.is_canceled());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn http_attachment_is_one_validated_file_name() {
        let parsed = |value: &[u8]| attachment(value).map(web_protocol::DownloadName::into_string).ok();
        for (value, expected) in [
            ("attachment", "download"),
            ("attachment; filename=receipt.txt", "receipt.txt"),
            ("Attachment; FILENAME = \"saved; page.txt\"", "saved; page.txt"),
            ("attachment; filename=x; filename*=UTF-8'en'%E7%A5%A8+2.csv", "票+2.csv"),
            ("attachment; filename*=ISO-8859-1''%A3.pdf; filename=x", "£.pdf"),
        ] {
            assert_eq!(parsed(value.as_bytes()).as_deref(), Some(expected));
        }
        for value in [
            "inline; filename=wrong", "attachment; filename=", "attachment; filename=\"bad",
            "attachment; filename=\"../outside\"", "attachment; filename=.profile",
            "attachment; filename*=UTF-8''bad%00name", "attachment; filename*=UTF-8''bad%2Fname",
            "attachment; filename*=UTF-8''bad%X0", "attachment; filename=x; FILENAME=y",
            "attachment; filename*=UTF-8''bad%FF", "attachment; filename*=UTF-8''bad*name",
            "attachment; filename=ok; filename*=UTF-8''..%2Fname", "attachment; filename*=UTF-8''bad%",
            "attachment; filename*=UTF-8''x; filename*=UTF-8''y",
        ] {
            assert!(parsed(value.as_bytes()).is_none(), "{value}");
        }
    }

    #[test]
    fn blob_must_belong_to_the_live_http_origin() {
        let base = Url::parse("http://localhost:8201/menu").unwrap();
        let offer = |url: &str| Offer::from_page(&base, url.into(), "file".into(), vec![]);
        assert!(offer("blob:http://localhost:8201/3a-7d").is_ok());
        let secure = Url::parse("https://shop.test:8443/menu").unwrap();
        let from_shop = |url: &str| Offer::from_page(&secure, url.into(), "receipt.txt".into(), vec![]);
        assert!(from_shop("blob:https://shop.test:8443/3a-7d").is_ok());
        for address in ["blob:http://shop.test:8443/3a", "blob:https://shop.test/3a", "blob:https://other.test:8443/3a"] {
            assert!(from_shop(address).is_err());
        }
        for address in ["blob:http://localhost:8201", "blob:http://localhost:8201/", "blob:http://localhost:82010/1",
                        "blob:http://localhost:8201/1/2", "blob:http://localhost:8201/1?x", "blob:https://localhost:8201/1"] {
            assert!(offer(address).is_err(), "{address}");
        }
    }

    #[test]
    fn a_window_save_requires_a_legible_leaf_and_a_real_downloads_directory() {
        let home = std::env::temp_dir().join(format!("desktop-{}", RandomIds.browser_id()));
        fs::create_dir(&home).unwrap();
        let mut offer = Offer { address: String::new(), filename: String::new(), contents: b"tea".to_vec() };
        for name in ["", "../file", ".secret", "a/b", "a\\b", " file", "x ", "a\t", "π", &"m".repeat(97)] {
            offer.filename = name.into();
            assert!(offer.label().is_none());
            assert!(offer.save(&home).is_err());
        }
        let folder = home.join("Downloads");
        assert!(!folder.exists());
        offer.filename = "receipt.txt".into();
        assert!(offer.save(Path::new(".")).is_err());
        symlink(&home, &folder).unwrap();
        assert!(offer.save(&home).is_err());
        assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
        fs::remove_file(&folder).unwrap();
        assert_eq!(offer.save(&home).unwrap(), "receipt.txt");
        offer.contents.push(b'!');
        assert_eq!(offer.save(&home).unwrap(), "receipt (1).txt");
        assert_eq!(fs::read(folder.join("receipt.txt")).unwrap(), b"tea");
        assert_eq!(fs::read(folder.join("receipt (1).txt")).unwrap(), b"tea!");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn archives_preserve_collisions_and_keep_the_last_extension() {
        let root = std::env::temp_dir().join(format!("archives-{}", RandomIds.browser_id()));
        fs::create_dir(&root).unwrap();
        let save = |name, bytes: &[u8], cancel: &DownloadCancellation| publish(&root, "archive", name, bytes, cancel, Conflict::Uniquify);
        let original = "票.2026.html";
        assert_eq!(save(original, b"0", &DownloadCancellation::default()).unwrap(), original);
        symlink(root.join(original), root.join("票.2026 (1).html")).unwrap();
        let second = save(original, b"1", &DownloadCancellation::default()).unwrap();
        assert_eq!(second, "票.2026 (2).html");
        assert_eq!(fs::read(root.join(second)).unwrap(), b"1");
        assert!(root.join("票.2026 (1).html").is_symlink());
        assert_eq!(fs::read(root.join(original)).unwrap(), b"0");
        let canceled = DownloadCancellation::default();
        canceled.cancel();
        assert_eq!(save(original, b"", &canceled).unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 3);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancel_removes_only_the_partial_and_publication_never_follows_links() {
        let root = std::env::temp_dir().join(format!("download-{}", RandomIds.browser_id()));
        fs::create_dir(&root).unwrap();
        let original = root.join("original");
        let name = root.join("file");
        fs::write(&original, b"prior").unwrap();
        symlink(&original, &name).unwrap();
        let canceled = DownloadCancellation::default();
        canceled.cancel();
        for bytes in [b"".as_slice(), b"stopped"] {
            assert_eq!(publish(&root, "test", "file", bytes, &canceled, Conflict::Replace).unwrap_err().kind(), io::ErrorKind::Interrupted);
            assert!(name.is_symlink());
            assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        }
        fs::create_dir(root.join("occupied")).unwrap();
        let error = publish(&root, "test", "occupied", b"new", &DownloadCancellation::default(), Conflict::Replace).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::IsADirectory);
        assert!(root.join("occupied").is_dir());
        assert!(!root.join(".test.part").exists());
        fs::remove_dir(root.join("occupied")).unwrap();
        publish(&root, "test", "file", b"new", &DownloadCancellation::default(), Conflict::Replace).unwrap();
        assert_eq!(fs::read(&name).unwrap(), b"new");
        assert_eq!(fs::read(&original).unwrap(), b"prior");
        for name in ["", ".", "..", ".test.part", "subdir/file", "../file", "/file"] {
            let attempt = publish(&root, "test", name, b"changed", &DownloadCancellation::default(), Conflict::Replace);
            assert_eq!(attempt.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
        symlink(&root, root.join("alias")).unwrap();
        assert!(publish(&root.join("alias"), "test", "file", b"changed", &DownloadCancellation::default(), Conflict::Replace).is_err());
        assert_eq!(fs::read(&name).unwrap(), b"new");
        fs::remove_dir_all(root).unwrap();
    }
}
