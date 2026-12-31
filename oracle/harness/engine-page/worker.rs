//! Serves a single document over the browser's page channel.
use std::io;
use web_protocol::{FromPage, ToPage};

#[cfg(feature = "charged")]
use crate::charged;
use crate::{child, packet};

#[cfg(feature = "live")]
#[path = "live.rs"]
mod live;
#[cfg(feature = "embedded")]
#[path = "dedicated.rs"]
pub(crate) mod dedicated;
#[cfg(feature = "embedded")]
#[path = "page_entropy.rs"]
mod page_entropy;
#[cfg(all(test, feature = "embedded"))]
#[path = "publication_depth.rs"]
mod publication_depth;

pub(crate) type Reply = (FromPage, Option<Vec<u8>>);

// AK/Rust/src/slice.rs, Span<'_, u8>. The lifetime marker has no storage.
#[repr(C)]
struct Span {
    data: *const u8,
    size: usize,
}

#[cfg_attr(not(feature = "embedded"), link(name = "lagom-web"))]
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

#[repr(u8)]
enum DocumentEncoding {
    Utf8 = 0,
    #[cfg(all(feature = "requests", feature = "embedded"))]
    Windows1250 = 1,
    #[cfg(all(feature = "requests", feature = "embedded"))]
    Iso8859_15 = 2,
    #[cfg(all(feature = "requests", feature = "embedded"))]
    Windows1252 = 3,
}

fn document_encoding(html: &[u8]) -> Option<DocumentEncoding> {
    match prescan(html) {
        Some(b"UTF-8") => {}
        None if cfg!(feature = "requests") => {}
        #[cfg(all(feature = "requests", feature = "embedded"))]
        Some(b"windows-1250") if html.is_ascii() => return Some(DocumentEncoding::Windows1250),
        #[cfg(all(feature = "requests", feature = "embedded"))]
        Some(b"windows-1252") if html.is_ascii() => return Some(DocumentEncoding::Windows1252),
        #[cfg(all(feature = "requests", feature = "embedded"))]
        Some(b"ISO-8859-15") if html.is_ascii() => return Some(DocumentEncoding::Iso8859_15),
        _ => return None,
    }
    std::str::from_utf8(html).ok().map(|_| DocumentEncoding::Utf8)
}

#[cfg(feature = "embedded")]
#[repr(u8)]
enum ResourceExit {
    SeedFailure = 70,
    MissingSeed = 71,
    GeneratorUnavailable = 72,
    RenderStack = 73,
}

#[cfg(feature = "embedded")]
impl ResourceExit {
    fn terminate(self) -> ! {
        // SAFETY: only the dedicated page process calls this at a non-unwinding
        // callback boundary. Its borrowed VM cannot run exit handlers safely.
        // The browser reaps the child and owns its descriptors and charge group.
        unsafe { libc::_exit(i32::from(self as u8)) }
    }
}

#[cfg(feature = "embedded")]
pub(crate) fn embedded(entry: fn() -> io::Result<()>) -> std::process::ExitCode {
    if let Err(error) = page_entropy::seed() {
        eprintln!("could not seed the page generator: {error}");
        return std::process::ExitCode::from(ResourceExit::SeedFailure as u8);
    }
    match entry() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(_) => std::process::ExitCode::FAILURE,
    }
}

// SAFETY: the embedded page role supplies the only definition. AK requires a
// random word on success and cannot propagate an error from this callback.
#[cfg(feature = "embedded")]
#[unsafe(no_mangle)]
extern "C" fn manganese_page_random_word() -> u64 {
    match page_entropy::random_word() {
        Ok(word) => word,
        Err(reason) => reason.terminate(),
    }
}

// SAFETY: the embedded page role supplies the only definition. A render call with
// borrowed VM cells cannot unwind over the FFI or fall back to another thread.
#[cfg(feature = "embedded")]
#[unsafe(no_mangle)]
extern "C" fn manganese_page_out_of_stack() -> ! {
    ResourceExit::RenderStack.terminate()
}

fn restrict() -> io::Result<()> {
    let bytes = web_protocol::MAX_DOM.max(4 * web_protocol::MAX_PIXELS);
    #[cfg(not(feature = "charged"))]
    child::restrict(sandbox::page_filter(), 12, bytes as u64)?;
    #[cfg(feature = "charged")]
    charged::restrict(bytes as u64)?;
    if !matches!(std::fs::File::open("/"), Err(e) if e.raw_os_error() == Some(libc::EPERM)) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

#[cfg(feature = "embedded")]
#[path = "frame.rs"]
mod frame;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Root {
    Top,
    #[cfg(feature = "embedded")]
    Frame,
}

pub(crate) fn run() -> io::Result<()> { run_page(Root::Top) }

pub(crate) fn run_page(root: Root) -> io::Result<()> {
    #[cfg(not(feature = "live"))]
    let _ = root;
    let socket = child::channel()?;
    #[cfg(feature = "embedded")]
    rustix::thread::disable_transparent_huge_pages(true)?;
    #[cfg(feature = "live")]
    let host = live::Host::initialize(root)?;
    restrict()?;
    #[cfg(feature = "requests")]
    let mut host = host;
    #[cfg(feature = "requests")]
    let (request, data) = host.prepare(&socket)?;
    #[cfg(not(feature = "requests"))]
    let (request, data) = packet::request(&socket)?;
    let (ToPage::Commit { .. }, Some(html)) = (&request, data) else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let bare = b"<p>no label";
    if prescan(bare).is_some() || prescan(b"<meta charset=utf-8>") != Some(b"UTF-8")
        || document_encoding(bare).is_some() != cfg!(feature = "requests")
        || document_encoding(b"<meta charset=windows-1252>").is_some() != cfg!(all(feature = "requests", feature = "embedded"))
        || document_encoding(b"<meta charset=windows-1252>\xc3\xa9").is_some()
        || document_encoding(b"<meta charset=utf-8>\xff").is_some() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let Some(encoding) = document_encoding(&html) else {
        #[cfg(feature = "live")]
        drop(host);
        let reply = FromPage::Failed { id: request.id(), reason: web_protocol::Failure::Unsupported };
        return packet::reply(&socket, &reply, None);
    };
    #[cfg(feature = "live")]
    { host.serve(&socket, request, &html, encoding) }
    #[cfg(not(feature = "live"))]
    {
        let _ = encoding;
        let id = request.id();
        packet::reply(&socket, &FromPage::Failed { id, reason: web_protocol::Failure::Unsupported }, None)?;
        match packet::request(&socket)? {
            (ToPage::Stop { id: next }, None) if next > id =>
                packet::reply(&socket, &FromPage::Stopped { id: next }, None),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}
