use std::io;
use std::num::{NonZeroU32, NonZeroU64};

use js_engine::{Context, EvaluationError, JsString, Stop, Value};
use rustix::net::{AddressFamily, SocketType, sockopt};
use rustix::process::{DumpableBehavior, Resource, Rlimit};
use web_page::{Answer, Error, FormResponse, Host, Page, Viewport};
use web_protocol::{Failure, FetchFailure, FromPage, Primitive, ToPage, Utf16};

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
        libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, libc::SECCOMP_FILTER_FLAG_TSYNC, &raw const program)
    };
    if result == -1 { return Err(io::Error::last_os_error()); }
    if result != 0 { return Err(io::Error::other("could not filter all page threads")); }
    Ok(())
}

struct Resources<'a> {
    socket: &'a io::Stdin,
    id: NonZeroU64,
    serial: NonZeroU32,
}

impl Host for Resources<'_> {
    type Bytes = Vec<u8>;

    fn load(&mut self, _: &str, reference: &str, destination: web_page::Destination)
        -> Result<web_page::Resource<Self::Bytes>, Error> {
        let serial = self.serial;
        self.serial = serial.checked_add(1).ok_or(Error::Limit)?;
        if reference.len() > web_protocol::MAX_REFERENCE { return Err(Error::Limit); }
        let fetch = FromPage::Fetch { id: self.id, serial, destination, reference: reference.into() };
        fetch.attachment_len().map_err(|_| Error::Unsupported("resource reference"))?;
        packet::reply(self.socket, &fetch, None).map_err(|_| Error::Failed("resource request"))?;
        let (reply, data) = packet::request(self.socket).map_err(|_| Error::Failed("resource response"))?;
        reply.validate_fetch_reply(&fetch).map_err(|_| Error::Failed("unexpected resource reply"))?;
        match reply {
            ToPage::Fetched { path, .. } => Ok(web_page::Resource {
                path,
                source: web_page::Source::Bytes(data.ok_or(Error::Failed("missing resource body"))?),
            }),
            ToPage::FetchFailed { reason, .. } => Err(match reason {
                FetchFailure::Limit => Error::Limit,
                FetchFailure::Resource => Error::Unavailable(reason.to_string()),
                FetchFailure::Unsupported => Error::Unsupported("external resource"),
                FetchFailure::Internal => Error::Failed("browser resource load"),
            }),
            _ => Err(Error::Failed("unexpected browser request")),
        }
    }

    fn submit_form(&mut self, _: &str, _: &str, _: &[u8]) -> Result<FormResponse, Error> {
        Err(Error::Unsupported("form navigation"))
    }

    fn publish(&mut self, _: &str, _: u32, _: &[u16]) -> Result<(), Error> {
        Err(Error::Unsupported("script binding"))
    }

    fn present(&mut self, _: Answer<'_>) -> Result<(), Error> {
        Err(Error::Failed("unexpected shell output"))
    }
}

fn failure(error: Error) -> Failure {
    match error {
        Error::Limit => Failure::Limit,
        Error::Unsupported(_) => Failure::Unsupported,
        Error::Unavailable(_) => Failure::Resource,
        Error::Failed(_) | Error::Interrupted => Failure::Internal,
    }
}

fn script_failure(cx: &Context) -> Failure {
    match cx.take_stop() {
        Some(Stop::Memory) => Failure::Limit,
        Some(Stop::Unsupported(_)) => Failure::Unsupported,
        Some(Stop::Terminated) => Failure::Internal,
        None => Failure::Exception,
    }
}

fn primitive(cx: &Context, result: Value) -> Result<(Primitive, Option<Vec<u8>>), Failure> {
    let primitive = if result.same_bits(Value::undefined()) {
        Primitive::Undefined
    } else if result.same_bits(Value::null()) {
        Primitive::Null
    } else if let Some(value) = result.as_bool() {
        Primitive::Boolean(value)
    } else if let Some(n) = result.as_number() {
        Primitive::Number(n.to_bits())
    } else if result.downcast::<JsString>().is_some() {
        let data = cx.with_str(result, |units| Utf16::String.encode(units))
            .map_err(|_| script_failure(cx))?.map_err(|_| Failure::Limit)?;
        return Ok((Primitive::String { bytes: data.len() as u32 }, Some(data)));
    } else {
        return Err(Failure::Unsupported);
    };
    Ok((primitive, None))
}

