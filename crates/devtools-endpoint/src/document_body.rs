use std::sync::Arc;

use base64::Engine as _;

const DEFAULT_RESOURCE_LIMIT: usize = 20_000_000;
const DEFAULT_TOTAL_LIMIT: usize = 200_000_000;
pub(crate) const UNKNOWN: &str = "No resource with given identifier found";
const EVICTED: &str = "Request content was evicted from inspector cache";

pub(crate) struct NetworkSession {
    limit: usize,
    loading: Option<String>,
    completed: Option<(String, CapturedBody)>,
}

enum CapturedBody { Available(Arc<Body>), Evicted }

impl NetworkSession {
    pub(crate) fn new(resource: Option<i32>, total: Option<i32>) -> Self {
        Self { limit: buffer_limit(resource, total), loading: None, completed: None }
    }

    pub(crate) fn start(&mut self, id: &str) {
        self.loading = Some(id.to_owned());
    }

    pub(crate) fn configure(&mut self, resource: Option<i32>, total: Option<i32>) {
        self.limit = buffer_limit(resource, total);
        if let Some((_, retained)) = &mut self.completed && matches!(retained, CapturedBody::Available(body) if body.storage_size() > self.limit) {
            *retained = CapturedBody::Evicted;
        }
    }

    pub(crate) fn commit(&mut self, request: &str) {
        if self.loading.as_deref() == Some(request) { self.completed = None; }
    }

    pub(crate) fn finish(&mut self, id: &str, bytes: &[u8], make_body: impl FnOnce() -> Arc<Body>) {
        if self.loading.as_deref() != Some(id) { return; }
        let id = self.loading.take().expect("the request matches the observed load");
        let body = (bytes.len() <= self.limit).then(make_body).filter(|body| body.storage_size() <= self.limit);
        self.completed = Some((id, body.map_or(CapturedBody::Evicted, CapturedBody::Available)));
    }

    pub(crate) fn get(&self, id: &str) -> Result<Arc<Body>, &'static str> {
        if self.loading.as_deref() == Some(id) { return Err("No data found for resource with given identifier"); }
        match &self.completed.as_ref().filter(|(request, _)| request == id).ok_or(UNKNOWN)?.1 {
            CapturedBody::Available(body) => Ok(Arc::clone(body)),
            CapturedBody::Evicted => Err(EVICTED),
        }
    }
}

fn buffer_limit(resource: Option<i32>, total: Option<i32>) -> usize {
    resource.map_or(DEFAULT_RESOURCE_LIMIT, |size| size as usize).min(total.map_or(DEFAULT_TOTAL_LIMIT, |size| size as usize))
}

pub(crate) enum Body {
    Text(String),
    Binary(Vec<u8>),
}

impl Body {
    pub(crate) fn new(content_type: &[u8], bytes: &[u8]) -> Self {
        let mut fields = content_type.split(|ch| *ch == b';');
        let mime = fields.next().unwrap_or_default().trim_ascii().to_ascii_lowercase();
        if bytes.is_empty() { return Self::Text(String::new()); }
        let charset = fields.filter_map(|field| field.split_once(|ch| *ch == b'='))
            .find(|(name, _)| name.trim_ascii().eq_ignore_ascii_case(b"charset"))
            .map(|(_, value)| value.trim_ascii())
            .map(|value| value.strip_prefix(b"\"").and_then(|value| value.strip_suffix(b"\"")).unwrap_or(value));
        let encoding = if let Some(label) = charset.filter(|label| !label.is_empty()) {
            encoding_rs::Encoding::for_label(label).or(Some(encoding_rs::WINDOWS_1252))
        } else if mime == b"text/html" || mime.ends_with(b"+xml") || mime.ends_with(b"+json")
            || matches!(mime.as_slice(), b"application/xml" | b"text/xml" | b"text/xsl" | b"application/json" | b"text/json" | b"application/javascript" | b"text/javascript" | b"application/ecmascript" | b"text/ecmascript") {
            Some(encoding_rs::UTF_8)
        } else if mime.starts_with(b"text/") {
            Some(encoding_rs::WINDOWS_1252)
        } else { None };
        if let Some(encoding) = encoding {
            let (decoded, _, errors) = encoding.decode(bytes);
            if !errors { return Self::Text(decoded.into_owned()); }
        }
        Self::Binary(bytes.to_vec())
    }

    fn storage_size(&self) -> usize {
        match self {
            Self::Text(text) if text.is_ascii() => text.len(),
            Self::Text(text) if text.chars().all(|ch| u32::from(ch) <= 255) => text.chars().count(),
            Self::Text(text) => text.encode_utf16().count() * 2,
            Self::Binary(bytes) => bytes.len().div_ceil(3) * 4,
        }
    }

    pub(crate) fn result(&self) -> String {
        let mut out = String::from("{\"body\":");
        match self {
            Self::Text(value) => {
                crate::json::protocol_string(value, &mut out);
                out.push_str(",\"base64Encoded\":false}");
            }
            Self::Binary(value) => {
                out.push('"');
                base64::engine::general_purpose::STANDARD.encode_string(value, &mut out);
                out.push_str("\",\"base64Encoded\":true}");
            }
        }
        out
    }
}
