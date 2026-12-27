//! E1 boundary experiment with sealed document and script inputs.
use std::io;
use std::num::NonZeroU64;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use rustix::event::PollFlags;
use web_protocol::{FromPage, ToPage};

#[cfg(feature = "charged")]
mod charged;
#[cfg(feature = "live")]
mod live;

#[expect(dead_code, reason = "the probe launches pages only")]
#[path = "../../../crates/manganese/src/child.rs"]
mod child;
#[expect(dead_code, reason = "the probe uses the browser wait and cancellation paths only")]
#[path = "../../../crates/manganese/src/interrupt.rs"]
mod interrupt;
mod packet {
    include!(env!("PAGE_PACKET"));
}

// AK/Rust/src/slice.rs, Span<'_, u8>. The lifetime marker has no storage.
#[repr(C)]
struct Span {
    data: *const u8,
    size: usize,
}

#[link(name = "lagom-web")]
unsafe extern "C" {
    unsafe fn rust_html_run_prescan_byte_stream_algorithm(input: Span, name: &mut *const u8, len: &mut usize) -> bool;
}

fn prescan(bytes: &[u8]) -> Option<&'static [u8]> {
    let input = Span { data: bytes.as_ptr(), size: bytes.len() };
    let mut name = std::ptr::null();
    let mut len = 0;
    // SAFETY: input remains readable throughout the synchronous call. The
    // two independent output slots are live and writable.
    if !unsafe { rust_html_run_prescan_byte_stream_algorithm(input, &mut name, &mut len) } {
        return None;
    }
    // SAFETY: on success LibWeb/Rust/src/encoding_detection.rs::write_encoding_name
    // returns the pointer and length of a static str in the linked library.
    Some(unsafe { std::slice::from_raw_parts(name, len) })
}

fn accepts(html: &[u8]) -> bool {
    let utf8 = match prescan(html) {
        Some(label) => label == b"UTF-8",
        None => cfg!(feature = "requests"),
    };
    utf8 && std::str::from_utf8(html).is_ok()
}

fn page() -> io::Result<()> {
    let socket = child::channel()?;
    #[cfg(feature = "live")]
    let host = live::Host::initialize()?;
    let bytes = web_protocol::MAX_DOM.max(4 * web_protocol::MAX_PIXELS);
    #[cfg(not(feature = "charged"))]
    child::restrict(sandbox::page_filter(), 12, bytes as u64)?;
    #[cfg(feature = "charged")]
    charged::restrict(bytes as u64)?;
    if !matches!(std::fs::File::open("/"), Err(e) if e.raw_os_error() == Some(libc::EPERM)) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(feature = "requests")]
    let (request, data) = host.prepare(&socket)?;
    #[cfg(not(feature = "requests"))]
    let (request, data) = packet::request(&socket)?;
    let (ToPage::Commit { .. }, Some(html)) = (&request, data) else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let bare = b"<p>no label";
    if prescan(bare).is_some() || prescan(b"<meta charset=utf-8>") != Some(b"UTF-8")
        || accepts(bare) != cfg!(feature = "requests") || accepts(b"<meta charset=windows-1252>")
        || accepts(b"<meta charset=utf-8>\xff") || !accepts(&html) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    #[cfg(feature = "live")]
    { host.serve(&socket, request, &html) }
    #[cfg(not(feature = "live"))]
    {
        let id = request.id();
        packet::reply(&socket, &FromPage::Failed { id, reason: web_protocol::Failure::Unsupported }, None)?;
        match packet::request(&socket)? {
            (ToPage::Stop { id: next }, None) if next > id =>
                packet::reply(&socket, &FromPage::Stopped { id: next }, None),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

type ResultOf<T> = Result<T, Box<dyn std::error::Error>>;
type Reply = (FromPage, Option<Vec<u8>>);

struct Browser {
    worker: child::Worker,
    deadline: Instant,
    next_id: NonZeroU64,
}

impl Browser {
    fn exchange(&mut self, request: ToPage, data: Option<&[u8]>) -> ResultOf<Reply> {
        self.next_id = self.next_id.checked_add(1).ok_or("request ID exhausted")?;
        interrupt::wait(&self.worker, PollFlags::OUT, Some(self.deadline), || false)?;
        packet::send(&self.worker, &request.encode()?, request.attachment_len()?, data)?;
        interrupt::wait(&self.worker, PollFlags::IN, Some(self.deadline), || false)?;
        let mut buffer = [0; web_protocol::MAX_PACKET];
        let (count, fd) = packet::receive(&self.worker, &mut buffer)?;
        let response = FromPage::decode(&buffer[..count])?;
        response.validate_reply(&request)?;
        let data = packet::read_attachment(fd, response.attachment_len()?)?;
        Ok((response, data))
    }

    fn exercise(&mut self) -> ResultOf<()> {
        #[cfg(feature = "requests")]
        self.configure()?;
        let html = b"<!doctype html><meta charset=utf-8><title>local</title><p>first</p>";
        let commit = ToPage::Commit { id: self.next_id, path: "/local".into(), bytes: html.len().try_into()? };
        println!("Commit: sending {} sealed bytes", html.len());
        let result = self.exchange(commit, Some(html))?;
        #[cfg(not(feature = "live"))]
        if !matches!(result, (FromPage::Failed { reason: web_protocol::Failure::Unsupported, .. }, None)) {
            return Err(format!("unexpected Commit reply {:?}", result.0).into());
        }
        println!("Commit: confined LibWeb UTF-8 prescan passed, {:?}", result.0);
        #[cfg(feature = "live")]
        let checked = self.check_document(result);
        #[cfg(not(feature = "live"))]
        let checked = Ok(());
        self.exchange(ToPage::Stop { id: self.next_id }, None)?;
        checked
    }
}

fn run() -> ResultOf<()> {
    #[cfg(feature = "charged")]
    let leaf = charged::budget()?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let worker = child::Worker::spawn(child::Role::Page)?;
    let mut browser = Browser { worker, deadline, next_id: NonZeroU64::MIN };
    let result = browser.exercise();
    if result.is_err() && Instant::now() >= deadline { return result; }
    if let Err(error) = smol::block_on(browser.worker.finish(deadline)) {
        if let Err(request) = result { eprintln!("page request: {request}"); }
        return Err(error.into());
    }
    result?;
    println!("Stop: acknowledged, worker exited successfully");
    #[cfg(feature = "charged")]
    println!("Trial group peak: {} bytes", charged::peak(&leaf)?);
    Ok(())
}

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    if let Some(arg) = arguments.next() {
        if arguments.next().is_some() {
            eprintln!("engine-page: expected at most one argument");
            return ExitCode::from(2);
        }
        if arg == "--page" {
            return if page().is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
        }
        if arg == "--help" || arg == "-h" {
            println!("Usage: engine-page\nRun the trusted, local LibWeb protocol fixture. Ctrl-C stops the worker.");
            return ExitCode::SUCCESS;
        }
        eprintln!("engine-page: unexpected argument. Try --help.");
        return ExitCode::from(2);
    }
    shell_interrupt::run(|| match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("engine-page: {error}");
            ExitCode::FAILURE
        }
    })
}
