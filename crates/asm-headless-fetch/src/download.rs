use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{self, BufReader, Seek, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use devtools_endpoint::endpoint::{DOWNLOAD_DIRECTORY, DownloadBehavior, DownloadCancellation, EventPublisher};
use devtools_endpoint::registry::{IdSource, RandomIds};
use percent_encoding::percent_decode;
use rustix::fs::{AtFlags, Mode, OFlags, open, openat, renameat, unlinkat};
use smol::channel::Sender;

use crate::cdp::string;
use crate::content_decoding::{self, Coding};
use crate::download_checkpoints::DownloadCheckpoints;

pub(crate) fn is_download(status: i32, fields: &[(&[u8], &[u8])], mime: &str) -> bool {
    let disposition = field(fields, b"content-disposition").unwrap_or_default();
    let kind = disposition.split(|&b| b == b';').next().unwrap_or_default().trim_ascii();
    let attachment = !kind.is_empty() && http1::http_util::is_token(kind) && !kind.eq_ignore_ascii_case(b"inline");
    attachment || ((200..300).contains(&status) && !matches!(status, 204 | 205) && crate::download_type::requires_download(mime))
}

fn filename(fields: &[(&[u8], &[u8])], url: &str, mime: &str) -> String {
    let disposition = field(fields, b"content-disposition").unwrap_or_default();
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
    let explicit = extended.filter(|s| !s.is_empty()).or(ordinary.filter(|s| !s.is_empty()));
    let from_header = explicit.is_some();
    let decoded = explicit.unwrap_or_else(|| percent_decode(fallback.as_bytes()).decode_utf8_lossy().into_owned());
    let name: String = decoded.chars().map(|c| if c.is_control() || matches!(c, '/' | '\\') { '_' } else { c }).collect();
    let name = name.trim().trim_matches('.');
    let name = if name.is_empty() { "download" } else { name };
    let extensions = crate::download_type::extensions(mime);
    let Some(preferred) = extensions.first() else { return name.to_owned(); };
    if from_header { return name.to_owned(); }
    let Some((stem, extension)) = name.rsplit_once('.') else { return format!("{name}.{preferred}"); };
    if url.split('#').next().is_some_and(|path| path.contains('?')) && !extensions.contains(&extension) {
        return format!("{stem}.{preferred}");
    }
    name.to_owned()
}

fn field<'a>(fields: &[(&[u8], &'a [u8])], name: &[u8]) -> Option<&'a [u8]> {
    fields.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.trim_ascii())
}

fn length(fields: &[(&[u8], &[u8])]) -> Option<u64> {
    std::str::from_utf8(field(fields, b"content-length")?).ok()?.parse().ok()
}

fn range_validator(protocol: &str, fields: &[(&[u8], &[u8])]) -> Option<Vec<u8>> {
    if !matches!(protocol, "http/1.1" | "h2") { return None; }
    if let Some(tag) = field(fields, b"etag") && tag.len() >= 2 && tag.starts_with(b"\"") && tag.ends_with(b"\"") {
        return Some(tag.to_vec());
    }
    let modified = field(fields, b"last-modified")?;
    let date = http_cache::headers::parse_http_date(field(fields, b"date")?)?;
    let modified_at = http_cache::headers::parse_http_date(modified)?;
    (date.saturating_sub(modified_at) >= 60_000_000).then(|| modified.to_vec())
}

fn resumed_size(fields: &[(&[u8], &[u8])], written: u64, previous: Option<u64>) -> Option<u64> {
    let http_cache::cache::ContentRange { bytes, total: size } = http_cache::cache::ContentRange::parse(field(fields, b"content-range")?)?;
    if bytes.start != written || bytes.end != size { return None; }
    if written >= size || previous.is_some_and(|old| old != size) { return None; }
    if length(fields).is_some_and(|count| count != size - written) { return None; }
    Some(size)
}

pub(crate) struct DownloadRequest {
    range: Option<(u64, Vec<u8>)>,
}

