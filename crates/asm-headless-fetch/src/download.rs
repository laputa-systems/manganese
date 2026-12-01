use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{self, BufReader, Seek, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use devtools_endpoint::endpoint::{DOWNLOAD_DIRECTORY, DownloadBehavior, DownloadCancellation, EventPublisher};
use devtools_endpoint::registry::{IdSource, RandomIds};
use percent_encoding::percent_decode;
use rustix::fs::{AtFlags, Mode, OFlags, open, openat, renameat, unlinkat};

use crate::cdp::string;
use crate::content_decoding::{self, Coding};

pub(crate) fn disposition<'a>(headers: &[(&[u8], &'a [u8])]) -> Option<&'a [u8]> {
    headers.iter().find_map(|(name, value)| {
        (name.eq_ignore_ascii_case(b"content-disposition")
            && value.split(|&b| b == b';').next().is_some_and(|kind| kind.trim_ascii().eq_ignore_ascii_case(b"attachment"))).then_some(*value)
    })
}

fn filename(disposition: &[u8], url: &str) -> String {
    let mut ordinary = None;
    let mut extended = None;
    for (a, b) in http1::http_util::quoted_values(disposition, b';').into_iter().skip(1) {
        let field = &disposition[a..b];
        let Some(at) = field.iter().position(|&b| b == b'=') else { continue; };
        let name = field[..at].trim_ascii();
        let value = field[at + 1..].trim_ascii();
        if name.eq_ignore_ascii_case(b"filename*") && extended.is_none() {
            let mut parts = value.splitn(3, |&b| b == b'\'');
            if parts.next().is_some_and(|charset| charset.eq_ignore_ascii_case(b"utf-8")) && parts.next().is_some()
                && let Some(encoded) = parts.next() {
                extended = percent_decode(encoded).decode_utf8().ok().map(|v| v.into_owned());
            }
        } else if name.eq_ignore_ascii_case(b"filename") && ordinary.is_none() {
            let value = value.strip_prefix(b"\"").and_then(|v| v.strip_suffix(b"\"")).unwrap_or(value);
            ordinary = Some(String::from_utf8_lossy(value).into_owned());
        }
    }
    let fallback = url.split(['?', '#']).next().unwrap_or_default().split_once("://")
        .and_then(|(_, authority)| authority.split_once('/')).map_or("", |(_, path)| path.rsplit('/').next().unwrap_or_default());
    let decoded = extended.filter(|s| !s.is_empty()).or(ordinary.filter(|s| !s.is_empty()))
        .unwrap_or_else(|| percent_decode(fallback.as_bytes()).decode_utf8_lossy().into_owned());
    let name: String = decoded.chars().map(|c| if c.is_control() || matches!(c, '/' | '\\') { '_' } else { c }).collect();
    let name = name.trim().trim_matches('.');
    if name.is_empty() { "download".into() } else { name.to_owned() }
}

struct Staging {
    directory: File,
    name: String,
    file: File,
}

impl Staging {
    fn create(root: &Path, guid: &str) -> io::Result<Self> {
        let directory = File::from(open(root, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW, Mode::empty())?);
        let name = format!(".{guid}.crdownload");
        Self::in_directory(directory, name)
    }

    fn in_directory(directory: File, name: String) -> io::Result<Self> {
        let file = File::from(openat(&directory, name.as_str(), OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR)?);
        Ok(Self { directory, name, file })
    }

    fn publish(&mut self, name: &str) -> io::Result<()> {
        self.file.flush()?;
        renameat(&self.directory, self.name.as_str(), &self.directory, name)?;
        self.name.clear();
        Ok(())
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.name.is_empty() && let Err(error) = unlinkat(&self.directory, self.name.as_str(), AtFlags::empty()) {
            eprintln!("removing an interrupted download: {error}");
        }
    }
}

struct DecodedFile<'a> {
    cancellation: &'a DownloadCancellation,
    file: &'a mut File,
}

impl Write for DecodedFile<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.cancellation.is_canceled() { return Err(io::ErrorKind::ConnectionAborted.into()); }
        self.file.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> { self.file.flush() }
}

struct Transfer {
    publisher: EventPublisher,
    cancellation: Arc<DownloadCancellation>,
    guid: String,
    root: PathBuf,
    name: String,
    total: u64,
    received: u64,
    staging: Option<Staging>,
    codings: Vec<Coding>,
    completed: bool,
    last_progress: Option<std::time::Instant>,
}

impl Transfer {
    fn progress(&self, state: &str, path: Option<String>) {
        let path = path.map_or_else(String::new, |p| format!(",\"filePath\":{}", string(&p)));
        self.publisher.publish_download(&format!(
            "{{\"method\":\"Browser.downloadProgress\",\"params\":{{\"guid\":{},\"totalBytes\":{},\"receivedBytes\":{},\"state\":{}{path}}}}}",
            string(&self.guid), self.total, self.received, string(state)));
    }

