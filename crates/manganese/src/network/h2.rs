use std::io;

use h2_client::RequestPriority;
use http1::http_util::{is_valid_header_name, is_valid_header_value, trim_lws};
use http1::redirect::is_redirect_status;
use http1::request::RequestInfo;
use http1::response_headers::HttpResponseHeaders;

use super::{Kind, wire};

fn request(info: &RequestInfo, kind: Kind) -> io::Result<(http::Request<()>, RequestPriority)> {
    let uri = format!("https://{}{}", info.url.host_and_optional_port(), info.url.path_for_request());
    let mut builder = http::Request::builder().version(http::Version::HTTP_2).method(info.method.as_slice()).uri(uri);
    let prepared = http1::request::build(info).map_err(|_| io::ErrorKind::InvalidInput)?;
    for (name, value) in prepared.headers.into_fields() {
        if name.eq_ignore_ascii_case(b"Host") || name.eq_ignore_ascii_case(b"Connection") { continue; }
        builder = builder.header(name.as_slice(), value.as_slice());
    }
    let (urgency, priority) = match kind {
        Kind::Document | Kind::Style => ("u=0, i", RequestPriority::Highest),
        Kind::Script | Kind::Xhr => ("u=1, i", RequestPriority::Medium),
    };
    let request = builder.header("priority", urgency).body(())
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    Ok((request, priority))
}

pub(super) fn validate(head: &HttpResponseHeaders, encoded_len: usize) -> io::Result<()> {
    let redirect = is_redirect_status(head.response_code());
    if matches!(head.response_code(), 204 | 205 | 304) && encoded_len != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    for (name, value) in head.header_lines() {
        if name.iter().any(u8::is_ascii_uppercase)
            || matches!(name, b"connection" | b"keep-alive" | b"proxy-connection" | b"transfer-encoding" | b"upgrade") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if name == b"content-length" {
            if !value.iter().all(u8::is_ascii_digit) { return Err(io::ErrorKind::InvalidData.into()); }
            let length = str::from_utf8(value).ok().and_then(|value| value.parse::<u64>().ok())
                .ok_or(io::ErrorKind::InvalidData)?;
            if !redirect && head.response_code() != 304 && length != encoded_len as u64 { return Err(io::ErrorKind::InvalidData.into()); }
        }
    }
    Ok(())
}