impl DownloadRequest {
    pub(crate) fn apply(&self, request: &mut http1::request::RequestInfo) {
        let headers = &mut request.caller_headers;
        headers.clear();
        if let Some((start, validator)) = &self.range {
            headers.push((b"Range".to_vec(), format!("bytes={start}-").into_bytes()));
            headers.push((b"If-Range".to_vec(), validator.clone()));
        }
        headers.push((b"Accept-Encoding".to_vec(), b"identity".to_vec()));
        if request.url.is_cryptographic() || request.url.is_localhost() {
            headers.extend([(b"Sec-Fetch-Site".to_vec(), b"none".to_vec()), (b"Sec-Fetch-Mode".to_vec(), b"navigate".to_vec()),
                (b"Sec-Fetch-Dest".to_vec(), b"empty".to_vec())]);
        }
    }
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

struct Receipt {
    store: Arc<Mutex<profile_history::HistoryStore>>,
    urls: Vec<String>,
    tab_url: String,
    mime: String,
    start: i64,
    etag: Vec<u8>,
    last_modified: Vec<u8>,
    interruption: profile_history::DownloadInterruption,
}

fn now_micros() -> i64 { profile_cookies::ChromeTime::from_system_time(std::time::SystemTime::now()).windows_epoch_micros() }

struct Transfer {
    publisher: EventPublisher,
    cancellation: Arc<DownloadCancellation>,
    guid: String,
    root: PathBuf,
    destination: Option<String>,
    total: u64,
    wire_length: Option<u64>,
    written: u64,
    validator: Option<Vec<u8>>,
    received: u64,
    staging: Option<Staging>,
    codings: Vec<Coding>,
    receipt: Option<Receipt>,
    completed: bool,
    last_progress: Option<std::time::Instant>,
    _lifetime: Sender<()>,
}

fn checkpoint_validators(validator: Option<&[u8]>, receipt: &Receipt) -> (String, String) {
    if validator.is_none() { return (String::new(), String::new()); }
    let etag = std::str::from_utf8(&receipt.etag).unwrap_or_default().to_owned();
    let last_modified = std::str::from_utf8(&receipt.last_modified).unwrap_or_default().to_owned();
    (etag, last_modified)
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
        if self.destination.is_some() { self.file()?.file.write_all(&chunk)?; }
        self.written += chunk.len() as u64;
        if !self.codings.is_empty() { return Ok(self); }
        self.received += chunk.len() as u64;
        if self.last_progress.is_none_or(|time| time.elapsed() >= std::time::Duration::from_millis(500)) {
            self.progress("inProgress", None);
            self.last_progress = Some(std::time::Instant::now());
        }
        Ok(self)
    }

    fn finish(mut self) -> io::Result<()> {
        if self.wire_length.is_some_and(|length| self.written != length) { return Err(io::ErrorKind::UnexpectedEof.into()); }
        let Some(name) = self.destination.clone() else {
            self.received = 0;
            return Ok(());
        };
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
        let staged = self.file()?;
        cancellation.publish(|| staged.publish(&name))?;
        self.completed = true;
        if self.total == 0 { self.total = self.received; }
        let path = format!("{DOWNLOAD_DIRECTORY}/{name}");
        let stored = self.receipt.as_ref().map(|receipt| {
            let bytes = i64::try_from(self.received).map_err(|_| profile_history::Error::InvalidDownload)?;
            let row = profile_history::CompletedDownload {
                guid: &self.guid, path: &path, urls: &receipt.urls, tab_url: &receipt.tab_url, mime: &receipt.mime,
                etag: &receipt.etag, last_modified: &receipt.last_modified, bytes, start_micros: receipt.start,
                end_micros: now_micros().max(receipt.start), interruption: receipt.interruption,
            };
            receipt.store.lock().expect("the download history is not poisoned").record_download(&row)
        }).transpose();
        if matches!(stored, Ok(Some(()))) { self.publisher.restore_downloads([self.guid.clone()]); }
        self.progress("completed", Some(path));
        stored.map(|_| ()).map_err(io::Error::other)
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.publisher.end_download(&self.guid);
        if !self.completed {
            if self.cancellation.is_canceled() { self.received = 0; }
            self.cancellation.cancel();
            drop(self.staging.take());
            if self.cancellation.was_canceled_on_shutdown() && let Err(error) = self.record_shutdown_cancellation() {
                eprintln!("recording download canceled during shutdown: {error}");
            }
            self.progress("canceled", None);
        }
    }
}

impl Transfer {
    fn record_shutdown_cancellation(&self) -> Result<(), profile_history::Error> {
        let Some(receipt) = &self.receipt else { return Ok(()); };
        let target_path = self.destination.as_ref().map_or_else(String::new, |name| format!("{DOWNLOAD_DIRECTORY}/{name}"));
        let row = profile_history::ShutdownCanceledDownload {
            guid: &self.guid, target_path: &target_path, urls: &receipt.urls, tab_url: &receipt.tab_url, mime: &receipt.mime,
            etag: &receipt.etag, last_modified: &receipt.last_modified, total_bytes: i64::try_from(self.total).map_err(|_| profile_history::Error::InvalidDownload)?,
            start_micros: receipt.start,
        };
        receipt.store.lock().expect("the download history is not poisoned").record_shutdown_cancellation(&row)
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
    history: Option<Arc<Mutex<profile_history::HistoryStore>>>,
    checkpoints: Option<Rc<DownloadCheckpoints>>,
    checkpoint_guid: RefCell<Option<String>>,
    urls: RefCell<Vec<String>>,
    tab_url: String,
    transfer_lifetime: Sender<()>,
}

impl std::fmt::Debug for DownloadStream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("DownloadStream").field("frame", &self.frame).finish_non_exhaustive()
    }
}

