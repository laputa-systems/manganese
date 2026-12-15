use std::cell::{Cell, RefCell};
use std::collections::HashSet;
pub(crate) mod files;
use files::{Destination, Directory, DownloadFile};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use devtools_endpoint::endpoint::{DOWNLOAD_DIRECTORY, DownloadBehavior, DownloadCancellation, EventPublisher};
use devtools_endpoint::registry::{IdSource, RandomIds};
use graviola::hashing::{Hash, HashContext, Sha256};
use percent_encoding::percent_decode;
use smol::channel::Sender;

use crate::cdp::string;
use crate::content_decoding::{self, Coding};
use crate::download_checkpoints::DownloadCheckpoints;
use crate::download_resume::ResumePlan;
use crate::mime_sniffing::declared_type;
use crate::DownloadResumeError;

pub(crate) fn is_download(status: i32, fields: &[(&[u8], &[u8])], mime: &str) -> bool {
    let disposition = field(fields, b"content-disposition").unwrap_or_default();
    attachment(disposition) || ((200..300).contains(&status) && !matches!(status, 204 | 205) && crate::download_type::requires_download(mime))
}

fn disposition_kind(disposition: &[u8]) -> Option<&[u8]> {
    disposition.split(|&byte| byte == b';').next().map(<[u8]>::trim_ascii).filter(|value| http1::http_util::is_token(value))
}

fn attachment(disposition: &[u8]) -> bool {
    disposition_kind(disposition).is_some_and(|kind| !kind.eq_ignore_ascii_case(b"inline"))
}

fn disposition_filename(disposition: &[u8]) -> Option<String> {
    let mut ordinary = None;
    let mut extended = None;
    for (a, b) in http1::http_util::quoted_values(disposition, b';').into_iter().skip(usize::from(disposition_kind(disposition).is_some())) {
        let field = &disposition[a..b];
        let Some(at) = field.iter().position(|&b| b == b'=') else { continue; };
        let name = field[..at].trim_ascii();
        let value = field[at + 1..].trim_ascii();
        if name.eq_ignore_ascii_case(b"filename*") && extended.is_none() {
            extended = extended_filename(value).filter(|name| !name.is_empty());
        } else if name.eq_ignore_ascii_case(b"filename") && ordinary.is_none() {
            ordinary = ordinary_filename(value).filter(|name| !name.is_empty());
        }
    }
    extended.or(ordinary)
}

