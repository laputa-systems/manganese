use std::io;

use http1::request_url::RequestUrl;
use net_policy::site::{Origin, SchemefulSite, default_port};

use super::context::NetworkContextHeaders;
use super::document_request::CREATE_LOADER_AND_START;
use super::protocol;
use crate::network_role::mojo::{array, field, notification, object, string};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::network_role) enum DocumentKind { Navigation, DownloadResume }

fn url(bytes: &mut Vec<u8>, pointer: usize, value: &str) {
    let address = object(bytes, pointer, 16);
    string(bytes, address + 8, value.as_bytes());
}

fn origin(bytes: &mut Vec<u8>, pointer: usize, scheme: &str, host: &str, port: u16) {
    let address = object(bytes, pointer, 40);
    string(bytes, address + 8, scheme.as_bytes());
    string(bytes, address + 16, host.as_bytes());
    field(bytes, address + 24, u64::from(port));
}

fn site_for_cookies(bytes: &mut Vec<u8>, pointer: usize, site: &SchemefulSite) {
    let cookies = object(bytes, pointer, 24);
    bytes[cookies + 16] = 1;
    let schemeful_site = object(bytes, cookies + 8, 16);
    origin(bytes, schemeful_site + 8, site.scheme(), site.host(), default_port(site.scheme()));
}

pub(super) fn headers(bytes: &mut Vec<u8>, pointer: usize, fields: &[(Vec<u8>, Vec<u8>)]) {
    let address = object(bytes, pointer, 16);
    let entries = array(bytes, address + 8, fields.len(), 8);
    for (index, (name, value)) in fields.iter().enumerate() {
        let pair = object(bytes, entries + index * 8, 24);
        string(bytes, pair + 8, name);
        let wrapper = object(bytes, pair + 16, 16);
        string(bytes, wrapper + 8, value);
    }
}

impl NetworkContextHeaders {
    /// Encodes a browser-initiated top-level GET. Attach the URLLoader receiver followed by the
    /// URLLoaderClient remote to the factory parcel.
    ///
    /// # Errors
    /// Rejects invalid context headers, noncanonical HTTP(S) targets and oversized messages.
    pub fn document_get_message(&self, request_id: i32, target: &str) -> io::Result<Vec<u8>> {
        let url = RequestUrl::parse(target).map_err(|_| protocol("invalid HTTP request URL"))?;
        self.document_get_with_fields(request_id, target, &crate::navigation_caller_headers(&url, self.user_agent.as_bytes()), crate::UserActivation::Active)
    }

    pub(in crate::network_role) fn document_get_with_fields(&self, request_id: i32, target: &str, fields: &[(Vec<u8>, Vec<u8>)],
        activation: crate::UserActivation) -> io::Result<Vec<u8>> {
        self.document_get_with_options(request_id, target, fields, activation, None, http1::request::CacheLoad::Normal)
    }

    pub(crate) fn document_get_with_options(&self, request_id: i32, target: &str, fields: &[(Vec<u8>, Vec<u8>)],
        activation: crate::UserActivation, referrer: Option<&str>, cache_load: http1::request::CacheLoad) -> io::Result<Vec<u8>> {
        self.document_get_encoded(request_id, target, fields, activation, referrer, cache_load, DocumentKind::Navigation)
    }

    pub(crate) fn download_resume(&self, target: &str, fields: &[(Vec<u8>, Vec<u8>)], referrer: Option<&str>) -> io::Result<Vec<u8>> {
        self.document_get_encoded(0, target, fields, crate::UserActivation::Inactive, referrer, http1::request::CacheLoad::Normal, DocumentKind::DownloadResume)
    }