    fn file(&mut self) -> io::Result<&mut Staging> {
        if self.staging.is_none() { self.staging = Some(Staging::create(&self.root, &self.guid)?); }
        Ok(self.staging.as_mut().expect("the staging file opened"))
    }

    fn append(mut self, chunk: Vec<u8>) -> io::Result<Self> {
        if self.cancellation.is_canceled() { return Err(io::ErrorKind::Interrupted.into()); }
        self.file()?.file.write_all(&chunk)?;
        if !self.codings.is_empty() { return Ok(self); }
        self.received += chunk.len() as u64;
        if self.last_progress.is_none_or(|time| time.elapsed() >= std::time::Duration::from_millis(500)) {
            self.progress("inProgress", None);
            self.last_progress = Some(std::time::Instant::now());
        }
        Ok(self)
    }

    fn finish(mut self) -> io::Result<()> {
        let cancellation = Arc::clone(&self.cancellation);
        while let Some(coding) = self.codings.pop() {
            let next = format!(".{}.{}.crdownload", self.guid, self.codings.len());
            let encoded = self.file()?;
            let mut decoded = Staging::in_directory(encoded.directory.try_clone()?, next)?;
            encoded.file.rewind()?;
            let mut destination = DecodedFile { cancellation: &cancellation, file: &mut decoded.file };
            let length = coding.write_decoded(&mut BufReader::new(&mut encoded.file), &mut destination)?;
            self.staging = Some(decoded);
            if self.codings.is_empty() {
                self.received = length;
                self.progress("inProgress", None);
            }
        }
        let name = self.name.clone();
        let staged = self.file()?;
        cancellation.publish(|| staged.publish(&name))?;
        self.completed = true;
        if self.total == 0 { self.total = self.received; }
        self.progress("completed", Some(format!("{DOWNLOAD_DIRECTORY}/{name}")));
        Ok(())
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.publisher.end_download(&self.guid);
        if !self.completed {
            drop(self.staging.take());
            self.progress("canceled", None);
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Delivery {
    #[default]
    Document,
    Download,
    Denied,
}

pub(crate) struct DownloadStream {
    root: PathBuf,
    publisher: EventPublisher,
    cancellation: Arc<DownloadCancellation>,
    frame: String,
    delivery: Rc<Cell<Delivery>>,
    transfer: RefCell<Option<Transfer>>,
}

impl DownloadStream {
    pub(crate) fn new(root: PathBuf, publisher: EventPublisher, frame: String, delivery: Rc<Cell<Delivery>>, cancellation: Arc<DownloadCancellation>) -> Self {
        Self { root, publisher, frame, delivery, cancellation, transfer: RefCell::default() }
    }

    pub(crate) fn begin(&self, url: &str, disposition: &[u8], fields: &[(&[u8], &[u8])]) {
        let policy = self.publisher.download_behavior();
        if policy == DownloadBehavior::Default { return; }
        let guid = RandomIds.browser_id();
        let suggested = filename(disposition, url);
        self.publisher.start_download(&guid, Arc::clone(&self.cancellation));
        self.publisher.publish_download(&format!(
            "{{\"method\":\"Browser.downloadWillBegin\",\"params\":{{\"frameId\":{},\"guid\":{},\"url\":{},\"suggestedFilename\":{}}}}}",
            string(&self.frame), string(&guid), string(url), string(&suggested)));
        let codings = content_decoding::codings(fields);
        let total = fields.iter().find(|(name, _)| name.eq_ignore_ascii_case(b"content-length"))
            .and_then(|(_, value)| std::str::from_utf8(value).ok()?.trim().parse().ok()).filter(|_| codings.is_empty()).unwrap_or(0);
        let name = if policy == DownloadBehavior::AllowAndName { guid.clone() } else { suggested };
        let transfer = Transfer { publisher: self.publisher.clone(), cancellation: Arc::clone(&self.cancellation), guid, root: self.root.clone(), name, total, received: 0,
            staging: None, codings, completed: false, last_progress: None };
        transfer.progress("inProgress", None);
        if policy == DownloadBehavior::Deny {
            self.delivery.set(Delivery::Denied);
        } else {
            self.delivery.set(Delivery::Download);
            self.transfer.replace(Some(transfer));
        }
    }

    pub(crate) fn consumes_response(&self) -> bool { self.delivery.get() != Delivery::Document }

    pub(crate) async fn append(&self, chunk: &[u8]) {
        let Some(transfer) = self.transfer.take() else { return; };
        let bytes = chunk.to_vec();
        match smol::unblock(move || transfer.append(bytes)).await {
            Ok(transfer) => { self.transfer.replace(Some(transfer)); }
            Err(error) => eprintln!("writing download data: {error}"),
        }
    }

    pub(crate) async fn finish(&self) {
        if let Some(transfer) = self.transfer.take() && let Err(error) = smol::unblock(move || transfer.finish()).await {
            eprintln!("publishing download: {error}");
        }
    }
}