fn filename(fields: &[(&[u8], &[u8])], url: &str, mime: &str) -> String {
    let explicit = disposition_filename(field(fields, b"content-disposition").unwrap_or_default());
    let fallback = url.split(['?', '#']).next().unwrap_or_default().split_once("://")
        .and_then(|(_, authority)| authority.split_once('/')).map_or("", |(_, path)| path.rsplit('/').next().unwrap_or_default());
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

fn extended_filename(value: &[u8]) -> Option<String> {
    if !value.is_ascii() || value.contains(&b'"') { return None; }
    let mut parts = value.splitn(3, |&byte| byte == b'\'');
    let charset = parts.next()?;
    parts.next()?;
    let encoded = parts.next()?;
    if encoded.contains(&b'\'') { return None; }
    if charset.eq_ignore_ascii_case(b"utf-8") {
        return percent_decode(encoded).decode_utf8().ok().map(|name| name.into_owned());
    }
    if charset.eq_ignore_ascii_case(b"iso-8859-1") {
        return Some(percent_decode(encoded).map(char::from).collect());
    }
    None
}

fn ordinary_filename(value: &[u8]) -> Option<String> {
    let mut unquoted = Vec::new();
    let value = if let Some(inner) = value.strip_prefix(b"\"").and_then(|value| value.strip_suffix(b"\"")) {
        let mut bytes = inner.iter().copied();
        while let Some(byte) = bytes.next() {
            unquoted.push(if byte == b'\\' { bytes.next()? } else { byte });
        }
        unquoted.as_slice()
    } else {
        value
    };
    percent_decode(value).decode_utf8().ok().map(|name| name.into_owned())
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
    pub(crate) fn full() -> Self { Self { range: None } }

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
    directory: Directory,
    name: String,
    file: DownloadFile,
    retain: bool,
}

impl Staging {
    fn create(root: &Destination, guid: &str) -> io::Result<Self> {
        let directory = root.open()?;
        let name = format!(".{guid}.crdownload");
        Self::in_directory(directory, name)
    }

    fn resumed(directory: Directory, guid: &str) -> io::Result<Self> {
        let generation = RandomIds.browser_id();
        Self::in_directory(directory, format!(".{guid}.{generation}.crdownload"))
    }

    fn in_directory(directory: Directory, name: String) -> io::Result<Self> {
        let file = directory.create(&name)?;
        Ok(Self { directory, name, file, retain: false })
    }

    fn publish(&mut self, name: &str) -> io::Result<()> {
        self.directory.publish(&self.name, name)?;
        self.name.clear();
        Ok(())
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.retain && !self.name.is_empty() && let Err(error) = self.directory.remove(&self.name) {
            eprintln!("removing an interrupted download: {error}");
        }
    }
}

fn file_digest(file: &mut DownloadFile, cancellation: &DownloadCancellation) -> io::Result<[u8; 32]> {
    file.rewind()?;
    let mut hash = Sha256::new();
    let mut block = [0; 64 * 1024];
    loop {
        if cancellation.is_canceled() { return Err(io::ErrorKind::Interrupted.into()); }
        let count = file.read(&mut block)?;
        if count == 0 { break; }
        hash.update(&block[..count]);
    }
    Ok(hash.finish().as_ref().try_into().expect("SHA-256 has a 32-byte digest"))
}

fn copy_prefix(source: DownloadFile, output: &mut DownloadFile, bytes: u64, cancellation: &DownloadCancellation) -> io::Result<Option<<Sha256 as Hash>::Context>> {
    let mut reader = source.take(bytes);
    let mut digest = Sha256::new();
    let mut block = [0; 64 * 1024];
    while reader.limit() != 0 {
        if cancellation.is_canceled() { return Err(io::ErrorKind::Interrupted.into()); }
        let count = reader.read(&mut block)?;
        if count == 0 { return Ok(None); }
        output.write_all(&block[..count])?;
        digest.update(&block[..count]);
    }
    Ok(Some(digest))
}

fn reconcile_publication(root: &Destination, guid: &str, source: &str, target: &str, bytes: u64, digest: [u8; 32], cancellation: &DownloadCancellation)
    -> io::Result<Option<RetainedPartial>> {
    let directory = root.open()?;
    let mismatch = || io::Error::new(io::ErrorKind::InvalidData, "the complete download no longer matches its saved digest");
    let previous = match directory.partial(source) {
        Ok(file) => {
            let metadata = file.metadata()?;
            if metadata.len != bytes { return Err(mismatch()); }
            let mut staged = Staging::resumed(directory.try_clone()?, guid)?;
            let copied = copy_prefix(file, &mut staged.file, bytes, cancellation)?.ok_or_else(mismatch)?.finish();
            if copied.as_ref() != digest { return Err(mismatch()); }
            staged.file.sync_data()?;
            cancellation.publish(|| staged.publish(target))?;
            let verified = staged.file.metadata()?;
            let path = directory.identity(target)?;
            if path != verified.identity { return Err(mismatch()); }
            Some(RetainedPartial { directory: directory.try_clone()?, name: source.to_owned(), device: metadata.identity.0, inode: metadata.identity.1 })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut file = directory.partial(target)?;
            if file.metadata()?.len != bytes || file_digest(&mut file, cancellation)? != digest { return Err(mismatch()); }
            cancellation.publish(|| Ok(()))?;
            None
        }
        Err(error) => return Err(error),
    };
    directory.sync_all()?;
    Ok(previous)
}

struct RetainedPartial {
    directory: Directory,
    name: String,
    device: u64,
    inode: u64,
}

impl RetainedPartial {
    fn remove(self) {
        if let Ok(path) = self.directory.identity(&self.name)
            && path == (self.device, self.inode)
            && let Err(error) = self.directory.remove(&self.name) {
            eprintln!("removing the replaced partial download: {error}");
        }
    }
}

struct PreparedPartial {
    previous: Option<RetainedPartial>,
    working: Option<Staging>,
    short: bool,
    digest: <Sha256 as Hash>::Context,
}

impl PreparedPartial {
    fn open(root: &Destination, guid: &str, source: Option<String>, copy: u64, cancellation: &DownloadCancellation) -> io::Result<Self> {
        let Some(name) = source else { return Ok(Self { previous: None, working: None, short: false, digest: Sha256::new() }); };
        let directory = root.open()?;
        let source = match directory.partial(&name) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound && copy == 0 => return Ok(Self { previous: None, working: None, short: false, digest: Sha256::new() }),
            Err(error) => return Err(error),
        };
        let metadata = source.metadata()?;
        let previous = Some(RetainedPartial { directory: directory.try_clone()?, name, device: metadata.identity.0, inode: metadata.identity.1 });
        if copy == 0 || metadata.len < copy { return Ok(Self { previous, working: None, short: metadata.len < copy, digest: Sha256::new() }); }
        let mut working = Staging::resumed(directory, guid)?;
        let Some(digest) = copy_prefix(source, &mut working.file, copy, cancellation)? else {
            return Ok(Self { previous, working: None, short: true, digest: Sha256::new() });
        };
        working.file.sync_data()?;
        working.directory.sync_all()?;
        Ok(Self { previous, working: Some(working), short: false, digest })
    }
}

