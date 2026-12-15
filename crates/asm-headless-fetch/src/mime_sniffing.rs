//! Chromium's `net/base/mime_sniffer.cc`, as its navigation loader applies it.

use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::pin::Pin;

use smol::channel::{Receiver, Sender};

use crate::content_decoding::{self, Coding};

/// `net::kMaxBytesToSniff`.
pub(crate) const SNIFF_LIMIT: usize = 1024;
const HELD_LIMIT: usize = 1 << 20;
const MARKUP_LIMIT: usize = 512;
const XML_LIMIT: usize = 300;
const MAGIC_LIMIT: usize = 42;
const OFFICE_MAGIC_LIMIT: usize = 8;

const OCTET_STREAM: &str = "application/octet-stream";
const PLAIN_TEXT: &str = "text/plain";

type Magic = (&'static str, &'static [u8]);

/// A `.` in a pattern matches any byte.
const MAGIC_NUMBERS: &[Magic] = &[
    ("application/pdf", b"%PDF-"),
    ("application/postscript", b"%!PS-Adobe-"),
    ("image/gif", b"GIF87a"),
    ("image/gif", b"GIF89a"),
    ("image/png", b"\x89PNG\r\n\x1a\n"),
    ("image/jpeg", b"\xff\xd8\xff"),
    ("image/bmp", b"BM"),
    (PLAIN_TEXT, b"#!"),
    (PLAIN_TEXT, b"%!"),
    (PLAIN_TEXT, b"From"),
    (PLAIN_TEXT, b">From"),
    ("application/x-gzip", b"\x1f\x8b\x08"),
    ("audio/x-pn-realaudio", b"\x2eRMF"),
    ("video/x-ms-asf", b"\x30\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9\x00\xaa\x00\x62\xce\x6c"),
    ("image/tiff", b"I I"),
    ("image/tiff", b"II*"),
    ("image/tiff", b"MM\x00*"),
    ("audio/mpeg", b"ID3"),
    ("image/webp", b"RIFF....WEBPVP"),
    ("video/webm", b"\x1a\x45\xdf\xa3"),
    ("application/zip", b"PK\x03\x04"),
    ("application/x-rar-compressed", b"Rar!\x1a\x07\x00"),
    ("application/x-msmetafile", b"\xd7\xcd\xc6\x9a"),
    (OCTET_STREAM, b"MZ"),
];

/// Matched without regard to case, unlike the XML declaration.
const MARKUP_TAGS: &[&[u8]] = &[
    b"<!doctype html", b"<script", b"<html", b"<!--", b"<head", b"<iframe", b"<h1", b"<div", b"<font", b"<table", b"<a",
    b"<style", b"<title", b"<b", b"<body", b"<br", b"<p",
];

#[derive(Clone, Copy)]
enum OfficeContainer { Compound, Zip }

