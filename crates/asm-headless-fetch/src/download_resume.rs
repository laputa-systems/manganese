use std::fmt;
use std::io;
use std::path::{Component, Path};

use devtools_endpoint::endpoint::DOWNLOAD_DIRECTORY;
use profile_downloads::DownloadRecord;

/// Why a retained download could not be resumed.
#[derive(Debug)]
#[non_exhaustive]
pub enum DownloadResumeError {
    NoProfile,
    NotFound,
    AlreadyActive,
    QueueFull,
    ServiceClosed,
    InvalidCheckpoint,
    Checkpoint(io::Error),
    PartialFile(io::Error),
    Network(crate::FetchError),
    Incomplete,
}

impl fmt::Display for DownloadResumeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoProfile => formatter.write_str("the browser has no persistent download profile"),
            Self::NotFound => formatter.write_str("there is no interrupted download with this GUID"),
            Self::AlreadyActive => formatter.write_str("this download is already active"),
            Self::QueueFull => formatter.write_str("the browser download queue is full"),
            Self::ServiceClosed => formatter.write_str("the browser download service has closed"),
            Self::InvalidCheckpoint => formatter.write_str("the saved download cannot be resumed"),
            Self::Checkpoint(error) => write!(formatter, "opening the saved download: {error}"),
            Self::PartialFile(error) => write!(formatter, "opening the partial download: {error}"),
            Self::Network(error) => error.fmt(formatter),
            Self::Incomplete => formatter.write_str("the resumed transfer did not publish a complete file"),
        }
    }
}

impl std::error::Error for DownloadResumeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Checkpoint(error) | Self::PartialFile(error) => Some(error),
            Self::Network(error) => Some(error),
            _ => None,
        }
    }
}

pub(crate) struct ResumePlan {
    pub(crate) record: DownloadRecord,
    pub(crate) url: String,
    pub(crate) target: String,
    pub(crate) source: Option<String>,
    pub(crate) offset: u64,
    pub(crate) total: Option<u64>,
    pub(crate) validator: Option<Vec<u8>>,
    pub(crate) publication_digest: Option<[u8; 32]>,
}

impl ResumePlan {
    pub(crate) fn from_checkpoint(record: DownloadRecord) -> Result<Self, DownloadResumeError> {
        let checkpoint = &record.checkpoint;
        let invalid = DownloadResumeError::InvalidCheckpoint;
        if !valid_guid(&checkpoint.guid) || checkpoint.state != 0 || checkpoint.interrupt_reason != 0
            || record.has_received_slices() || record.has_request_headers() || record.has_arbitrary_range()
            || record.receipt_context().start_micros <= 0
            || checkpoint.url_chain.iter().any(|url| !crate::canonical_http_target(url) && !crate::https::canonical_https_target(url)) {
            return Err(invalid);
        }
        let url = checkpoint.url_chain.last().ok_or(DownloadResumeError::InvalidCheckpoint)?.clone();
        let Some(target) = share_name(&checkpoint.target_path) else { return Err(invalid); };
        let source = if checkpoint.current_path.as_os_str().is_empty() {
            None
        } else {
            let Some(source) = share_name(&checkpoint.current_path) else { return Err(invalid); };
            if source == target || !staged_for(source, target, &checkpoint.guid) { return Err(invalid); }
            Some(source.to_owned())
        };
        let offset = u64::try_from(checkpoint.received_bytes).map_err(|_| DownloadResumeError::InvalidCheckpoint)?;
        let total = match checkpoint.total_bytes {
            -1 | 0 => None,
            count => Some(u64::try_from(count).map_err(|_| DownloadResumeError::InvalidCheckpoint)?),
        };
        if total.is_some_and(|count| offset > count) || (offset != 0 && source.is_none()) { return Err(invalid); }
        let validator = if offset > 0 { retained_validator(checkpoint) } else { None };
        let publication_digest = if checkpoint.total_bytes == checkpoint.received_bytes && source.is_some() {
            record.partial_hash().try_into().ok()
        } else { None };
        let target = target.to_owned();
        Ok(Self { record, url, target, source, offset, total, validator, publication_digest })
    }
}

pub(crate) fn valid_guid(guid: &str) -> bool {
    guid.len() == 36 && guid.bytes().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) { byte == b'-' } else { byte.is_ascii_hexdigit() }
    })
}

pub(crate) fn same_origin(from: &str, to: &str) -> bool {
    match (url::Url::parse(from), url::Url::parse(to)) {
        (Ok(from), Ok(to)) => from.origin() == to.origin(),
        _ => false,
    }
}

fn share_name(path: &Path) -> Option<&str> {
    let mut parts = path.strip_prefix(DOWNLOAD_DIRECTORY).ok()?.components();
    let Component::Normal(name) = parts.next()? else { return None; };
    if parts.next().is_some() { return None; }
    name.to_str()
}

fn staged_for(name: &str, target: &str, guid: &str) -> bool {
    let Some(stem) = name.strip_suffix(".crdownload") else { return false; };
    if stem == target { return true; }
    let Some(stem) = stem.strip_prefix('.') else { return false; };
    stem == guid || stem.split_once('.').is_some_and(|(owner, generation)| owner == guid && valid_guid(generation))
}

fn retained_validator(checkpoint: &profile_downloads::Checkpoint) -> Option<Vec<u8>> {
    let tag = checkpoint.etag.as_bytes();
    if tag.len() >= 2 && tag.first() == Some(&b'"') && tag.last() == Some(&b'"')
        && tag[1..tag.len() - 1].iter().all(|byte| matches!(byte, 0x21 | 0x23..=0x7e | 0x80..=0xff)) {
        return Some(tag.to_vec());
    }
    let modified = checkpoint.last_modified.as_bytes();
    (http1::http_util::is_valid_header_value(modified) && http_cache::headers::parse_http_date(modified).is_some()).then(|| modified.to_vec())
}
