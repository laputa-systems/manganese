use data_url::{DataUrl, forgiving_base64::DecodeError};
use web_protocol::{Destination, FetchFailure, MAX_HTML, MAX_RESOURCE};

fn decode(url: &DataUrl<'_>, limit: usize) -> Result<Vec<u8>, FetchFailure> {
    if url.mime_type().get_parameter("charset").is_some_and(|v| !v.eq_ignore_ascii_case("utf-8")) {
        return Err(FetchFailure::Unsupported);
    }
    let mut bytes = Vec::new();
    url.decode(|chunk| {
        if chunk.len() > limit - bytes.len() { return Err(FetchFailure::Limit); }
        bytes.extend_from_slice(chunk);
        Ok(())
    }).map_err(|error| match error {
        DecodeError::WriteError(reason) => reason,
        DecodeError::InvalidBase64(_) => FetchFailure::Resource,
    })?;
    Ok(bytes)
}

pub fn document(url: &str) -> Result<Vec<u8>, &'static str> {
    if url.split('#').next() == Some(crate::cli::BLANK) { return Ok(Vec::new()); }
    if !url.starts_with("data:") { return Err("net::ERR_UNKNOWN_URL_SCHEME"); }
    let data = DataUrl::process(url).map_err(|_| "net::ERR_INVALID_URL")?;
    if !data.mime_type().matches("text", "html") { return Err("Unsupported document type"); }
    decode(&data, MAX_HTML).map_err(|_| "Invalid, unsupported or oversized data URL")
}

pub fn load(reference: &str, destination: Destination) -> Result<Vec<u8>, FetchFailure> {
    let data = DataUrl::process(reference).map_err(|_| FetchFailure::Unsupported)?;
    let mime = data.mime_type();
    let allowed = match destination {
        Destination::Style => mime.matches("text", "css"),
        Destination::ClassicScript => mime.matches("text", "javascript") || mime.matches("application", "javascript"),
    };
    if !allowed { return Err(FetchFailure::Unsupported); }
    decode(&data, MAX_RESOURCE)
}
