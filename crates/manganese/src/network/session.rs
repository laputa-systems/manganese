use std::cell::RefCell;
use std::fmt;
use std::io;
use std::rc::Rc;

use cookies::CookieJar;
use debugger_cookies::Operation;
use devtools_endpoint::endpoint::{CacheEvictions, CachePolicy};
use devtools_endpoint::cookie_access::{CookieCommand, CookieError, CookieQueries, CookieReply};
use http1::response_headers::HttpResponseHeaders;
use url_parser::Url;

const SET_COOKIE_FIELDS: usize = 128;
const COOKIES_PER_DOMAIN: usize = 180;
const COOKIES_PER_SESSION: usize = 3000;

#[derive(Clone)]
pub struct Session {
    jar: Rc<RefCell<CookieJar>>,
    pub(super) cache: Rc<RefCell<super::cache::Cache>>,
}

#[derive(Clone)]
pub struct Document {
    pub url: Url,
    pub agent: super::AgentHeaders,
    pub(super) session: Session,
    pub(super) policy: CachePolicy,
    pub(super) connection: super::connection::Slot,
}

impl Document {
    pub(crate) fn document_cookie(&self) -> String {
        self.session.jar.borrow_mut().first_party_document_cookie(&self.url)
    }

    pub(crate) fn set_document_cookie(&self, line: &str) {
        let mut jar = self.session.jar.borrow_mut();
        jar.set_from_document(&self.url, line);
        jar.enforce_limits(COOKIES_PER_DOMAIN, COOKIES_PER_SESSION);
    }

    pub fn expire_idle_connection(&self) { self.connection.expire(std::time::Instant::now()); }
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document").field("scheme", &self.url.scheme()).finish_non_exhaustive()
    }
}

impl Session {
    pub fn new() -> Self {
        Self { jar: Rc::new(RefCell::new(CookieJar::in_memory())), cache: Rc::default() }
    }

    pub fn bind(&self, url: Url, policy: CachePolicy) -> Document {
        Document { url, agent: Default::default(), session: self.clone(), policy, connection: Default::default() }
    }

    pub async fn evict(&self, requests: CacheEvictions) -> io::Result<()> {
        requests.serve(|| {
            self.cache.borrow_mut().clear();
            Ok(())
        }).await;
        Ok(())
    }

    pub async fn serve(&self, requests: CookieQueries) -> io::Result<()> {
        while let Some(query) = requests.recv().await {
            let result = smol::future::or(async {
                query.wait_closed().await;
                Err(CookieError::StoreUnavailable)
            }, self.command(query.command())).await;
            query.complete(result);
            smol::future::yield_now().await;
        }
        Ok(())
    }

    async fn command(&self, command: &CookieCommand) -> Result<CookieReply, CookieError> {
        match command {
            CookieCommand::Get { page_url, urls } => {
                debugger_cookies::get(page_url, urls, async |url, partition| {
                    Ok(debugger_cookies::lookup(&mut self.jar.borrow_mut(), url, partition))
                }).await.map(CookieReply::Cookies).map_err(|_| CookieError::StoreUnavailable)
            }
            CookieCommand::Manage { method, target, message } => {
                let operation = Operation::decode(*method, *target, message)?;
                if matches!(&operation, Operation::Set { cookies, .. } if cookies.len() > COOKIES_PER_SESSION) {
                    return Err(CookieError::InvalidParameters("Too many cookies".into()));
                }
                let mut jar = self.jar.borrow_mut();
                let result = operation.execute_local(&mut jar).map_err(|_| CookieError::StoreUnavailable)?;
                jar.enforce_limits(COOKIES_PER_DOMAIN, COOKIES_PER_SESSION);
                result.into_protocol()
            }
        }
    }

    pub(super) fn header(&self, url: &Url) -> io::Result<String> {
        let line = self.jar.borrow_mut().first_party_header(url);
        if line.len() > super::wire::COOKIE { return Err(io::ErrorKind::FileTooLarge.into()); }
        Ok(line)
    }

    pub(super) fn receive(&self, url: &Url, head: &HttpResponseHeaders) -> io::Result<()> {
        if !head.has_header(b"Set-Cookie") { return Ok(()); }
        if head.enumerate_header(b"Set-Cookie").nth(SET_COOKIE_FIELDS).is_some() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let mut jar = self.jar.borrow_mut();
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
    fn response_fields_obey_both_session_limits_across_requests() {
        let session = Session::new();
        let mut fields = String::from("HTTP/1.1 200 OK\r\n");
        for i in 0..100 {
            fields.push_str(&format!("Set-Cookie: c{i}=private\r\n"));
        }
        fields.push_str("\r\n");
        let head = HttpResponseHeaders::try_to_create(fields.as_bytes()).unwrap();
        let other = HttpResponseHeaders::try_to_create(fields.replace(": c", ": d").as_bytes()).unwrap();
        for host in 0..17 {
            let url = Url::parse(&format!("https://domain{host}.test/private")).unwrap();
            session.receive(&url, &head).unwrap();
            session.receive(&url, &other).unwrap();
            assert_eq!(session.header(&url).unwrap().split("; ").count(), 180);
            assert!(!format!("{:?}", session.bind(url, CachePolicy::Default)).contains("private"));
        }
        assert_eq!(session.jar.borrow_mut().inspect().len(), 3000);
        assert!(!format!("{session:?}").contains("private"));
    }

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