const OFFICE_MAGIC: [(OfficeContainer, &[u8]); 2] =
    [(OfficeContainer::Compound, b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1"), (OfficeContainer::Zip, b"PK\x03\x04")];

const OFFICE_EXTENSIONS: &[(&str, &str, &str)] = &[
    (".doc", "application/msword", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    (".xls", "application/vnd.ms-excel", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    (".ppt", "application/vnd.ms-powerpoint", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    (".docx", "application/msword", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    (".xlsx", "application/vnd.ms-excel", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    (".pptx", "application/vnd.ms-powerpoint", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
];

fn is_office_type(mime: &str) -> bool {
    matches!(mime, "application/msword" | "application/vnd.ms-excel" | "application/vnd.ms-powerpoint" |
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" |
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" |
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" |
        "application/vnd.ms-excel.sheet.macroenabled.12" | "application/vnd.ms-word.document.macroenabled.12" |
        "application/vnd.ms-powerpoint.presentation.macroenabled.12" | "application/mspowerpoint" |
        "application/msexcel" | "application/vnd.ms-word" | "application/vnd.ms-word.document.12" |
        "application/vnd.msword")
}

fn is_unknown_type(mime: &str) -> bool {
    matches!(mime, "" | "unknown/unknown" | "application/unknown" | "*/*") || !mime.contains('/')
}

/// The media type `HttpResponseHeaders::GetMimeType` reads from a normalized `Content-Type` value:
/// the last listed type that has a slash, lowercased and without parameters.
pub fn media_type(value: &[u8]) -> String {
    http1::http_util::quoted_values(value, b',').into_iter().rev().find_map(|(from, to)| {
        let item = &value[from..to];
        let start = item.iter().position(|byte| !matches!(byte, b' ' | b'\t')).unwrap_or(item.len());
        let end = item[start..].iter().position(|byte| matches!(byte, b' ' | b'\t' | b';' | b'(')).map_or(item.len(), |at| start + at);
        (item != b"*/*" && item[..end].contains(&b'/')).then(|| String::from_utf8_lossy(&item[start..end]).to_ascii_lowercase())
    }).unwrap_or_default()
}

pub(crate) fn declared_type(fields: &[(&[u8], &[u8])]) -> String {
    let values: Vec<&[u8]> = fields.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"content-type"))
        .map(|(_, value)| *value).collect();
    media_type(&values.join(b", ".as_slice()))
}

fn or_plain_text(mime: String) -> String {
    if mime.is_empty() { PLAIN_TEXT.into() } else { mime }
}

pub(crate) enum Sniffer {
    /// The bytes decide the type.
    Guessing { declared: String, path: String },
    /// The type is already known; only whether any byte arrives is still open.
    Fixed(String),
}

struct Verdict {
    mime: Option<&'static str>,
    decided: bool,
}

impl Sniffer {
    fn sniff(&self, content: &[u8]) -> Verdict {
        let declared = match self {
            Self::Guessing { declared, .. } => declared.as_str(),
            Self::Fixed(_) => return Verdict { mime: None, decided: !content.is_empty() },
        };
        let content = &content[..content.len().min(SNIFF_LIMIT)];
        let mut enough = true;
        if is_office_type(declared) {
            let decided = content.len() >= OFFICE_MAGIC_LIMIT;
            let invalid = decided && office_container(content).is_none();
            return Verdict { mime: invalid.then_some(OCTET_STREAM), decided };
        }
        let unknown = is_unknown_type(declared);
        if unknown && let Some(mime) = sniff_markup(truncate(content, MARKUP_LIMIT, &mut enough)) {
            return Verdict { mime: Some(mime), decided: true };
        }
        let mut mime = None;
        let plain = declared == PLAIN_TEXT;
        if unknown || plain {
            let marked = [b"\xfe\xff".as_slice(), b"\xff\xfe", b"\xef\xbb\xbf"].iter().any(|mark| content.starts_with(mark));
            let binary = !marked && content.iter().any(|&byte| byte < 0x20 && !matches!(byte, b'\t' | b'\n' | b'\r' | 0x0c | 0x1b));
            mime = Some(if binary { OCTET_STREAM } else { PLAIN_TEXT });
            if !binary {
                if !marked { enough &= content.len() == SNIFF_LIMIT; }
                if plain { return Verdict { mime, decided: enough }; }
            }
        }
        if matches!(declared, "text/xml" | "application/xml") {
            let (feed, found_root) = sniff_xml(truncate(content, XML_LIMIT, &mut enough));
            return Verdict { mime: feed.or(mime), decided: found_root || enough };
        }
        if self.path().ends_with(".crx") {
            let start = truncate(content, MAGIC_LIMIT, &mut enough);
            if [b"Cr24\x02\0\0\0", b"Cr24\x03\0\0\0"].iter().any(|magic| start.starts_with(*magic)) {
                return Verdict { mime: Some("application/x-chrome-extension"), decided: true };
            }
        }
        if let Some(office) = self.sniff_office(truncate(content, OFFICE_MAGIC_LIMIT, &mut enough)) {
            return Verdict { mime: Some(office), decided: true };
        }
        if declared == OCTET_STREAM {
            return Verdict { mime, decided: enough };
        }
        match find_magic(truncate(content, MAGIC_LIMIT, &mut enough), MAGIC_NUMBERS) {
            Some(found) => Verdict { mime: Some(found), decided: true },
            None => Verdict { mime, decided: enough },
        }
    }

    fn path(&self) -> &str {
        match self {
            Self::Guessing { path, .. } => path,
            Self::Fixed(_) => "",
        }
    }

    fn sniff_office(&self, content: &[u8]) -> Option<&'static str> {
        let container = office_container(content)?;
        let path = self.path().as_bytes();
        let (_, compound, zip) = OFFICE_EXTENSIONS.iter().find(|(extension, ..)| path.len() >= extension.len()
            && path[path.len() - extension.len()..].eq_ignore_ascii_case(extension.as_bytes()))?;
        Some(match container { OfficeContainer::Compound => compound, OfficeContainer::Zip => zip })
    }

    fn resolve(&self, verdict: Option<&Verdict>) -> String {
        let (Self::Guessing { declared, .. } | Self::Fixed(declared)) = self;
        verdict.and_then(|verdict| verdict.mime).map_or_else(|| declared.clone(), str::to_owned)
    }
}

fn truncate<'a>(content: &'a [u8], limit: usize, enough: &mut bool) -> &'a [u8] {
    *enough &= content.len() >= limit;
    &content[..content.len().min(limit)]
}

fn find_magic(content: &[u8], table: &[Magic]) -> Option<&'static str> {
    table.iter().find(|(_, magic)| content.len() >= magic.len()
        && magic.iter().zip(content).all(|(&expected, &byte)| expected == b'.' || expected == byte)).map(|(mime, _)| *mime)
}

fn office_container(content: &[u8]) -> Option<OfficeContainer> {
    OFFICE_MAGIC.iter().find(|(_, magic)| content.starts_with(magic)).map(|(container, _)| *container)
}

fn starts_ignoring_case(content: &[u8], prefix: &[u8]) -> bool {
    content.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

fn sniff_markup(content: &[u8]) -> Option<&'static str> {
    let start = content.iter().position(|byte| !matches!(byte, b' ' | b'\t'..=b'\r')).unwrap_or(content.len());
    let markup = &content[start..];
    if markup.starts_with(b"<?xml") { return Some("text/xml"); }
    MARKUP_TAGS.iter().any(|tag| starts_ignoring_case(markup, tag)).then_some("text/html")
}

fn sniff_xml(content: &[u8]) -> (Option<&'static str>, bool) {
    let mut at = 0;
    for _ in 0..5 {
        if at >= content.len() { break; }
        let Some(offset) = content[at..].iter().position(|&byte| byte == b'<') else { return (None, false); };
        at += offset;
        let tag = &content[at..];
        if starts_ignoring_case(tag, b"<?xml") || starts_ignoring_case(tag, b"<!doctype") {
            at += 1;
            continue;
        }
        let feed = if starts_ignoring_case(tag, b"<feed") { Some("application/atom+xml") }
            else if starts_ignoring_case(tag, b"<rss") { Some("application/rss+xml") }
            else { None };
        return (feed, true);
    }
    (None, at < content.len())
}

pub(crate) enum TypePlan {
    Declared(String),
    Sniffed(Sniffer, Vec<Coding>),
}

impl TypePlan {
    pub(crate) fn navigation(target: &str, status: i32, fields: &[(&[u8], &[u8])]) -> Self {
        let declared = declared_type(fields);
        let redirect = http1::redirect::is_redirect_status(status)
            && fields.iter().any(|(name, value)| name.eq_ignore_ascii_case(b"location") && !value.is_empty());
        if redirect || status == 304 { return Self::Declared(declared); }
        // An empty error response produces no document, so its head waits for the first byte.
        let error = (400..600).contains(&status);
        let nosniff = fields.iter().find(|(name, _)| name.eq_ignore_ascii_case(b"x-content-type-options"))
            .and_then(|(_, value)| value.split(|&byte| byte == b',').next())
            .is_some_and(|token| token.trim_ascii().eq_ignore_ascii_case(b"nosniff"));
        let sniffable = is_unknown_type(&declared) || is_office_type(&declared)
            || matches!(declared.as_str(), PLAIN_TEXT | OCTET_STREAM | "text/xml" | "application/xml");
        let sniffer = if !nosniff && sniffable {
            let path = target.split(['?', '#']).next().unwrap_or_default().to_owned();
            Sniffer::Guessing { declared, path }
        } else if error {
            Sniffer::Fixed(or_plain_text(declared))
        } else {
            return Self::Declared(or_plain_text(declared));
        };
        Self::Sniffed(sniffer, content_decoding::codings(fields))
    }

    pub(crate) fn without_body(fields: &[(&[u8], &[u8])]) -> Self {
        Self::Declared(or_plain_text(declared_type(fields)))
    }

    pub(crate) fn of_body(self, body: &[u8]) -> String {
        match self {
            Self::Declared(mime) => mime,
            Self::Sniffed(sniffer, _) => sniffer.resolve(Some(&sniffer.sniff(body))),
        }
    }
}

struct Sample<'a> {
    sniffer: &'a Sniffer,
    bytes: Vec<u8>,
    verdict: Option<Verdict>,
}

impl Sample<'_> {
    fn extend(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(&bytes[..bytes.len().min(SNIFF_LIMIT - self.bytes.len())]);
        self.verdict = Some(self.sniffer.sniff(&self.bytes));
    }

    fn decided(&self) -> bool {
        self.bytes.len() == SNIFF_LIMIT || self.verdict.as_ref().is_some_and(|verdict| verdict.decided)
    }
}