struct DecodedFile<'a> {
    cancellation: &'a DownloadCancellation,
    file: &'a mut DownloadFile,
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
    original_mime: String,
    start: i64,
    etag: Vec<u8>,
    last_modified: Vec<u8>,
    interruption: profile_history::DownloadInterruption,
}

impl Receipt {
    fn record_stop(&self, guid: &str, target_path: &str, total: u64, stop: profile_history::DownloadStop) -> Result<(), profile_history::Error> {
        let row = profile_history::StoppedDownload {
            guid, target_path, urls: &self.urls, tab_url: &self.tab_url, mime: &self.mime, original_mime: &self.original_mime,
            etag: &self.etag, last_modified: &self.last_modified, total_bytes: i64::try_from(total).map_err(|_| profile_history::Error::InvalidDownload)?,
            start_micros: self.start, stop,
        };
        self.store.lock().expect("the download history is not poisoned").record_stopped_download(&row)
    }

    fn record_completion(&self, guid: &str, path: &str, bytes: u64) -> Result<(), profile_history::Error> {
        let bytes = i64::try_from(bytes).map_err(|_| profile_history::Error::InvalidDownload)?;
        let row = profile_history::CompletedDownload {
            guid, path, urls: &self.urls, tab_url: &self.tab_url, mime: &self.mime,
            original_mime: &self.original_mime, etag: &self.etag,
            last_modified: &self.last_modified, bytes, start_micros: self.start, end_micros: now_micros().max(self.start),
            interruption: self.interruption,
        };
        self.store.lock().expect("the download history is not poisoned").record_download(&row)
    }
}

fn now_micros() -> i64 { profile_cookies::ChromeTime::from_system_time(std::time::SystemTime::now()).windows_epoch_micros() }

struct Transfer {
    publisher: EventPublisher,
    cancellation: Arc<DownloadCancellation>,
    guid: String,
    root: Destination,
    destination: Option<String>,
    total: u64,
    wire_length: Option<u64>,
    written: u64,
    validator: Option<Vec<u8>>,
    received: u64,
    staging: Option<Staging>,
    codings: Vec<Coding>,
    receipt: Option<Receipt>,
    digest: Option<<Sha256 as Hash>::Context>,
    completed: bool,
    stop: Option<profile_history::DownloadStop>,
    restored: bool,
    last_progress: Option<std::time::Instant>,
    _lifetime: Sender<()>,
    _resume_claim: Option<ResumeClaim>,
}

fn checkpoint_validators(validator: Option<&[u8]>, receipt: &Receipt) -> (String, String) {
    if validator.is_none() { return (String::new(), String::new()); }
    let etag = std::str::from_utf8(&receipt.etag).unwrap_or_default().to_owned();
    let last_modified = std::str::from_utf8(&receipt.last_modified).unwrap_or_default().to_owned();
    (etag, last_modified)
}

struct PreparedPublication {
    staging: PathBuf,
    bytes: u64,
    digest: [u8; 32],
}

impl Transfer {
    fn progress(&self, state: &str, path: Option<String>) {
        if self.restored { return; }
        let path = path.map_or_else(String::new, |p| format!(",\"filePath\":{}", string(&p)));
        self.publisher.publish_download(&format!(
            "{{\"method\":\"Browser.downloadProgress\",\"params\":{{\"guid\":{},\"totalBytes\":{},\"receivedBytes\":{},\"state\":{}{path}}}}}",
            string(&self.guid), self.total, self.received, string(state)));
    }

    fn file(&mut self) -> io::Result<&mut Staging> {
        if self.staging.is_none() {
            self.staging = Some(if self.restored {
                let staged = Staging::resumed(self.root.open()?, &self.guid)?;
                staged.directory.sync_all()?;
                staged
            } else { Staging::create(&self.root, &self.guid)? });
        }
        Ok(self.staging.as_mut().expect("the staging file opened"))
    }

    fn append(mut self, chunk: Vec<u8>) -> io::Result<Self> {
        if self.cancellation.is_canceled() { return Err(io::ErrorKind::Interrupted.into()); }
        if self.destination.is_some() {
            self.file()?.file.write_all(&chunk)?;
            if let Some(digest) = &mut self.digest { digest.update(&chunk); }
        }
        self.written += chunk.len() as u64;
        if !self.codings.is_empty() { return Ok(self); }
        self.received += chunk.len() as u64;
        if self.last_progress.is_none_or(|time| time.elapsed() >= std::time::Duration::from_millis(500)) {
            self.progress("inProgress", None);
            self.last_progress = Some(std::time::Instant::now());
        }
        Ok(self)
    }