impl DownloadStream {
    pub(crate) fn new(root: PathBuf, publisher: EventPublisher, frame: String, delivery: Rc<Cell<Delivery>>, cancellation: Arc<DownloadCancellation>,
        history: Option<Arc<Mutex<profile_history::HistoryStore>>>, checkpoints: Option<Rc<DownloadCheckpoints>>, tab_url: String, transfer_lifetime: Sender<()>) -> Self {
        Self { root, publisher, frame, delivery, cancellation, transfer: RefCell::default(), history, checkpoints,
            checkpoint_guid: RefCell::default(), urls: RefCell::default(), tab_url, transfer_lifetime }
    }

    pub(crate) fn follow(&self, url: &str) {
        if self.history.is_some() { self.urls.borrow_mut().push(url.to_owned()); }
    }

    pub(crate) fn begin(&self, url: &str, protocol: &str, mime: &str, fields: &[(&[u8], &[u8])]) {
        let policy = self.publisher.download_behavior();
        if policy == DownloadBehavior::Default { return; }
        let guid = RandomIds.browser_id();
        let suggested = filename(fields, url, mime);
        self.publisher.start_download(&guid, Arc::clone(&self.cancellation));
        self.publisher.publish_download(&format!(
            "{{\"method\":\"Browser.downloadWillBegin\",\"params\":{{\"frameId\":{},\"guid\":{},\"url\":{},\"suggestedFilename\":{}}}}}",
            string(&self.frame), string(&guid), string(url), string(&suggested)));
        let codings = content_decoding::codings(fields);
        let wire_length = length(fields);
        let total = if codings.is_empty() { wire_length.unwrap_or(0) } else { 0 };
        let destination = match policy {
            DownloadBehavior::AllowAndName => Some(guid.clone()),
            DownloadBehavior::Allow => Some(suggested),
            _ => None,
        };
        let receipt = self.history.as_ref().map(|store| Receipt {
            store: Arc::clone(store), urls: self.urls.take(), tab_url: self.tab_url.clone(), mime: mime.to_owned(), start: now_micros(),
            etag: field(fields, b"etag").unwrap_or_default().to_vec(), last_modified: field(fields, b"last-modified").unwrap_or_default().to_vec(),
            interruption: profile_history::DownloadInterruption::None,
        });
        let transfer = Transfer { publisher: self.publisher.clone(), cancellation: Arc::clone(&self.cancellation), guid, root: self.root.clone(), destination, total, wire_length, written: 0, validator: range_validator(protocol, fields), received: 0,
            staging: None, codings, receipt, completed: false, last_progress: None, _lifetime: self.transfer_lifetime.clone() };
        transfer.progress("inProgress", None);
        if policy == DownloadBehavior::Deny {
            self.delivery.set(Delivery::Denied);
        } else {
            self.delivery.set(Delivery::Download);
            self.start_checkpoint(&transfer);
            self.transfer.replace(Some(transfer));
        }
    }

    fn start_checkpoint(&self, transfer: &Transfer) {
        let (Some(owner), Some(name), Some(receipt)) = (&self.checkpoints, &transfer.destination, &transfer.receipt) else { return; };
        if !transfer.codings.is_empty() { return; }
        let Ok(total_bytes) = i64::try_from(transfer.total) else { return; };
        let (etag, last_modified) = checkpoint_validators(transfer.validator.as_deref(), receipt);
        let record = profile_downloads::Checkpoint {
            guid: transfer.guid.clone(), url_chain: receipt.urls.clone(), etag, last_modified, total_bytes, received_bytes: 0,
            state: 0, interrupt_reason: 0, current_path: PathBuf::new(), target_path: Path::new(DOWNLOAD_DIRECTORY).join(name),
        };
        match owner.start(record) {
            Ok(()) => { self.checkpoint_guid.replace(Some(transfer.guid.clone())); }
            Err(error) => eprintln!("starting download checkpoint: {error}"),
        }
    }