enum Decoding {
    AwaitsInput,
    /// The decoder consumed the whole stream without error.
    Complete,
    /// The sample is decided, or the stream cannot be decoded.
    Stopped,
}

async fn decode_available(mut decode: Pin<&mut impl Future<Output = io::Result<()>>>, input: &Sender<Vec<u8>>, output: &Receiver<Vec<u8>>,
    layers: usize, sample: &mut Sample<'_>) -> Decoding {
    let mut idle = 0;
    while idle <= layers {
        let finished = smol::future::poll_once(decode.as_mut()).await;
        let mut produced = false;
        while !sample.decided() && let Ok(bytes) = output.try_recv() {
            sample.extend(&bytes);
            produced = true;
        }
        match finished {
            _ if sample.decided() => return Decoding::Stopped,
            Some(Ok(())) => return Decoding::Complete,
            Some(Err(_)) => return Decoding::Stopped,
            None => idle = if produced || !input.is_empty() { 0 } else { idle + 1 },
        }
    }
    Decoding::AwaitsInput
}

pub(crate) struct SniffedBody<Chunk, Error> {
    prefix: VecDeque<Result<Chunk, Error>>,
    ended: bool,
    pub(crate) mime: String,
    /// Whether the body was found to hold no decoded byte. Unread bodies are not known to be empty.
    pub(crate) empty: bool,
}