    fn prepare_publication(&mut self, record_checkpoint: bool) -> io::Result<Option<PreparedPublication>> {
        if self.wire_length.is_some_and(|length| self.written != length) { return Err(io::ErrorKind::UnexpectedEof.into()); }
        if self.destination.is_none() { return Ok(None); }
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
        let bytes = self.received;
        let digest = self.digest.take();
        let staged = self.file()?;
        if staged.file.metadata()?.len != bytes { return Err(io::ErrorKind::UnexpectedEof.into()); }
        staged.file.sync_data()?;
        if !record_checkpoint { return Ok(None); }
        staged.directory.sync_all()?;
        let digest = digest.expect("a retained unencoded download calculates a digest").finish();
        let digest = digest.as_ref().try_into().expect("SHA-256 has a 32-byte digest");
        Ok(Some(PreparedPublication { staging: Path::new(DOWNLOAD_DIRECTORY).join(&staged.name), bytes, digest }))
    }

    fn finish(mut self) -> io::Result<()> {
        let Some(name) = self.destination.clone() else {
            self.received = 0;
            return Ok(());
        };
        let cancellation = Arc::clone(&self.cancellation);
        let staged = self.file()?;
        cancellation.publish(|| staged.publish(&name))?;
        let directory_synced = staged.directory.sync_all();
        self.completed = true;
        if self.total == 0 { self.total = self.received; }
        let path = format!("{DOWNLOAD_DIRECTORY}/{name}");
        let stored = self.receipt.as_ref().map(|receipt| receipt.record_completion(&self.guid, &path, self.received)).transpose();
        if matches!(stored, Ok(Some(()))) { self.publisher.restore_downloads([self.guid.clone()]); }
        self.progress("completed", Some(path));
        stored.map(|_| ()).map_err(io::Error::other).and(directory_synced)
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.publisher.end_download(&self.guid);
        if !self.completed {
            let discard = self.cancellation.discards_partial();
            let stop = if discard {
                Some(if self.cancellation.was_canceled_on_shutdown() {
                    profile_history::DownloadStop::BrowserShutdown
                } else {
                    profile_history::DownloadStop::UserCanceled
                })
            } else {
                self.stop
            };
            if stop.is_some() || self.cancellation.is_canceled() {
                self.received = 0;
                if discard && let Some(staging) = &mut self.staging { staging.retain = false; }
            }
            let retained = self.staging.as_ref().is_some_and(|staged| staged.retain);
            if !self.restored && !retained { self.cancellation.cancel(); }
            drop(self.staging.take());
            if let Some(stop) = stop && let Err(error) = self.record_stop(stop) {
                eprintln!("recording stopped download: {error}");
            }
            self.progress("canceled", None);
        }
    }
}