    fn document_get_encoded(&self, request_id: i32, target: &str, fields: &[(Vec<u8>, Vec<u8>)],
        activation: crate::UserActivation, referrer: Option<&str>, cache_load: http1::request::CacheLoad, kind: DocumentKind) -> io::Result<Vec<u8>> {
        let resume = kind == DocumentKind::DownloadResume;
        if target.len().saturating_mul(2).saturating_add(self.user_agent.len()) > services::MAX_FRAME_SIZE {
            return Err(protocol("document request exceeds channel capacity"));
        }
        let header_bytes = fields.iter().try_fold(0usize, |size, (name, value)| {
            size.checked_add(name.len())?.checked_add(value.len())?.checked_add(64)
        });
        if header_bytes.is_none_or(|size| size > services::MAX_FRAME_SIZE) {
            return Err(protocol("document headers exceed channel capacity"));
        }
        self.validate()?;
        if !crate::canonical_http_target(target) && !crate::https::canonical_https_target(target) {
            return Err(protocol("invalid document target"));
        }
        let parsed = url::Url::parse(target).map_err(|_| protocol("invalid document target"))?;
        if parsed.as_str() != target || parsed.fragment().is_some() {
            return Err(protocol("expected a canonical document request URL without fragment"));
        }
        if let Some(referrer) = referrer {
            if referrer.len() > services::MAX_FRAME_SIZE { return Err(protocol("document referrer exceeds channel capacity")); }
            let parsed = url::Url::parse(referrer).map_err(|_| protocol("invalid document referrer"))?;
            if !matches!(parsed.scheme(), "http" | "https") || parsed.as_str() != referrer || parsed.fragment().is_some() {
                return Err(protocol("invalid document referrer"));
            }
        }
        let principal = Origin::of(&parsed);
        let site = SchemefulSite::of(&principal).ok_or_else(|| protocol("invalid document site"))?;
        let Origin::Tuple { scheme, host, port } = principal else { return Err(protocol("invalid document origin")); };
        let variable_bytes = target.len() * 2 + self.user_agent.len() + 2 * host.len() + 2 * site.host().len();
        if variable_bytes > services::MAX_FRAME_SIZE { return Err(protocol("document request exceeds channel capacity")); }
        // The resume form follows Chromium's download::CreateResourceRequest and
        // ResourceDownloader::Start; the navigation form follows the captured factory call.
        let mut bytes = notification(CREATE_LOADER_AND_START, 104);
        field(&mut bytes, 56, 48);
        bytes[68..72].copy_from_slice(&request_id.to_le_bytes());
        field(&mut bytes, 72, if resume { 1 | 2 } else { 1 | 2 | 8 });
        field(&mut bytes, 88, 1);
        let r = object(&mut bytes, 80, 304);
        string(&mut bytes, r + 8, b"GET");
        url(&mut bytes, r + 16, target);
        site_for_cookies(&mut bytes, r + 24, &site);
        field(&mut bytes, r + 32, if resume { 0x0003_0008_0203 } else { 0x0001_000a_0243 });
        let chain = array(&mut bytes, r + 48, usize::from(!resume), 8);
        if !resume { url(&mut bytes, chain, target); }
        url(&mut bytes, r + 64, referrer.unwrap_or(""));
        headers(&mut bytes, r + 72, fields);
        headers(&mut bytes, r + 80, &[]);
        let cache_flags = match cache_load {
            http1::request::CacheLoad::Normal => 0,
            http1::request::CacheLoad::ValidateCache => 1,
            http1::request::CacheLoad::BypassCache => 2,
        };
        field(&mut bytes, r + 88, if resume { 0x10 } else { 0x8100 | cache_flags });
        field(&mut bytes, r + 96, if resume { 1 } else { 5 });
        field(&mut bytes, r + 104, 4 | (2 << 32));
        if !resume { field(&mut bytes, r + 112, 2 | (3 << 32)); }
        string(&mut bytes, r + 120, b"");
        array(&mut bytes, r + 128, 0, 8);
        if !resume { field(&mut bytes, r + 144, 0x0800_0001); }
        field(&mut bytes, r + 200, 3 << 32);
        let trusted = object(&mut bytes, r + 208, 104);
        bytes[trusted + 16] = u8::from(activation == crate::UserActivation::Active) << 1;
        bytes[trusted + 20..trusted + 24].fill(0xff);
        for remote in [32, 40, 48, 56, 64, 80, 88] {
            field(&mut bytes, trusted + remote, u64::from(u32::MAX));
        }
        let isolation = object(&mut bytes, trusted + 8, 56);
        for offset in [16, 24] { origin(&mut bytes, isolation + offset, &scheme, &host, port); }
        site_for_cookies(&mut bytes, isolation + 40, &site);
        field(&mut bytes, isolation + 48, 1);
        object(&mut bytes, r + 280, 8);
        let annotation = object(&mut bytes, 96, 16);
        field(&mut bytes, annotation + 8, if resume { 0x021b_de16 } else { 0x03c3_ec56 });
        if bytes.len() > services::MAX_FRAME_SIZE { return Err(protocol("document request exceeds channel capacity")); }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_role::mojo::{wide, word};
    use super::super::document_request::document_get_http_fields;
    use services::parcel::{HEADER_BYTES, RouterTable};

    fn pointed(bytes: &[u8], pointer: usize) -> usize { pointer + wide(bytes, pointer) as usize }

    fn value(bytes: &[u8], pointer: usize) -> &str {
        let start = pointed(bytes, pointer);
        std::str::from_utf8(&bytes[start + 8..start + 8 + word(bytes, start + 4) as usize]).unwrap()
    }

    #[test]
    fn document_start_encodes_the_native_navigation_and_first_party_context() {
        let frame = include_bytes!("../../../../services/tests/data/hydrogen-document-start.bin");
        let (parcel, _) = RouterTable::from_header(frame[..HEADER_BYTES].try_into().unwrap()).unwrap();
        let frozen = &frame[HEADER_BYTES..HEADER_BYTES + parcel.payload_len];
        let r = 104;
        let target = value(frozen, pointed(frozen, r + 16) + 8);
        let wire = include_str!("../../../../services/tests/data/hydrogen-document-get.http");
        let context = NetworkContextHeaders {
            user_agent: wire.lines().find_map(|line| line.strip_prefix("User-Agent: ")).unwrap().to_owned(),
            ..NetworkContextHeaders::default()
        };
        let candidate = context.document_get_message(-4, target).unwrap();
        assert_eq!(word(&candidate, 64), 0);
        assert_eq!(word(&candidate, 68), (-4i32) as u32);
        assert_eq!(wide(&candidate, 88), 1);
        assert_eq!(wide(&candidate, 72), wide(frozen, 72) & !16);
        assert_eq!(&candidate[r..r + 168], &frozen[r..r + 168]);
        assert_eq!(&candidate[r + 304..pointed(&candidate, r + 208)], &frozen[r + 304..pointed(frozen, r + 168)]);
        let isolation = |bytes: &[u8]| pointed(bytes, pointed(bytes, r + 208) + 8);
        let trusted = pointed(&candidate, r + 208);
        assert_eq!(word(&candidate, trusted + 16), 2);
        assert_eq!(word(&candidate, trusted + 20), u32::MAX);
        for offset in [32, 40, 48, 56, 64, 80, 88] {
            assert_eq!(wide(&candidate, trusted + offset), u64::from(u32::MAX));
        }
        let start = isolation(&candidate);
        assert_eq!(&candidate[start..], &frozen[isolation(frozen)..]);
        let request = document_get_http_fields(&candidate, &context).unwrap();
        assert_eq!(http1::request::build(&request).unwrap().head, wire.as_bytes());

        let candidate = context.document_get_message(-5, "https://sub.example.com:8443/path").unwrap();
        let iso = isolation(&candidate);
        for pointer in [iso + 16, iso + 24] {
            let origin = pointed(&candidate, pointer);
            assert_eq!(value(&candidate, origin + 8), "https");
            assert_eq!(value(&candidate, origin + 16), "sub.example.com");
            assert_eq!(word(&candidate, origin + 24), 8443);
        }
        for pointer in [r + 24, iso + 40] {
            let cookies = pointed(&candidate, pointer);
            let origin = pointed(&candidate, pointed(&candidate, cookies + 8) + 8);
            assert_eq!(value(&candidate, origin + 16), "example.com");
            assert_eq!(word(&candidate, origin + 24), 443);
        }
    }
}