impl<Chunk: AsRef<[u8]>, Error> SniffedBody<Chunk, Error> {
    pub(crate) async fn read(plan: TypePlan, mut next: impl AsyncFnMut() -> Option<Result<Chunk, Error>>) -> Self {
        let mut body = Self { prefix: VecDeque::new(), ended: false, mime: String::new(), empty: false };
        let (sniffer, codings) = match plan {
            TypePlan::Declared(mime) => {
                body.mime = mime;
                return body;
            }
            TypePlan::Sniffed(sniffer, codings) => (sniffer, codings),
        };
        let (input, source) = smol::channel::unbounded();
        let (sink, output) = smol::channel::bounded(1);
        let mut decode = std::pin::pin!(content_decoding::decode_stream(&codings, source, sink));
        let mut held = 0;
        let mut sample = Sample { sniffer: &sniffer, bytes: Vec::with_capacity(SNIFF_LIMIT), verdict: None };
        while !sample.decided() {
            match next().await {
                Some(Ok(chunk)) => {
                    let mut decoding = Decoding::AwaitsInput;
                    if !chunk.as_ref().is_empty() {
                        held += chunk.as_ref().len();
                        input.try_send(chunk.as_ref().to_vec()).expect("the decoder holds an unbounded input");
                        decoding = decode_available(decode.as_mut(), &input, &output, codings.len(), &mut sample).await;
                    }
                    body.prefix.push_back(Ok(chunk));
                    if !sample.decided() && (!matches!(decoding, Decoding::AwaitsInput) || held >= HELD_LIMIT) {
                        body.empty = matches!(decoding, Decoding::Complete) && sample.bytes.is_empty();
                        sample.extend(&[]);
                        break;
                    }
                }
                end => {
                    body.ended = true;
                    body.prefix.extend(end);
                    input.close();
                    while !sample.decided()
                        && matches!(decode_available(decode.as_mut(), &input, &output, codings.len(), &mut sample).await, Decoding::AwaitsInput) {}
                    body.empty = sample.bytes.is_empty();
                    if !sample.decided() { sample.extend(&[]); }
                    break;
                }
            }
        }
        body.mime = sniffer.resolve(sample.verdict.as_ref());
        body
    }

    pub(crate) async fn next(&mut self, next: impl AsyncFnOnce() -> Option<Result<Chunk, Error>>) -> Option<Result<Chunk, Error>> {
        if let Some(chunk) = self.prefix.pop_front() { return Some(chunk); }
        if self.ended { return None; }
        next().await
    }

    pub(crate) fn held_bytes(&self) -> usize {
        self.prefix.iter().filter_map(|chunk| chunk.as_ref().ok()).map(|chunk| chunk.as_ref().len()).sum()
    }
}