impl Transfer {
    fn record_stop(&self, stop: profile_history::DownloadStop) -> Result<(), profile_history::Error> {
        let Some(receipt) = &self.receipt else { return Ok(()); };
        let target_path = self.destination.as_ref().map_or_else(String::new, |name| format!("{DOWNLOAD_DIRECTORY}/{name}"));
        receipt.record_stop(&self.guid, &target_path, self.total, stop)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Delivery {
    #[default]
    Document,
    Download,
    RefusedByDefault,
    Denied,
}

impl Delivery {
    pub(crate) fn outlives_navigation(self) -> bool { self != Self::Document }

    pub(crate) fn reports_completion(self) -> bool { matches!(self, Self::Document | Self::RefusedByDefault) }
}

pub(crate) struct DownloadContext {
    root: Destination,
    publisher: EventPublisher,
    history: Option<Arc<Mutex<profile_history::HistoryStore>>>,
    checkpoints: Option<Rc<DownloadCheckpoints>>,
    transfer_lifetime: Sender<()>,
    resuming: Arc<Mutex<HashSet<String>>>,
}

pub(crate) enum PreparedResume {
    Published,
    Fetch { url: String, request: DownloadRequest, download: Rc<DownloadStream> },
}

struct CancelPreparation(Option<Arc<DownloadCancellation>>);

impl Drop for CancelPreparation {
    fn drop(&mut self) {
        if let Some(cancellation) = self.0.take() { cancellation.cancel(); }
    }
}

struct ResumeClaim {
    active: Arc<Mutex<HashSet<String>>>,
    guid: String,
}

impl ResumeClaim {
    fn acquire(active: &Arc<Mutex<HashSet<String>>>, guid: &str) -> Result<Self, DownloadResumeError> {
        if !active.lock().expect("the download recovery registry is not poisoned").insert(guid.to_owned()) {
            return Err(DownloadResumeError::AlreadyActive);
        }
        Ok(Self { active: Arc::clone(active), guid: guid.to_owned() })
    }
}

impl Drop for ResumeClaim {
    fn drop(&mut self) {
        self.active.lock().expect("the download recovery registry is not poisoned").remove(&self.guid);
    }
}

impl DownloadContext {
    pub(crate) fn new(root: Destination, publisher: EventPublisher, history: Option<Arc<Mutex<profile_history::HistoryStore>>>,
        checkpoints: Option<Rc<DownloadCheckpoints>>, transfer_lifetime: Sender<()>) -> Self {
        Self { root, publisher, history, checkpoints, transfer_lifetime, resuming: Arc::default() }
    }

    pub(crate) async fn prepare_resume(&self, guid: &str) -> Result<PreparedResume, DownloadResumeError> {
        let (Some(checkpoints), Some(history)) = (&self.checkpoints, &self.history) else { return Err(DownloadResumeError::NoProfile); };
        let claim = ResumeClaim::acquire(&self.resuming, guid)?;
        let record = checkpoints.retained(guid)?;
        if history.lock().expect("the download history is not poisoned").download_guids()
            .map_err(|error| DownloadResumeError::Checkpoint(io::Error::other(error)))?.iter().any(|saved| saved == guid) {
            checkpoints.remove_retained(guid).map_err(DownloadResumeError::Checkpoint)?;
            return Err(DownloadResumeError::NotFound);
        }
        let ResumePlan { record, url, target, source, offset, total, validator, publication_digest } = ResumePlan::from_checkpoint(record)?;
        let retained = &record.checkpoint;
        let receipt = record.receipt_context();
        let receipt = Receipt {
            store: Arc::clone(history), urls: retained.url_chain.clone(), tab_url: receipt.tab_url.clone(), mime: receipt.mime_type.clone(), original_mime: receipt.original_mime_type.clone(),
            start: receipt.start_micros, etag: retained.etag.as_bytes().to_vec(), last_modified: retained.last_modified.as_bytes().to_vec(),
            interruption: profile_history::DownloadInterruption::Crash,
        };
        let root = self.root.clone();
        let open_lifetime = self.transfer_lifetime.clone();
        let cancellation = Arc::new(DownloadCancellation::default());
        let mut prepare = CancelPreparation(Some(Arc::clone(&cancellation)));
        let worker_cancel = Arc::clone(&cancellation);
        if let Some(digest) = publication_digest {
            let source = source.expect("a prepared publication has a staging path");
            let completed = guid.to_owned();
            smol::unblock(move || {
                let _open_lifetime = open_lifetime;
                let _claim = claim;
                let previous = reconcile_publication(&root, &completed, &source, &target, offset, digest, &worker_cancel)
                    .map_err(DownloadResumeError::PartialFile)?;
                receipt.record_completion(&completed, &format!("{DOWNLOAD_DIRECTORY}/{target}"), offset)
                    .map_err(|error| DownloadResumeError::Checkpoint(io::Error::other(error)))?;
                if let Some(previous) = previous { previous.remove(); }
                Ok::<_, DownloadResumeError>(())
            }).await?;
            self.publisher.restore_downloads([guid.to_owned()]);
            checkpoints.remove_retained(guid).map_err(DownloadResumeError::Checkpoint)?;
            return Ok(PreparedResume::Published);
        }
        let copy = if validator.is_some() { offset } else { 0 };
        let guid = guid.to_owned();
        let prepare_guid = guid.clone();
        let (partial, claim, _open_lifetime) = smol::unblock(move || {
            (PreparedPartial::open(&root, &prepare_guid, source, copy, &worker_cancel), claim, open_lifetime)
        }).await;
        let PreparedPartial { previous, working, short, digest } = partial.map_err(DownloadResumeError::PartialFile)?;
        drop(prepare.0.take());
        let mut download = DownloadStream::new(self, String::new(), Rc::new(Cell::new(Delivery::Download)), Arc::clone(&cancellation), String::new());
        download.restored = Some(RestoredDownload {
            previous: RefCell::new(previous), short: Cell::new(if short { ShortResume::Probe } else { ShortResume::No }), completed: Cell::new(false),
            redirect: RefCell::default(),
        });
        let request = DownloadRequest { range: validator.clone().map(|value| (offset, value)) };
        let transfer = Transfer { publisher: self.publisher.clone(), cancellation, guid: guid.clone(), root: self.root.clone(), destination: Some(target),
            total: total.unwrap_or(0), wire_length: total, written: copy, validator, received: copy, staging: working, codings: Vec::new(), receipt: Some(receipt),
            digest: Some(digest), completed: false, stop: None, restored: true, last_progress: None, _lifetime: self.transfer_lifetime.clone(), _resume_claim: Some(claim) };
        checkpoints.track(record);
        self.publisher.start_download(&guid, Arc::clone(&transfer.cancellation));
        download.checkpoint_guid.replace(Some(guid));
        download.transfer.replace(Some(transfer));
        Ok(PreparedResume::Fetch { url, request, download: Rc::new(download) })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShortResume { No, Probe, NeedsFull }

struct RestoredDownload {
    previous: RefCell<Option<RetainedPartial>>,
    short: Cell<ShortResume>,
    completed: Cell<bool>,
    redirect: RefCell<Option<Vec<u8>>>,
}

// URLLoader allocates a 2 MiB response data pipe for a 64-bit Chromium build.
pub(crate) const REFUSED_BODY_READ_WINDOW: usize = 2 * 1024 * 1024;

pub(crate) struct DownloadStream {
    root: Destination,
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
    restored: Option<RestoredDownload>,
    publication_prepared: Cell<bool>,
}

impl std::fmt::Debug for DownloadStream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("DownloadStream").field("frame", &self.frame).finish_non_exhaustive()
    }
}

impl DownloadStream {
    pub(crate) fn new(context: &DownloadContext, frame: String, delivery: Rc<Cell<Delivery>>, cancellation: Arc<DownloadCancellation>, tab_url: String) -> Self {
        Self { root: context.root.clone(), publisher: context.publisher.clone(), frame, delivery, cancellation, transfer: RefCell::default(),
            history: context.history.clone(), checkpoints: context.checkpoints.clone(), checkpoint_guid: RefCell::default(), urls: RefCell::default(),
            tab_url, transfer_lifetime: context.transfer_lifetime.clone(), restored: None, publication_prepared: Cell::new(false) }
    }

    pub(crate) fn follow(&self, url: &str) {
        if self.history.is_some() { self.urls.borrow_mut().push(url.to_owned()); }
    }

    pub(crate) fn begin(&self, url: &str, protocol: &str, mime: &str, fields: &[(&[u8], &[u8])]) {
        let policy = self.publisher.download_behavior();
        let codings = content_decoding::codings(fields);
        let wire_length = length(fields);
        let total = if codings.is_empty() { wire_length.unwrap_or(0) } else { 0 };
        if policy == DownloadBehavior::Default {
            // With no download policy, Chromium types generic bytes named `.crx` as an extension.
            let extension = mime == "application/octet-stream" && filename(fields, url, mime).to_ascii_lowercase().ends_with(".crx");
            self.record_refusal(if extension { "application/x-chrome-extension" } else { mime }, fields, total);
            self.delivery.set(Delivery::RefusedByDefault);
            return;
        }
        let guid = RandomIds.browser_id();
        let suggested = filename(fields, url, mime);
        self.publisher.start_download(&guid, Arc::clone(&self.cancellation));
        self.publisher.publish_download(&format!(
            "{{\"method\":\"Browser.downloadWillBegin\",\"params\":{{\"frameId\":{},\"guid\":{},\"url\":{},\"suggestedFilename\":{}}}}}",
            string(&self.frame), string(&guid), string(url), string(&suggested)));
        let destination = match policy {
            DownloadBehavior::AllowAndName => Some(guid.clone()),
            DownloadBehavior::Allow => Some(suggested),
            _ => None,
        };
        let receipt = self.receipt(mime, fields);
        let mut transfer = Transfer { publisher: self.publisher.clone(), cancellation: Arc::clone(&self.cancellation), guid, root: self.root.clone(), destination, total, wire_length, written: 0, validator: range_validator(protocol, fields), received: 0,
            staging: None, codings, receipt, digest: None, completed: false, stop: None, restored: false, last_progress: None, _lifetime: self.transfer_lifetime.clone(), _resume_claim: None };
        transfer.progress("inProgress", None);
        if transfer.destination.is_none() {
            transfer.stop = Some(profile_history::DownloadStop::RefusedByPolicy);
            self.delivery.set(Delivery::Denied);
        } else {
            self.delivery.set(Delivery::Download);
            self.start_checkpoint(&mut transfer);
            self.transfer.replace(Some(transfer));
        }
    }

    fn receipt(&self, mime: &str, fields: &[(&[u8], &[u8])]) -> Option<Receipt> {
        self.history.as_ref().map(|store| Receipt {
            store: Arc::clone(store), urls: self.urls.take(), tab_url: self.tab_url.clone(), mime: mime.to_owned(), original_mime: declared_type(fields), start: now_micros(),
            etag: field(fields, b"etag").unwrap_or_default().to_vec(), last_modified: field(fields, b"last-modified").unwrap_or_default().to_vec(),
            interruption: profile_history::DownloadInterruption::None,
        })
    }

    /// Records a download that arrived before any download policy was set: nothing is announced or
    /// saved, but History keeps the refusal.
    fn record_refusal(&self, mime: &str, fields: &[(&[u8], &[u8])], total: u64) {
        let Some(mut receipt) = self.receipt(mime, fields) else { return; };
        // With no download policy, Chromium records the requested URL as the tab's.
        if let Some(requested) = receipt.urls.first() { receipt.tab_url.clone_from(requested); }
        if let Err(error) = receipt.record_stop(&RandomIds.browser_id(), "", total, profile_history::DownloadStop::RefusedByPolicy) {
            eprintln!("recording refused download: {error}");
        }
    }

    fn start_checkpoint(&self, transfer: &mut Transfer) {
        let (Some(owner), Some(name), Some(receipt)) = (&self.checkpoints, &transfer.destination, &transfer.receipt) else { return; };
        if !transfer.codings.is_empty() { return; }
        let Ok(total_bytes) = i64::try_from(transfer.total) else { return; };
        let (etag, last_modified) = checkpoint_validators(transfer.validator.as_deref(), receipt);
        let record = profile_downloads::Checkpoint {
            guid: transfer.guid.clone(), url_chain: receipt.urls.clone(), etag, last_modified, total_bytes, received_bytes: 0,
            state: 0, interrupt_reason: 0, current_path: PathBuf::new(), target_path: Path::new(DOWNLOAD_DIRECTORY).join(name),
        };
        let context = profile_downloads::ReceiptContext { start_micros: receipt.start, tab_url: receipt.tab_url.clone(),
            mime_type: receipt.mime.clone(), original_mime_type: receipt.original_mime.clone() };
        match owner.start(record, context) {
            Ok(()) => {
                self.checkpoint_guid.replace(Some(transfer.guid.clone()));
                transfer.digest = Some(Sha256::new());
            }
            Err(error) => eprintln!("starting download checkpoint: {error}"),
        }
    }

    fn update_checkpoint(&self, transfer: &mut Transfer) {
        let (Some(owner), Some(stage), Some(guid)) = (&self.checkpoints, &mut transfer.staging, self.checkpoint_guid.borrow().clone()) else { return; };
        let path = Path::new(DOWNLOAD_DIRECTORY).join(&stage.name);
        match owner.progress(&guid, &path, &stage.file, &stage.directory, transfer.written, std::time::Instant::now()) {
            Ok(()) if self.restored.is_some() => {
                stage.retain = true;
                self.remove_previous_partial();
            }
            Ok(()) => {}
            Err(error) => eprintln!("updating download checkpoint: {error}"),
        }
    }

    fn reset_checkpoint(&self, transfer: &mut Transfer) {
        let guid = self.checkpoint_guid.borrow().clone();
        let (Some(owner), Some(receipt), Some(guid)) = (&self.checkpoints, &transfer.receipt, guid) else { return; };
        let Ok(total) = i64::try_from(transfer.total) else { self.end_checkpoint(); return; };
        if !transfer.codings.is_empty() {
            transfer.digest = None;
            self.end_checkpoint();
            return;
        }
        transfer.digest = Some(Sha256::new());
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
        if let Some(restored) = &self.restored && http1::redirect::is_redirect_status(status)
            && transfer.written == 0 && let Some(location) = field(fields, b"location").filter(|value| !value.is_empty()) {
            restored.redirect.replace(Some(location.to_vec()));
            self.transfer.replace(Some(transfer));
            return;
        }
        if let Some(receipt) = &mut transfer.receipt && status == 200 {
            receipt.etag = field(fields, b"etag").unwrap_or_default().to_vec();
            receipt.last_modified = field(fields, b"last-modified").unwrap_or_default().to_vec();
            receipt.mime = declared_type(fields);
            receipt.original_mime.clone_from(&receipt.mime);
        }
        if let Some(receipt) = &mut transfer.receipt && status == 206 && receipt.mime.is_empty() {
            receipt.mime = declared_type(fields);
            receipt.original_mime.clone_from(&receipt.mime);
        }
        match status {
            200 => {
                transfer.received = 0;
                transfer.written = 0;
                transfer.codings = content_decoding::codings(fields);
                transfer.wire_length = length(fields);
                transfer.total = if transfer.codings.is_empty() { transfer.wire_length.unwrap_or(0) } else { 0 };
                transfer.validator = range_validator(protocol, fields);
                self.reset_checkpoint(&mut transfer);
                if let Some(staged) = &mut transfer.staging { staged.retain = false; }
                drop(transfer.staging.take());
                transfer.progress("inProgress", None);
            }
            206 => {
                let Some(validator) = &transfer.validator else { return; };
                let name = if validator.starts_with(b"\"") { b"etag".as_slice() } else { b"last-modified" };
                if field(fields, name).is_some_and(|value| value != validator) { return; }
                if !transfer.codings.is_empty() || !content_decoding::codings(fields).is_empty() { return; }
                let Some(size) = resumed_size(fields, transfer.written, transfer.wire_length) else { return; };
                if let Some(restored) = &self.restored && restored.short.get() == ShortResume::Probe {
                    restored.short.set(ShortResume::NeedsFull);
                }
                transfer.wire_length = Some(size);
                transfer.total = size;
            }
            404 if !transfer.restored => {
                transfer.stop = Some(profile_history::DownloadStop::BadServerContent);
                return;
            }
            _ => return,
        }
        self.transfer.replace(Some(transfer));
    }

    pub(crate) fn consumes_response(&self) -> bool { self.delivery.get() != Delivery::Document }

    pub(crate) fn refused(&self) -> bool { matches!(self.delivery.get(), Delivery::RefusedByDefault | Delivery::Denied) }

    pub(crate) fn policy_refuses(&self) -> bool {
        matches!(self.publisher.download_behavior(), DownloadBehavior::Default | DownloadBehavior::HeadlessDefault | DownloadBehavior::Deny)
    }

    pub(crate) fn finish_at_recovery_head(&self) -> bool {
        self.restored.as_ref().is_some_and(|restored| restored.short.get() == ShortResume::NeedsFull
            || restored.redirect.borrow().is_some() || self.transfer.borrow().is_none())
    }

    pub(crate) fn take_resume_redirect(&self) -> Option<Vec<u8>> { self.restored.as_ref()?.redirect.take() }

    pub(crate) fn follow_resume_redirect(&self, url: &str) -> Result<(), DownloadResumeError> {
        if let (Some(owner), Some(guid)) = (&self.checkpoints, self.checkpoint_guid.borrow().as_ref()) {
            owner.append_redirect(guid, url).map_err(DownloadResumeError::Checkpoint)?;
        }
        if let Some(transfer) = self.transfer.borrow_mut().as_mut() && let Some(receipt) = &mut transfer.receipt {
            receipt.urls.push(url.to_owned());
        }
        Ok(())
    }

    pub(crate) fn retry_short_resume(&self) -> Option<DownloadRequest> {
        let restored = self.restored.as_ref()?;
        if restored.short.get() != ShortResume::NeedsFull { return None; }
        restored.short.set(ShortResume::No);
        let mut slot = self.transfer.borrow_mut();
        let transfer = slot.as_mut()?;
        transfer.receipt.as_mut()?.interruption = profile_history::DownloadInterruption::FileTooShort;
        transfer.validator = None;
        transfer.written = 0;
        transfer.received = 0;
        Some(DownloadRequest::full())
    }

    pub(crate) async fn wait_canceled(&self) { self.cancellation.wait_canceled().await; }

    pub(crate) fn resume_completed(&self) -> bool { self.restored.as_ref().is_some_and(|restored| restored.completed.get()) }

    fn remove_previous_partial(&self) {
        if let Some(restored) = &self.restored && let Some(previous) = restored.previous.take() { previous.remove(); }
    }

    pub(crate) async fn append(&self, chunk: &[u8]) {
        let Some(transfer) = self.transfer.take() else { return; };
        let bytes = chunk.to_vec();
        match smol::unblock(move || transfer.append(bytes)).await {
            Ok(mut transfer) => {
                self.update_checkpoint(&mut transfer);
                self.transfer.replace(Some(transfer));
            }
            Err(error) => eprintln!("writing download data: {error}"),
        }
    }

    pub(crate) async fn finish(&self) {
        if self.finish_at_recovery_head() { return; }
        let Some(mut transfer) = self.transfer.take() else { return; };
        let guid = self.checkpoint_guid.borrow().clone();
        let checkpoint = guid.as_ref().zip(self.checkpoints.as_ref());
        let record = checkpoint.is_some();
        let prepared = smol::unblock(move || {
            let publication = transfer.prepare_publication(record)?;
            Ok::<_, io::Error>((transfer, publication))
        }).await;
        let (mut transfer, publication) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => { eprintln!("preparing download publication: {error}"); return; }
        };
        if self.cancellation.is_canceled() { return; }
        if let (Some((guid, owner)), Some(publication)) = (checkpoint, publication) {
            if let Err(error) = owner.prepare_publication(guid, publication.staging, publication.bytes, publication.digest) {
                eprintln!("recording download publication: {error}");
                return;
            }
            transfer.staging.as_mut().expect("a prepared publication owns its file").retain = true;
            self.publication_prepared.set(true);
            self.remove_previous_partial();
        }
        match smol::unblock(move || transfer.finish()).await {
            Ok(()) => {
                if let Some(restored) = &self.restored { restored.completed.set(true); }
                self.end_checkpoint();
            }
            Err(error) => eprintln!("publishing download: {error}"),
        }
    }
}

impl Drop for DownloadStream {
    fn drop(&mut self) {
        if self.restored.is_some() { self.cancellation.abandon(); }
        let discard = self.cancellation.discards_partial();
        drop(self.transfer.get_mut().take());
        if (self.restored.is_none() && !self.publication_prepared.get()) || discard {
            self.remove_previous_partial();
            self.end_checkpoint();
        } else if let (Some(owner), Some(guid)) = (&self.checkpoints, self.checkpoint_guid.take()) {
            owner.release(&guid);
        }
    }
}
