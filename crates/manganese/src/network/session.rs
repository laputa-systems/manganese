use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use cookies::CookieJar;
use http1::response_headers::HttpResponseHeaders;
use url_parser::Url;

const SET_COOKIE_FIELDS: usize = 128;
const COOKIES_PER_DOMAIN: usize = 180;
const COOKIES_PER_SESSION: usize = 3000;

#[derive(Clone)]
pub struct Session(Rc<RefCell<CookieJar>>);

#[derive(Clone)]
pub struct Document {
    pub url: Url,
    pub(super) session: Session,
}

impl Session {
    pub fn new() -> Self { Self(Rc::new(RefCell::new(CookieJar::in_memory()))) }

    pub fn bind(&self, url: Url) -> Document {
        Document { url, session: self.clone() }
    }

    pub(super) fn header(&self, url: &Url) -> io::Result<String> {
        let line = self.0.borrow_mut().first_party_header(url);
        if line.len() > super::wire::COOKIE { return Err(io::ErrorKind::FileTooLarge.into()); }
        Ok(line)
    }

    pub(super) fn receive(&self, url: &Url, head: &HttpResponseHeaders) -> io::Result<()> {
        if !head.has_header(b"Set-Cookie") { return Ok(()); }
        if head.enumerate_header(b"Set-Cookie").nth(SET_COOKIE_FIELDS).is_some() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let mut jar = self.0.borrow_mut();
        for field in head.enumerate_header(b"Set-Cookie") {
            if let Ok(line) = str::from_utf8(field) {
                jar.set_from_navigation(url.as_str(), line);
            }
        }
        jar.enforce_limits(COOKIES_PER_DOMAIN, COOKIES_PER_SESSION);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_many_fields_cannot_partially_change_the_jar() {
        let session = Session::new();
        let url = Url::parse("https://example.test/").unwrap();
        let fields = "Set-Cookie: leaked=yes\r\n".repeat(SET_COOKIE_FIELDS + 1);
        let head = HttpResponseHeaders::try_to_create(format!("HTTP/1.1 200 OK\r\n{fields}\r\n").as_bytes()).unwrap();
        assert_eq!(session.receive(&url, &head).unwrap_err().kind(), io::ErrorKind::FileTooLarge);
        assert_eq!(session.header(&url).unwrap(), "");
    }

    #[test]
    fn large_header_fails_without_dropping_or_splitting_a_cookie() {
        let session = Session::new();
        let url = Url::parse("https://example.test/").unwrap();
        let mut fields = String::from("HTTP/1.1 200 OK\r\n");
        for i in 0..17 {
            fields.push_str(&format!("Set-Cookie: c{i}={}\r\n", "x".repeat(4000)));
        }
        fields.push_str("\r\n");
        let head = HttpResponseHeaders::try_to_create(fields.as_bytes()).unwrap();
        session.receive(&url, &head).unwrap();
        assert_eq!(session.header(&url).unwrap_err().kind(), io::ErrorKind::FileTooLarge);
        let delete = HttpResponseHeaders::try_to_create(b"HTTP/1.1 200 OK\r\nSet-Cookie: c0=; Max-Age=0\r\n\r\n").unwrap();
        session.receive(&url, &delete).unwrap();
        let line = session.header(&url).unwrap();
        assert_eq!(line.split("; ").count(), 16);
        assert!(line.starts_with("c1="));
    }
}
