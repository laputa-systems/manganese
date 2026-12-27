//! One HTTP request at a time. Only the test client supplies response bytes.
use std::ffi::{c_int, c_uint, c_void};
use std::io;
use std::num::NonZeroU64;

use web_protocol::{Failure, FromPage, Identity, RequestState, ToPage, Utf16};

use super::{Browser, Host, Reply, ResultOf, packet};
use crate::Span;

unsafe extern "C" {
    unsafe fn lb_identity(agent: Span, platform: Span, languages: *const Span, count: usize) -> c_int;
    unsafe fn lb_address(data: *const u8, length: usize) -> c_int;
    unsafe fn lb_title(page: *mut c_void, output: *mut u8, capacity: usize, written: &mut usize) -> c_int;
    unsafe fn lb_take_request(page: *mut c_void, serial: &mut u64, path: *mut u8,
        capacity: usize, written: &mut usize) -> c_int;
    unsafe fn lb_check_request(page: *mut c_void, serial: u64, active: &mut c_int) -> c_int;
    unsafe fn lb_response(page: *mut c_void, serial: u64, status: c_uint, body: *const u8, length: usize) -> c_int;
    unsafe fn lb_network_error(page: *mut c_void, serial: u64) -> c_int;
}

impl Host {
    pub(crate) fn prepare(&self, socket: &io::Stdin) -> io::Result<(ToPage, Option<Vec<u8>>)> {
        let (ToPage::SetIdentity { id, identity }, None) = packet::request(socket)? else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let span = |s: &str| Span { data: s.as_ptr(), size: s.len() };
        let languages: Vec<_> = identity.languages().iter().map(|s| span(s)).collect();
        // SAFETY: the initialized document remains unopened. The identity and language
        // descriptors own every referenced byte throughout the call, which copies the values.
        let status = unsafe {
            lb_identity(span(identity.user_agent()), span(identity.platform()), languages.as_ptr(), languages.len())
        };
        if status != 0 { return reject(socket, id); }
        packet::reply(socket, &FromPage::IdentitySet { id }, None)?;
        let (request, Some(data)) = packet::request(socket)? else { return Err(io::ErrorKind::InvalidData.into()); };
        let address = request.address_text(&data).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if request.id() <= id { return Err(io::ErrorKind::InvalidData.into()); }
        let id = request.id();
        // SAFETY: the host owns the initialized document. The URL is borrowed only for this call.
        if unsafe { lb_address(address.as_ptr(), address.len()) } != 0 { return reject(socket, id); }
        packet::reply(socket, &FromPage::AddressSet { id }, None)?;
        let commit = packet::request(socket)?;
        if commit.0.id() <= id { return Err(io::ErrorKind::InvalidData.into()); }
        Ok(commit)
    }

    pub(super) fn request(&mut self, request: ToPage, data: Option<Vec<u8>>) -> Result<Reply, Failure> {
        let id = request.id();
        let response = match (request, data) {
            (ToPage::Title { .. }, None) => {
                let mut text = vec![0; web_protocol::MAX_STRING];
                let mut written = 0;
                // SAFETY: the document is open and both output slots are exclusively writable.
                let status = unsafe { lb_title(self.page, text.as_mut_ptr(), text.len(), &mut written) };
                super::check(status, written, text.len())?;
                let data = super::encode_text(&text[..written])?;
                return Ok((FromPage::Title { id, bytes: data.len() as u32 }, Some(data)));
            }
            (ToPage::TakeRequest { .. }, None) => {
                let mut path = [0; web_protocol::MAX_PATH];
                let (mut serial, mut written) = (0, 0);
                // SAFETY: the document is live on this thread and all three writable outputs are disjoint.
                let status = unsafe {
                    lb_take_request(self.page, &mut serial, path.as_mut_ptr(), path.len(), &mut written)
                };
                super::check(status, written, path.len())?;
                match NonZeroU64::new(serial) {
                    Some(serial) => {
                        let reference = std::str::from_utf8(&path[..written]).map_err(|_| Failure::Internal)?;
                        FromPage::Request { id, serial, reference: reference.into() }
                    }
                    None if written == 0 => FromPage::Idle { id },
                    None => return Err(Failure::Internal),
                }
            }
            (ToPage::CheckRequest { serial, .. }, None) => {
                let mut active = 0;
                // SAFETY: the open page and the output are exclusively borrowed for this call.
                let status = unsafe { lb_check_request(self.page, serial.get(), &mut active) };
                let state = match (status, active) {
                    (0, 1) => RequestState::Live,
                    (0, 0) => RequestState::Aborted,
                    _ => return Err(Failure::Internal),
                };
                FromPage::RequestState { id, serial, state }
            }
            (message @ ToPage::Response { serial, status, .. }, Some(data)) => {
                let text = message.response_text(&data).map_err(|_| Failure::Internal)?;
                // SAFETY: the open page consumes the borrowed response bytes synchronously.
                if unsafe { lb_response(self.page, serial.get(), status.into(), text.as_ptr(), text.len()) } != 0 {
                    return Err(Failure::Internal);
                }
                FromPage::Completed { id }
            }
            (ToPage::NetworkError { serial, .. }, None) => {
                // SAFETY: the document is live and the owning thread has exclusive access.
                if unsafe { lb_network_error(self.page, serial.get()) } != 0 { return Err(Failure::Internal); }
                FromPage::Completed { id }
            }
            _ => return Err(Failure::Unsupported),
        };
        Ok((response, None))
    }
}

