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
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => &["pptx"],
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
