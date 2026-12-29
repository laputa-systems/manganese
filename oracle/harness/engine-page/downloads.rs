use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

use devtools_endpoint::endpoint::{DOWNLOAD_DIRECTORY, DownloadBehavior, DownloadCancellation, EventPublisher};
use devtools_endpoint::json::protocol_string;
use devtools_endpoint::registry::{IdSource, RandomIds};
use rustix::fs::{AtFlags, CWD, Mode, OFlags, ResolveFlags, openat, openat2, renameat, unlinkat};
use url_parser::Url;

pub(crate) struct Offer {
    address: String,
    filename: String,
    contents: Vec<u8>,
}

impl Offer {
    pub(crate) fn from_page(base: &Url, address: String, filename: String, contents: Vec<u8>) -> io::Result<Self> {
        let origin = base.origin().ascii_serialization();
        let token = address.strip_prefix("blob:").and_then(|url| url.strip_prefix(&origin)).and_then(|path| path.strip_prefix('/'));
        if base.scheme() != "http" || !token.is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self { address, filename, contents })
    }
}

#[derive(Default)]
pub(crate) struct Batch {
    count: usize,
    bytes: usize,
}

impl Batch {
    pub(crate) fn deliver(&mut self, events: &EventPublisher, frame: &str, offer: Offer) -> io::Result<()> {
        self.count += 1;
        self.bytes += offer.contents.len();
        if self.count > 8 || self.bytes > web_protocol::MAX_RESOURCE { return Err(io::ErrorKind::InvalidData.into()); }
        let policy = events.download_behavior();
        if policy == DownloadBehavior::Default { return Ok(()); }
        let guid = RandomIds.browser_id();
        let cancellation = Arc::new(DownloadCancellation::default());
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
        if let Some(name) = destination && publish(Path::new(DOWNLOAD_DIRECTORY), &guid, name, &offer.contents, &cancellation).is_ok() {
            let path = quoted(&format!("{DOWNLOAD_DIRECTORY}/{name}"));
            progress("completed", total, &format!(r#","filePath":{path}"#));
        } else {
            progress("canceled", 0, "");
        }
        events.end_download(&guid);
        Ok(())
    }
}

fn quoted(text: &str) -> String {
    let mut value = String::new();
    protocol_string(text, &mut value);
    value
}

fn publish(directory: &Path, guid: &str, name: &str, body: &[u8], cancellation: &DownloadCancellation) -> io::Result<()> {
    if name.starts_with('.') || Path::new(name).file_name().is_none_or(|part| part != name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let directory = openat2(CWD, directory, OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(), ResolveFlags::NO_SYMLINKS)?;
    let temporary = format!(".{guid}.part");
    let mut file = File::from(openat(&directory, temporary.as_str(),
        OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::WRONLY, Mode::RUSR | Mode::WUSR)?);
    let save = || -> io::Result<()> {
        for part in body.chunks(65536) {
            if cancellation.is_canceled() { return Err(io::ErrorKind::Interrupted.into()); }
            file.write_all(part)?;
        }
        drop(file);
        cancellation.publish(|| Ok(renameat(&directory, temporary.as_str(), &directory, name)?))
    };
    save().inspect_err(|_| {
        if let Err(cleanup) = unlinkat(&directory, temporary.as_str(), AtFlags::empty()) {
            eprintln!("manganese: removing partial download also failed: {cleanup}");
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn blob_must_belong_to_the_live_http_origin() {
        let base = Url::parse("http://localhost:8201/menu").unwrap();
        let offer = |url: &str| Offer::from_page(&base, url.into(), "file".into(), vec![]);
        assert!(offer("blob:http://localhost:8201/3a-7d").is_ok());
        for address in ["blob:http://localhost:8201", "blob:http://localhost:8201/", "blob:http://localhost:82010/1",
                        "blob:http://localhost:8201/1/2", "blob:http://localhost:8201/1?x", "blob:https://localhost:8201/1"] {
            assert!(offer(address).is_err(), "{address}");
        }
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
            assert_eq!(publish(&root, "test", "file", bytes, &canceled).unwrap_err().kind(), io::ErrorKind::Interrupted);
            assert!(name.is_symlink());
            assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        }
        fs::create_dir(root.join("occupied")).unwrap();
        let error = publish(&root, "test", "occupied", b"new", &DownloadCancellation::default()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::IsADirectory);
        assert!(root.join("occupied").is_dir());
        assert!(!root.join(".test.part").exists());
        fs::remove_dir(root.join("occupied")).unwrap();
        publish(&root, "test", "file", b"new", &DownloadCancellation::default()).unwrap();
        assert_eq!(fs::read(&name).unwrap(), b"new");
        assert_eq!(fs::read(&original).unwrap(), b"prior");
        for name in ["", ".", "..", ".test.part", "subdir/file", "../file", "/file"] {
            let attempt = publish(&root, "test", name, b"changed", &DownloadCancellation::default());
            assert_eq!(attempt.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
        symlink(&root, root.join("alias")).unwrap();
        assert!(publish(&root.join("alias"), "test", "file", b"changed", &DownloadCancellation::default()).is_err());
        assert_eq!(fs::read(&name).unwrap(), b"new");
        fs::remove_dir_all(root).unwrap();
    }
}
