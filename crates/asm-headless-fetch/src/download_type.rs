use std::collections::VecDeque;

pub(crate) const SNIFF_LIMIT: usize = 1024;

#[derive(Clone, Copy)]
pub(crate) enum SniffHint { Unknown, PlainText }

impl SniffHint {
    pub(crate) fn from_headers(mime: &str, headers: &[(&[u8], &[u8])]) -> Option<Self> {
        let nosniff = headers.iter().find(|(name, _)| name.eq_ignore_ascii_case(b"x-content-type-options"))
            .and_then(|(_, value)| value.split(|&byte| byte == b',').next())
            .is_some_and(|token| token.trim_ascii().eq_ignore_ascii_case(b"nosniff"));
        if nosniff || headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(b"content-encoding")) {
            return None;
        }
        match mime {
            "text/plain" => Some(Self::PlainText),
            "unknown/unknown" | "application/unknown" | "*/*" => Some(Self::Unknown),
            mime if !mime.contains('/') => Some(Self::Unknown),
            _ => None,
        }
    }

    pub(crate) fn detect(self, bytes: &[u8]) -> (&'static str, bool) {
        let unknown = matches!(self, Self::Unknown);
        if unknown {
            let markup = bytes[..bytes.len().min(512)].trim_ascii_start();
            if markup.starts_with(b"<?xml") { return ("text/xml", true); }
            if [b"<!doctype html".as_slice(), b"<html", b"<head", b"<script", b"<iframe", b"<h1", b"<div", b"<font",
                b"<table", b"<a", b"<style", b"<title", b"<b", b"<body", b"<br", b"<p", b"<!--"]
                .into_iter().any(|tag| markup.get(..tag.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(tag))) {
                return ("text/html", true);
            }
        }
        let bom = [b"\xef\xbb\xbf".as_slice(), b"\xfe\xff", b"\xff\xfe"].iter().any(|mark| bytes.starts_with(mark));
        let binary = !bom && bytes.iter().any(|byte| *byte < 32 && !matches!(*byte, b'\t' | b'\n' | b'\r' | 0x0c | 0x1b));
        if unknown || binary {
            for (signature, mime) in [
                (b"%PDF-".as_slice(), "application/pdf"), (b"%!PS-Adobe-", "application/postscript"),
                (b"\x89PNG\r\n\x1a\n", "image/png"), (b"GIF87a", "image/gif"), (b"GIF89a", "image/gif"),
                (b"\xff\xd8\xff", "image/jpeg"), (b"PK\x03\x04", "application/zip"),
                (b"\x1f\x8b\x08", "application/x-gzip"),
            ] {
                if bytes.starts_with(signature) { return (mime, true); }
            }
        }
        (if binary { "application/octet-stream" } else { "text/plain" }, false)
    }
}

pub(crate) struct SniffedBody<Chunk, Error> {
    prefix: VecDeque<Result<Chunk, Error>>,
    ended: bool,
    pub(crate) mime: Option<&'static str>,
}

impl<Chunk: AsRef<[u8]>, Error> SniffedBody<Chunk, Error> {
    pub(crate) async fn read(hint: Option<SniffHint>, mut next: impl AsyncFnMut() -> Option<Result<Chunk, Error>>) -> Self {
        let mut body = Self { prefix: VecDeque::new(), ended: false, mime: None };
        if let Some(hint) = hint {
            let mut sample = Vec::with_capacity(SNIFF_LIMIT);
            loop {
                match next().await {
                    Some(Ok(chunk)) if !chunk.as_ref().is_empty() => {
                        let bytes = chunk.as_ref();
                        sample.extend_from_slice(&bytes[..bytes.len().min(SNIFF_LIMIT - sample.len())]);
                        body.prefix.push_back(Ok(chunk));
                        let (mime, matched) = hint.detect(&sample);
                        if matched || sample.len() == SNIFF_LIMIT {
                            body.mime = Some(mime);
                            break;
                        }
                    }
                    Some(Ok(_)) => (),
                    end => {
                        body.ended = true;
                        body.prefix.extend(end);
                        body.mime = Some(hint.detect(&sample).0);
                        break;
                    }
                }
            }
        }
        body
    }

    pub(crate) async fn next(&mut self, next: impl AsyncFnOnce() -> Option<Result<Chunk, Error>>) -> Option<Result<Chunk, Error>> {
        if let Some(chunk) = self.prefix.pop_front() { return Some(chunk); }
        if self.ended { return None; }
        next().await
    }
}

