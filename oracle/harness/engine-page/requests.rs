//! One HTTP request at a time. Only the test client supplies response bytes.
use std::ffi::{c_int, c_uint, c_void};
use std::io;
use std::num::NonZeroU64;

use web_protocol::{Failure, FromPage, RequestState, ToPage};

use super::{Host, Reply, packet};
use super::super::Span;

unsafe extern "C" {
    unsafe fn lb_identity(agent: Span, platform: Span, languages: *const Span, count: usize) -> c_int;
    unsafe fn lb_address(data: *const u8, length: usize) -> c_int;
    unsafe fn lb_title(page: *mut c_void, output: *mut u8, capacity: usize, written: &mut usize) -> c_int;
    unsafe fn lb_take_request(page: *mut c_void, serial: &mut u64, path: *mut u8,
        capacity: usize, written: &mut usize) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_next_wake(page: *mut c_void, milliseconds: &mut u32) -> c_int;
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
                    #[cfg(feature = "embedded")]
                    None if written == 0 => {
                        let mut delay = 0;
                        // SAFETY: the live page and delay slot are exclusive for this call.
                        if unsafe { lb_next_wake(self.page, &mut delay) } != 0 { return Err(Failure::Internal); }
                        match std::num::NonZeroU32::new(delay) {
                            Some(milliseconds) => FromPage::WakeAfter { id, milliseconds },
                            None => FromPage::Idle { id },
                        }
                    }
                    #[cfg(not(feature = "embedded"))]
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
