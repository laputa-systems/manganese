use std::io;
use std::num::NonZeroU64;

use js_engine::Context;
use rustix::net::{AddressFamily, SocketType, sockopt};
use rustix::process::{DumpableBehavior, Resource, Rlimit};
use web_page::{Answer, Document, Error, FormResponse, Host, Request, Viewport};
use web_protocol::{Failure, FromPage, ToPage};

use crate::packet;

fn restrict() -> io::Result<()> {
    rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    for (resource, limit) in [
        (Resource::Core, 0), (Resource::As, 384 << 20), (Resource::Nofile, 12),
        (Resource::Fsize, web_protocol::MAX_DOM.max(4 * web_protocol::MAX_PIXELS) as u64),
    ] {
        let old = rustix::process::getrlimit(resource);
        let value = Some(limit.min(old.current.unwrap_or(limit)));
        rustix::process::setrlimit(resource, Rlimit { current: value, maximum: value })?;
    }
    rustix::thread::set_no_new_privs(true)?;
    let mut filter = sandbox::page_filter();
    let program = libc::sock_fprog {
        len: u16::try_from(filter.len()).map_err(io::Error::other)?,
        filter: filter.as_mut_ptr(),
    };
    // SAFETY: the kernel copies the initialized filter while both it and program are live.
    let result = unsafe {
        libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, 0, &raw const program)
    };
    if result == -1 { return Err(io::Error::last_os_error()); }
    Ok(())
}

struct Output {
    request: Request,
    bytes: Option<Vec<u8>>,
}

impl Host for Output {
    type Bytes = Vec<u8>;

    fn load(&mut self, _: &str, _: &str) -> Result<web_page::Resource<Self::Bytes>, Error> {
        Err(Error::Unsupported("external resource"))
    }

    fn submit_form(&mut self, _: &str, _: &str, _: &[u8]) -> Result<FormResponse, Error> {
        Err(Error::Unsupported("form navigation"))
    }

    fn publish(&mut self, _: &str, _: u32, _: &[u16]) -> Result<(), Error> {
        Err(Error::Unsupported("script binding"))
    }

    fn present(&mut self, answer: Answer<'_>) -> Result<(), Error> {
        let bytes = match (self.request, answer) {
            (Request::Dom, Answer::Dom(text)) => text.as_bytes(),
            (Request::Pixels, Answer::Pixels(data)) => data,
            _ => return Err(Error::Failed("unexpected answer")),
        };
        if self.bytes.is_some() { return Err(Error::Failed("duplicate answer")); }
        self.bytes = Some(bytes.to_vec());
        Ok(())
    }
}

struct Page {
    path: String,
    html: Vec<u8>,
}

impl Page {
    fn produce(&self, cx: &Context, request: Request, width: u32, height: u32) -> Result<Vec<u8>, Failure> {
        let viewport = Viewport { width, height, scale: 1 };
        let document = Document { path: &self.path, bytes: &self.html, viewport, request };
        let mut output = Output { request, bytes: None };
        web_page::run_in(cx, document, &mut output).map_err(|error| match error {
            Error::Unavailable(_) => Failure::Resource,
            Error::Unsupported(_) => Failure::Unsupported,
            Error::Failed(_) => Failure::Internal,
        })?;
        output.bytes.ok_or(Failure::Internal)
    }
}

fn answer(
    socket: &impl std::os::fd::AsFd,
    id: NonZeroU64,
    result: Result<(FromPage, Vec<u8>), Failure>,
) -> io::Result<()> {
    match result {
        Ok((message, data)) => packet::reply(socket, message, Some(&data)),
        Err(reason) => packet::reply(socket, FromPage::Failed { id, reason }, None),
    }
}

pub fn serve() -> io::Result<()> {
    let socket = io::stdin();
    if sockopt::socket_type(&socket)? != SocketType::SEQPACKET
        || sockopt::socket_domain(&socket)? != AddressFamily::UNIX {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let cx = Context::new(32 << 20, false).map_err(|_| io::Error::other("page heap"))?;
    restrict()?;
    let mut page: Option<Page> = None;
    let mut last = 0;
    loop {
        let (request, data) = packet::request(&socket)?;
        let id = request.id();
        if id.get() <= last { return Err(io::ErrorKind::InvalidData.into()); }
        last = id.get();
        match request {
            ToPage::Commit { path, .. } if page.is_none() => {
                let next = Page { path, html: data.ok_or(io::ErrorKind::InvalidData)? };
                let result = next.produce(&cx, Request::Dom, 800, 600).and_then(|dom| {
                    if dom.len() > web_protocol::MAX_DOM { return Err(Failure::Limit); }
                    let bytes = dom.len() as u32;
                    page = Some(next);
                    Ok((FromPage::Loaded { id, bytes }, dom))
                });
                answer(&socket, id, result)?;
            }
            ToPage::Render { width, height, .. } => {
                let page = page.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                let result = page.produce(&cx, Request::Pixels, width, height)
                    .map(|pixels| (FromPage::Frame { id, width, height }, pixels));
                answer(&socket, id, result)?;
            }
            ToPage::Stop { .. } => return packet::reply(&socket, FromPage::Stopped { id }, None),
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn kernel_applies_page_policy() {
        if std::env::var_os("MANGANESE_POLICY_CHILD").is_none() {
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "page::tests::kernel_applies_page_policy"])
                .env("MANGANESE_POLICY_CHILD", "1").status().unwrap();
            assert_eq!(status.code(), Some(42));
            return;
        }

        let _cx = Context::new(32 << 20, false).unwrap();
        // SAFETY: this dedicated test process cannot wake the test runner after filtering.
        unsafe { libc::alarm(10); }
        restrict().unwrap();
        let denied = |error: io::Error| assert_eq!(error.raw_os_error(), Some(libc::EPERM));
        denied(std::fs::File::open("/proc/self/status").unwrap_err());
        denied(std::net::TcpListener::bind("127.0.0.1:0").unwrap_err());
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        let rw = libc::PROT_READ | libc::PROT_WRITE;
        // SAFETY: the kernel picks a fresh anonymous page and ignores the descriptor.
        let area = unsafe { libc::mmap(std::ptr::null_mut(), 4096, rw, flags, -1, 0) };
        assert_ne!(area, libc::MAP_FAILED);
        // SAFETY: area is our entire live page, with no outstanding references.
        assert_eq!(unsafe { libc::mprotect(area, 4096, libc::PROT_EXEC | libc::PROT_READ) }, -1);
        denied(io::Error::last_os_error());
        // SAFETY: area is still mapped, and nothing uses it after this call.
        assert_eq!(unsafe { libc::munmap(area, 4096) }, 0);
        // SAFETY: request a new anonymous page. Read the kernel error directly
        // because musl can translate EPERM to ENOMEM for anonymous mmap.
        let executable = unsafe { libc::syscall(libc::SYS_mmap, 0, 4096, rw | libc::PROT_EXEC, flags, -1, 0) };
        assert_eq!(executable, -1);
        denied(io::Error::last_os_error());
        // SAFETY: a null argument with size zero cannot create a child.
        assert_eq!(unsafe { libc::syscall(libc::SYS_clone3, 0, 0) }, -1);
        denied(io::Error::last_os_error());
        // SAFETY: only this disposable subprocess exits. The parent checks its status.
        unsafe { libc::_exit(42); }
    }
}