pub(crate) fn requires_download(mime: &str) -> bool {
    if mime.starts_with("text/") {
        return matches!(mime, "text/calendar" | "text/x-calendar" | "text/x-vcalendar" | "text/vcalendar" |
            "text/vcard" | "text/x-vcard" | "text/directory" | "text/ldif" | "text/qif" | "text/x-qif" |
            "text/x-csv" | "text/x-vcf" | "text/rtf" | "text/comma-separated-values" | "text/csv" |
            "text/tab-separated-values" | "text/tsv" | "text/ofx" | "text/vnd.sun.j2me.app-descriptor" |
            "text/x-ms-iqy" | "text/x-ms-odc" | "text/x-ms-rqy" | "text/x-ms-contact");
    }
    if mime.starts_with("application/") && mime.ends_with("+json") { return false; }
    !matches!(mime, "" | "*/*" | "unknown/unknown" | "application/unknown" |
        "application/xml" | "application/atom+xml" | "application/rss+xml" | "application/xhtml+xml" |
        "application/json" | "multipart/x-mixed-replace" | "application/ecmascript" | "application/javascript" |
        "application/x-ecmascript" | "application/x-javascript" | "image/svg+xml" | "image/jpeg" |
        "image/pjpeg" | "image/jpg" | "image/webp" | "image/png" | "image/apng" | "image/gif" | "image/bmp" |
        "image/vnd.microsoft.icon" | "image/x-icon" | "image/x-xbitmap" | "image/x-png" | "image/avif" | "image/jxl" |
        "audio/wav" | "audio/x-wav" | "audio/webm" | "video/webm" | "audio/ogg" | "video/ogg" | "application/ogg" |
        "audio/flac" | "audio/mpeg" | "audio/mp3" | "audio/x-mp3" | "audio/mp4" | "video/mp4" |
        "audio/matroska" | "video/matroska" | "audio/x-matroska" | "video/x-matroska" | "audio/aac" |
        "audio/x-m4a" | "video/x-m4v" | "video/3gpp" | "application/x-mpegurl" | "application/vnd.apple.mpegurl" |
        "audio/mpegurl" | "audio/x-mpegurl")
}

pub(crate) fn extensions(mime: &str) -> &'static [&'static str] {
    match mime {
        "application/epub+zip" => &["epub"],
        "application/font-woff" => &["woff"],
        "application/gzip" => &["gz", "tgz"],
        "application/javascript" => &["js"],
        "application/json" => &["json"],
        "application/msword" => &["doc", "dot"],
        "application/pdf" => &["pdf"],
        "application/pkcs7-mime" => &["p7m", "p7c", "p7z"],
        "application/pkcs7-signature" => &["p7s"],
        "application/postscript" => &["ps", "eps", "ai"],
        "application/rdf+xml" => &["rdf"],
        "application/rss+xml" => &["rss"],
        "application/rtf" => &["rtf"],
        "application/vnd.android.package-archive" => &["apk"],
        "application/vnd.mozilla.xul+xml" => &["xul"],
        "application/vnd.ms-excel" => &["xls"],
        "application/vnd.ms-powerpoint" => &["ppt"],
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => &["xlsx"],
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => &["docx"],
        "application/wasm" => &["wasm"],
        "application/x-chrome-extension" => &["crx"],
        "application/x-gzip" => &["gz", "tgz"],
        "application/x-mpegurl" => &["m3u8"],
        "application/x-shockwave-flash" => &["swf", "swl"],
        "application/x-tar" => &["tar"],
        "application/x-x509-ca-cert" => &["cer", "crt"],
        "application/xhtml+xml" => &["xhtml", "xht", "xhtm"],
        "application/zip" => &["zip"],
        "audio/flac" => &["flac"],
        "audio/matroska" => &["mka"],
        "audio/mp3" => &["mp3"],
        "audio/mpeg" => &["mp3"],
        "audio/ogg" => &["ogg", "oga", "opus"],
        "audio/wav" => &["wav"],
        "audio/webm" => &["webm", "weba"],
        "audio/x-m4a" => &["m4a"],
        "image/apng" => &["png", "apng"],
        "image/avif" => &["avif"],
        "image/bmp" => &["bmp"],
        "image/gif" => &["gif"],
        "image/jpeg" => &["jpeg", "jpg", "jpe", "jfif", "pjpeg", "pjp"],
        "image/jxl" => &["jxl"],
        "image/png" => &["png"],
        "image/svg+xml" => &["svg", "svgz"],
        "image/tiff" => &["tiff", "tif"],
        "image/vnd.microsoft.icon" => &["ico"],
        "image/webp" => &["webp"],
        "image/x-icon" => &["ico"],
        "image/x-png" => &["png"],
        "image/x-xbitmap" => &["xbm"],
        "message/rfc822" => &["eml"],
        "multipart/related" => &["mht", "mhtml"],
        "text/calendar" => &["ics"],
        "text/css" => &["css"],
        "text/csv" => &["csv"],
        "text/html" => &["html", "htm", "shtml", "shtm", "ehtml"],
        "text/javascript" => &["js", "mjs"],
        "text/markdown" => &["md"],
        "text/plain" => &["txt", "text"],
        "text/vtt" => &["vtt"],
        "text/x-sh" => &["sh"],
        "text/xml" => &["xml", "xsl", "xbl", "xslt"],
        "video/matroska" => &["mkv"],
        "video/mp4" => &["mp4", "m4v"],
        "video/mpeg" => &["mpeg", "mpg", "mpe"],
        "video/ogg" => &["ogv", "ogm"],
        "video/webm" => &["webm"],
        _ => &[],
    }
}