    fn update_checkpoint(&self, transfer: &Transfer) {
        let (Some(owner), Some(stage), Some(guid)) = (&self.checkpoints, &transfer.staging, self.checkpoint_guid.borrow().clone()) else { return; };
        let path = Path::new(DOWNLOAD_DIRECTORY).join(&stage.name);
        if let Err(error) = owner.progress(&guid, &path, &stage.file, &stage.directory, transfer.written, std::time::Instant::now()) {
            eprintln!("updating download checkpoint: {error}");
        }
    }

    fn reset_checkpoint(&self, transfer: &Transfer) {
        let guid = self.checkpoint_guid.borrow().clone();
        let (Some(owner), Some(receipt), Some(guid)) = (&self.checkpoints, &transfer.receipt, guid) else { return; };
        let Ok(total) = i64::try_from(transfer.total) else { self.end_checkpoint(); return; };
        if !transfer.codings.is_empty() { self.end_checkpoint(); return; }
        let (etag, last_modified) = checkpoint_validators(transfer.validator.as_deref(), receipt);
        if let Err(error) = owner.restart_body(&guid, total, etag, last_modified) { eprintln!("resetting download checkpoint: {error}"); }
    }

    fn end_checkpoint(&self) {
        if let (Some(owner), Some(guid)) = (&self.checkpoints, self.checkpoint_guid.take())
            && let Err(error) = owner.end(&guid) { eprintln!("removing download checkpoint: {error}"); }
    }

    pub(crate) fn recovery(&self, reason: profile_history::DownloadInterruption) -> Option<DownloadRequest> {
        if self.cancellation.is_canceled() { return None; }
        let mut transfer = self.transfer.borrow_mut();
        let active = transfer.as_mut()?;
        if let Some(receipt) = &mut active.receipt { receipt.interruption = reason; }
        let range = active.validator.as_ref().filter(|_| active.written > 0 && active.codings.is_empty())
            .map(|value| (active.written, value.clone()));
        if range.is_none() && active.written > 0 {
            self.reset_checkpoint(active);
            drop(active.staging.take());
            active.received = 0;
            active.written = 0;
            active.progress("inProgress", None);
        }
        Some(DownloadRequest { range })
    }

    pub(crate) fn recovery_head(&self, status: i32, protocol: &str, fields: &[(&[u8], &[u8])]) {
        let Some(mut transfer) = self.transfer.take() else { return; };
        if let Some(receipt) = &mut transfer.receipt && status == 200 {
            receipt.etag = field(fields, b"etag").unwrap_or_default().to_vec();
            receipt.last_modified = field(fields, b"last-modified").unwrap_or_default().to_vec();
            receipt.mime = crate::cdp::media_type(field(fields, b"content-type").unwrap_or_default());
        }
        match status {
            200 => {
                transfer.received = 0;
                transfer.written = 0;
                transfer.codings = content_decoding::codings(fields);
                transfer.wire_length = length(fields);
                transfer.total = if transfer.codings.is_empty() { transfer.wire_length.unwrap_or(0) } else { 0 };
                transfer.validator = range_validator(protocol, fields);
                self.reset_checkpoint(&transfer);
                drop(transfer.staging.take());
                transfer.progress("inProgress", None);
            }
            206 => {
                let Some(validator) = &transfer.validator else { return; };
                let name = if validator.starts_with(b"\"") { b"etag".as_slice() } else { b"last-modified" };
                if field(fields, name).is_some_and(|value| value != validator) { return; }
                if !transfer.codings.is_empty() || !content_decoding::codings(fields).is_empty() { return; }
                let Some(size) = resumed_size(fields, transfer.written, transfer.wire_length) else { return; };
                transfer.wire_length = Some(size);
                transfer.total = size;
            }
            _ => return,
        }
        self.transfer.replace(Some(transfer));
    }

    pub(crate) fn consumes_response(&self) -> bool { self.delivery.get() != Delivery::Document }

    pub(crate) async fn append(&self, chunk: &[u8]) {
        let Some(transfer) = self.transfer.take() else { return; };
        let bytes = chunk.to_vec();
        match smol::unblock(move || transfer.append(bytes)).await {
            Ok(transfer) => {
                self.update_checkpoint(&transfer);
                self.transfer.replace(Some(transfer));
            }
            Err(error) => eprintln!("writing download data: {error}"),
        }
    }

    pub(crate) async fn finish(&self) {
        if let Some(transfer) = self.transfer.take() && let Err(error) = smol::unblock(move || transfer.finish()).await {
            eprintln!("publishing download: {error}");
        }
        self.end_checkpoint();
    }
}

impl Drop for DownloadStream {
    fn drop(&mut self) {
        drop(self.transfer.get_mut().take());
        self.end_checkpoint();
    }
}