fn evaluate(cx: &Context, page: &Page<'_>, id: NonZeroU64, source: &[u16])
    -> Result<(FromPage, Option<Vec<u8>>), Failure> {
    match page.evaluate(source) {
        Ok(result) => {
            let (value, data) = primitive(cx, result)?;
            Ok((FromPage::Evaluated { id, value }, data))
        }
        Err(EvaluationError::Runtime(error)) => {
            let thrown = error.exception().map_err(|_| script_failure(cx))?;
            let (value, data) = match primitive(cx, thrown) {
                Err(Failure::Unsupported) => return Err(Failure::Exception),
                other => other?,
            };
            Ok((FromPage::Thrown { id, value }, data))
        }
        Err(EvaluationError::Parse(_)) => Err(script_failure(cx)),
    }
}

pub fn run() -> io::Result<()> {
    let socket = io::stdin();
    if sockopt::socket_type(&socket)? != SocketType::SEQPACKET
        || sockopt::socket_domain(&socket)? != AddressFamily::UNIX {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let cx = Context::new(32 << 20, false).map_err(|_| io::Error::other("page heap"))?;
    restrict()?;
    let fonts = crate::fonts::Fonts::load().map_err(|_| io::Error::other("page fonts"))?;
    let mut page: Option<Page<'_>> = None;
    let mut last = 0;
    let mut preloads = Vec::new();
    let mut remaining = web_protocol::MAX_SCRIPT;
    loop {
        let (request, data) = packet::request(&socket)?;
        let id = request.id();
        if id.get() <= last { return Err(io::ErrorKind::InvalidData.into()); }
        last = id.get();
        let reason = match request {
            ToPage::Preload { .. } if page.is_none() => {
                let source = data.ok_or(io::ErrorKind::InvalidData)?;
                if preloads.len() == web_protocol::MAX_PRELOADS || source.len() > remaining {
                    Failure::Limit
                } else {
                    remaining -= source.len();
                    preloads.push(Utf16::Script.decode(&source).map_err(|_| io::ErrorKind::InvalidData)?);
                    packet::reply(&socket, &FromPage::Prepared { id }, None)?;
                    continue;
                }
            }
            ToPage::Commit { path, .. } if page.is_none() => {
                let html = data.ok_or(io::ErrorKind::InvalidData)?;
                let mut resources = Resources { socket: &socket, id, serial: NonZeroU32::MIN };
                let scripts = std::mem::take(&mut preloads);
                let sources: Vec<_> = scripts.iter().map(Vec::as_slice).collect();
                let result = Page::load_with_scripts(&cx, &path, &html, &mut resources, &sources).and_then(|next| {
                    let dom = next.serialize()?;
                    if dom.len() > web_protocol::MAX_DOM { return Err(Error::Limit); }
                    page = Some(next);
                    Ok(dom)
                });
                match result {
                    Ok(dom) => {
                        let bytes = dom.len() as u32;
                        packet::reply(&socket, &FromPage::Loaded { id, bytes }, Some(dom.as_bytes()))?;
                        continue;
                    }
                    Err(error) => failure(error),
                }
            }
            ToPage::Title { .. } => {
                let page = page.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                match page.title() {
                    Ok(title) => {
                        let units = title.encode_utf16().collect::<Vec<_>>();
                        let data = Utf16::String.encode(&units).map_err(|_| io::ErrorKind::InvalidData)?;
                        let bytes = data.len() as u32;
                        packet::reply(&socket, &FromPage::Title { id, bytes }, Some(&data))?;
                        continue;
                    }
                    Err(error) => failure(error),
                }
            }
            ToPage::Serialize { .. } => {
                let page = page.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                match page.serialize() {
                    Ok(dom) if dom.len() <= web_protocol::MAX_DOM => {
                        let bytes = dom.len() as u32;
                        packet::reply(&socket, &FromPage::Serialized { id, bytes }, Some(dom.as_bytes()))?;
                        continue;
                    }
                    Ok(_) => Failure::Limit,
                    Err(error) => failure(error),
                }
            }
            ToPage::Render { width, height, .. } => {
                let page = page.as_mut().ok_or(io::ErrorKind::InvalidData)?;
                let rendered = fonts.frame().map_err(Error::from).and_then(|mut font| {
                    page.render_with_text(Viewport { width, height, scale: 1 }, &mut font)
                });
                match rendered {
                    Ok(pixels) => {
                        packet::reply(&socket, &FromPage::Frame { id, width, height }, Some(pixels.as_slice()))?;
                        continue;
                    }
                    Err(error) => failure(error),
                }
            }
            ToPage::Evaluate { .. } | ToPage::Execute { .. } => {
                let page = page.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                let source = Utf16::Script.decode(&data.ok_or(io::ErrorKind::InvalidData)?)
                    .map_err(|_| io::ErrorKind::InvalidData)?;
                let result = if matches!(request, ToPage::Execute { .. }) {
                    page.evaluate(&source).map(|_| (FromPage::Executed { id }, None))
                        .map_err(|_| script_failure(&cx))
                } else {
                    evaluate(&cx, page, id, &source)
                };
                match result {
                    Ok((message, bytes)) => {
                        packet::reply(&socket, &message, bytes.as_deref())?;
                        continue;
                    }
                    Err(reason) => reason,
                }
            }
            ToPage::Stop { .. } => return packet::reply(&socket, &FromPage::Stopped { id }, None),
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        packet::reply(&socket, &FromPage::Failed { id, reason }, None)?;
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