fn headers(status: u16, fields: &http::HeaderMap) -> io::Result<HttpResponseHeaders> {
    if !(200..=599).contains(&status) { return Err(io::ErrorKind::InvalidData.into()); }
    let mut bytes = format!("HTTP/2.0 {status}\0").into_bytes();
    for (name, value) in fields {
        let name = name.as_str().as_bytes();
        let value = value.as_bytes();
        if !is_valid_header_name(name) || !is_valid_header_value(value) || trim_lws(value) != value {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if name.len() + value.len() + 4 > wire::HEAD - bytes.len() { return Err(io::ErrorKind::FileTooLarge.into()); }
        bytes.extend_from_slice(name);
        bytes.extend_from_slice(b": ");
        bytes.extend_from_slice(value);
        bytes.push(0);
    }
    bytes.push(0);
    HttpResponseHeaders::from_mojo(&bytes).ok_or(io::ErrorKind::InvalidData.into())
}

pub(super) fn before_headers(error: h2_client::Error) -> io::Error {
    use h2_client::ErrorKind;
    match error.kind() {
        ErrorKind::Closed | ErrorKind::GoAway => io::Error::new(io::ErrorKind::NotConnected, error),
        _ => io::Error::other(error),
    }
}

pub(super) async fn read(
    client: &h2_client::Client, info: &RequestInfo, kind: Kind,
) -> io::Result<(HttpResponseHeaders, Vec<u8>)> {
    let (request, priority) = request(info, kind)?;
    let mut response = client.request_with_priority(request, priority).await.map_err(before_headers)?;
    let head = headers(response.status(), response.headers())?;
    let mut body = Vec::new();
    if !is_redirect_status(head.response_code()) {
        while let Some(chunk) = response.next_chunk().await {
            let chunk = chunk.map_err(io::Error::other)?;
            if chunk.len() > kind.limit() - body.len() { return Err(io::ErrorKind::FileTooLarge.into()); }
            body.extend_from_slice(&chunk);
        }
    }
    validate(&head, body.len())?;
    Ok((head, body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::{Request, transport};
    use http1::request_url::RequestUrl;

    #[test]
    fn explicit_agents_suppress_default_hints_but_keep_request_metadata() {
        let url = "https://example.test/";
        for agent in ["", "Custom/2"] {
            let info = transport::prepare(Request {
                kind: Kind::Document, url: url.into(), referer: String::new(), cookie: String::new(),
                cache_load: http1::request::CacheLoad::Normal, validators: Default::default(),
                agent: crate::network::AgentHeaders::new(agent, "fr,en;q=0.9").unwrap(),
            }, RequestUrl::parse(url).unwrap());
            let (outgoing, _) = request(&info, Kind::Document).unwrap();
            let fields = outgoing.headers();
            let expected = if agent.is_empty() { devtools_endpoint::launch::HEADLESS_USER_AGENT } else { agent };
            assert_eq!(fields["user-agent"], expected);
            assert_eq!(fields.get_all("user-agent").iter().count(), 1);
            assert_eq!(fields["accept-language"], "fr,en;q=0.9");
            assert_eq!(fields.get_all("accept-language").iter().count(), 1);
            for hint in ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"] {
                assert_eq!(fields.contains_key(hint), agent.is_empty());
            }
            assert_eq!(fields["sec-fetch-dest"], "document");
        }
    }

    #[test]
    fn build_one_origin_authority_and_one_value_per_prepared_field() {
        let url = "https://example.test:8443/p%20a?q=1#part";
        let info = transport::prepare(Request {
            kind: Kind::Xhr, agent: Default::default(), url: url.into(), referer: "https://example.test:8443/document".into(),
            cookie: "a=one; b=two".into(), cache_load: http1::request::CacheLoad::BypassCache, validators: Default::default(),
        }, RequestUrl::parse(url).unwrap());
        let (request, priority) = request(&info, Kind::Xhr).unwrap();
        assert_eq!(priority, RequestPriority::Medium);
        assert_eq!(request.version(), http::Version::HTTP_2);
        assert_eq!(request.uri().authority().unwrap().as_str(), "example.test:8443");
        assert_eq!(request.uri().path_and_query().unwrap().as_str(), "/p%20a?q=1");
        let fields = request.headers();
        assert!(!fields.contains_key("connection") && !fields.contains_key("host"));
        assert_eq!(fields.get_all("accept-encoding").iter().count(), 1);
        assert_eq!(fields["accept-encoding"], "gzip, deflate, br, zstd");
        assert_eq!(fields["sec-fetch-mode"], "cors");
        assert_eq!(fields["referer"], "https://example.test:8443/document");
        assert_eq!(fields["cookie"], "a=one; b=two");
        assert_eq!(fields["pragma"], "no-cache");
        assert_eq!(fields["cache-control"], "no-cache");
        assert_eq!(fields["priority"], "u=1, i");
    }

    #[test]
    fn response_fields_reject_invalid_whitespace_before_normalization() {
        let mut fields = http::HeaderMap::new();
        fields.append("set-cookie", "a=1".parse().unwrap());
        fields.append("set-cookie", "b=2".parse().unwrap());
        let head = headers(200, &fields).unwrap();
        assert_eq!(head.enumerate_header(b"set-cookie").collect::<Vec<_>>(), [b"a=1", b"b=2"]);
        for bad in [" bad", "bad ", "\tbad", "bad\t"] {
            fields.insert("example", bad.parse().unwrap());
            assert!(headers(200, &fields).is_err());
        }
    }
}