fn reject(socket: &io::Stdin, id: NonZeroU64) -> io::Result<(ToPage, Option<Vec<u8>>)> {
    packet::reply(socket, &FromPage::Failed { id, reason: Failure::Unsupported }, None)?;
    Err(io::ErrorKind::Unsupported.into())
}

impl Browser {
    pub(crate) fn configure(&mut self) -> ResultOf<()> {
        let identity = Identity::new("Browser/1".into(), "Linux x86_64".into(), vec!["fr-CA".into(), "en".into()])?;
        let ack = self.exchange(ToPage::SetIdentity { id: self.next_id, identity }, None)?;
        if !matches!(ack, (FromPage::IdentitySet { .. }, None)) { return Err("identity rejected".into()); }
        let address = b"http://127.0.0.1:8000/local";
        let request = ToPage::SetAddress { id: self.next_id, bytes: address.len().try_into()? };
        let ack = self.exchange(request, Some(address))?;
        if !matches!(ack, (FromPage::AddressSet { .. }, None)) { return Err("address rejected".into()); }
        Ok(())
    }

    pub(super) fn check_identity(&mut self) -> ResultOf<()> {
        self.evaluate("document.URL+'|'+navigator.userAgent+'|'+navigator.platform+'|'+navigator.languages.join(',')",
            "http://127.0.0.1:8000/local|Browser/1|Linux x86_64|fr-CA,en")?;
        let (FromPage::Title { .. }, Some(body)) = self.exchange(ToPage::Title { id: self.next_id }, None)? else {
            return Err("no page title".into());
        };
        if String::from_utf16(&Utf16::String.decode(&body)?)? != "local" { return Err("wrong title".into()); }
        Ok(())
    }

    fn pending_get(&mut self, expected: RequestState) -> ResultOf<(FromPage, NonZeroU64)> {
        let (message, body) = self.exchange(ToPage::TakeRequest { id: self.next_id }, None)?;
        let (FromPage::Request { serial, reference, .. }, None) = (&message, body) else {
            return Err(format!("expected a pending GET, got {message:?}").into());
        };
        if reference != "/next" { return Err(format!("unexpected request {reference:?}").into()); }
        let serial = *serial;
        if expected == RequestState::Aborted { self.evaluate("xhr.abort(); item.textContent", "aborted")?; }
        let state = self.exchange(ToPage::CheckRequest { id: self.next_id, serial }, None)?;
        if !matches!(state, (FromPage::RequestState { state, .. }, None) if state == expected) {
            return Err(format!("expected {expected:?}, got {:?}", state.0).into());
        }
        Ok((message, serial))
    }

    fn complete(&mut self, request: FromPage, reply: ToPage, body: Option<&[u8]>) -> ResultOf<()> {
        reply.validate_completion(&request)?;
        let result = self.exchange(reply, body)?;
        if !matches!(result, (FromPage::Completed { .. }, None)) {
            return Err(format!("unexpected completion {:?}", result.0).into());
        }
        Ok(())
    }

    pub(super) fn check_request(&mut self) -> ResultOf<()> {
        self.evaluate(concat!(
            "let xhr; function send(){xhr=new XMLHttpRequest(); xhr.open('GET','/next');",
            "xhr.onload=()=>{item.textContent=xhr.status+':'+xhr.responseText;",
            "queueMicrotask(()=>item.dataset.status=xhr.status)};",
            "xhr.onerror=()=>item.textContent='error';xhr.onabort=()=>item.textContent='aborted';",
            "xhr.send();return item.textContent+':'+xhr.readyState} send()"), "clicked:1")?;
        let (pending, serial) = self.pending_get(RequestState::Live)?;
        self.evaluate("item.textContent+':'+xhr.readyState", "clicked:1")?;
        let body = "live π".as_bytes();
        let reply = ToPage::Response { id: self.next_id, serial, status: 200, bytes: body.len().try_into()? };
        self.complete(pending, reply, Some(body))?;
        self.evaluate("item.textContent+':'+xhr.readyState+':'+item.dataset.status", "200:live π:4:200")?;
        let (FromPage::Serialized { .. }, Some(dom)) = self.exchange(ToPage::Serialize { id: self.next_id }, None)? else {
            return Err("no serialized reply after XHR".into());
        };
        if !std::str::from_utf8(&dom)?.contains(">200:live π</p>") { return Err("lost XHR mutation".into()); }
        self.evaluate("send()", "200:live π:1")?;
        let (pending, serial) = self.pending_get(RequestState::Aborted)?;
        self.complete(pending, ToPage::NetworkError { id: self.next_id, serial }, None)?;
        self.evaluate("send()", "aborted:1")?;
        let (pending, serial) = self.pending_get(RequestState::Live)?;
        self.complete(pending, ToPage::NetworkError { id: self.next_id, serial }, None)?;
        self.evaluate("item.textContent", "error")?;
        let idle = self.exchange(ToPage::TakeRequest { id: self.next_id }, None)?;
        if !matches!(idle, (FromPage::Idle { .. }, None)) { return Err("unexpected queued request".into()); }
        Ok(())
    }
}
