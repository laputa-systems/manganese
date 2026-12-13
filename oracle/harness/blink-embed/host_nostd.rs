#![cfg_attr(not(feature = "std"), no_std)]

#[path = "../blink-script-host/observer.rs"]
mod observer;

use core::ffi::{CStr, c_void};
use core::ptr::NonNull;

static ICU_DATA: &[u8] = include_bytes!(env!("BLINK_ICU_DATA"));
static V8_SNAPSHOT: &[u8] = include_bytes!(env!("BLINK_V8_SNAPSHOT"));

#[repr(C)]
struct NavigationInput {
    url: *const u8,
    mime: *const u8,
    body: *const u8,
    body_size: usize,
    status: i32,
    loader_id: *const u8,
}

unsafe extern "C" {
    #[cfg(feature = "std")]
    safe fn manganese_blink_in_brp_pool(address: usize) -> bool;
    fn manganese_blink_run(icu_fd: i32, snapshot_fd: i32, enable_script: bool,
        prepare: Option<unsafe extern "C" fn(*mut c_void, *mut [u8; 32]) -> i32>, host: *mut c_void,
        drive: unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32) -> i32;
    fn manganese_blink_commit(frame: *mut c_void, navigation: *const NavigationInput, capture: *mut c_void,
        lifecycle: *mut c_void, output: *mut u8, capacity: usize) -> i32;
    fn memfd_create(name: *const core::ffi::c_char, flags: core::ffi::c_uint) -> i32;
    fn close(fd: i32) -> i32;
    fn read(fd: i32, buffer: *mut c_void, length: usize) -> isize;
    fn write(fd: i32, buffer: *const c_void, length: usize) -> isize;
}

enum Documents<'a> {
    Baseline,
    Script,
    Navigation(&'a CStr, &'a CStr),
    Session,
    SessionEvents,
    SessionScript,
}

fn input(buffer: &mut [u8]) -> Result<usize, ()> {
    // SAFETY: stdin is inherited; the mutable slice covers the entire requested length.
    usize::try_from(unsafe { read(0, buffer.as_mut_ptr().cast(), buffer.len()) }).map_err(|_| ())
}

fn fill(mut buffer: &mut [u8]) -> Result<(), ()> {
    while !buffer.is_empty() {
        let received = input(buffer)?;
        if received == 0 { return Err(()); }
        buffer = buffer.get_mut(received..).ok_or(())?;
    }
    Ok(())
}

fn write_all(fd: i32, mut bytes: &[u8]) -> Result<(), ()> {
    while !bytes.is_empty() {
        // SAFETY: the initialized slice remains readable until write returns.
        let sent = unsafe { write(fd, bytes.as_ptr().cast(), bytes.len()) };
        if sent <= 0 { return Err(()); }
        bytes = bytes.get(sent as usize..).ok_or(())?;
    }
    Ok(())
}

fn output(bytes: &[u8]) -> Result<(), ()> { write_all(1, bytes) }

struct EmbeddedFile(i32);

impl EmbeddedFile {
    fn new(name: &CStr, bytes: &[u8]) -> Result<Self, ()> {
        const MFD_CLOEXEC: core::ffi::c_uint = 1;
        const MFD_NOEXEC_SEAL: core::ffi::c_uint = 8;
        // SAFETY: name is a live C string and the flags are Linux memfd flags.
        let fd = unsafe { memfd_create(name.as_ptr(), MFD_CLOEXEC | MFD_NOEXEC_SEAL) };
        if fd < 0 { return Err(()); }
        let file = Self(fd);
        write_all(file.0, bytes)?;
        Ok(file)
    }

    fn into_raw(self) -> i32 {
        core::mem::ManuallyDrop::new(self).0
    }
}

impl Drop for EmbeddedFile {
    fn drop(&mut self) {
        // SAFETY: this descriptor remains exclusively owned until into_raw.
        unsafe { close(self.0) };
    }
}

struct Frame(NonNull<c_void>);

struct Lifecycle<'a> {
    url: &'a [u8],
    events: [u32; 8],
    count: usize,
}

/// Records a callback for the current document during a synchronous commit.
///
/// # Safety
/// The bridge supplies the live capture and a readable URL for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn manganese_blink_lifecycle(state: *mut c_void, kind: u32, url: *const u8, length: usize) -> i32 {
    if state.is_null() || url.is_null() || length > 65535 || !matches!(kind, 1 | 2) { return 1; }
    // SAFETY: the bridge passes the exclusively borrowed live Lifecycle for this synchronous call.
    let capture = unsafe { &mut *state.cast::<Lifecycle<'_>>() };
    // SAFETY: the bridge's std::string owns length readable URL bytes during the call.
    let actual = unsafe { core::slice::from_raw_parts(url, length) };
    if actual != capture.url { return 1; }
    let Some(slot) = capture.events.get_mut(capture.count) else { return 1; };
    *slot = kind;
    capture.count += 1;
    0
}

fn commit(frame: &mut Frame, navigation: Option<NavigationInput>, script: bool, framed: bool, events: bool) -> Result<(), ()> {
    let mut capture = observer::Capture::new();
    let state = if script { capture.as_context() } else { core::ptr::null_mut() };
    let mut lifecycle = if events {
        let doc = navigation.as_ref().ok_or(())?;
        // SAFETY: the session validates and terminates the URL and keeps its buffer alive during commit.
        let url = unsafe { CStr::from_ptr(doc.url.cast()) }.to_bytes();
        Some(Lifecycle { url, events: [0; 8], count: 0 })
    } else { None };
    let lifecycle_ptr = lifecycle.as_mut().map_or(core::ptr::null_mut(), |value| (value as *mut Lifecycle<'_>).cast());
    let mut result = [0; 1024];
    // SAFETY: drive owns the frame borrow. All buffers and both captures outlive this synchronous call.
    let count = unsafe { manganese_blink_commit(frame.0.as_ptr(), navigation.as_ref().map_or(core::ptr::null(), |doc| doc), state,
        lifecycle_ptr, result.as_mut_ptr(), result.len()) };
    let count = usize::try_from(count).map_err(|_| ())?;
    if count == 0 || count > result.len() || (script && !capture.valid()) { return Err(()); }
    let mut event_text = [0; 128];
    let mut event_size = 0;
    if let Some(lifecycle) = lifecycle {
        if lifecycle.count == 0 { return Err(()); }
        for kind in lifecycle.events.get(..lifecycle.count).ok_or(())? {
            let name = match kind { 1 => b"DOMContentLoaded".as_slice(), 2 => b"load".as_slice(), _ => return Err(()) };
            if event_size != 0 {
                *event_text.get_mut(event_size).ok_or(())? = b',';
                event_size += 1;
            }
            event_text.get_mut(event_size..event_size + name.len()).ok_or(())?.copy_from_slice(name);
            event_size += name.len();
        }
    }
    let total = count + if events { 1 + event_size } else { 0 };
    if total > result.len() { return Err(()); }
    if framed { output(&(total as u32).to_le_bytes())?; }
    output(result.get(..count).ok_or(())?)?;
    if events { output(b"\n")?; output(event_text.get(..event_size).ok_or(())?)?; }
    Ok(())
}

fn session(frame: &mut Frame, events: bool) -> Result<(), ()> {
    let mut url = [0; 65536];
    let mut mime = [0; 8192];
    let mut body = [0; 65536];
    loop {
        let mut lengths = [0; 12];
        let received = input(&mut lengths)?;
        if received == 0 { return Ok(()); }
        fill(lengths.get_mut(received..).ok_or(())?)?;
        let [url_size, mime_size, body_size] = lengths.as_chunks::<4>().0 else { return Err(()); };
        let (url_len, mime_len, body_len) = (u32::from_le_bytes(*url_size) as usize,
            u32::from_le_bytes(*mime_size) as usize, u32::from_le_bytes(*body_size) as usize);
        if url_len == 0 || url_len >= url.len() || mime_len == 0 || mime_len >= mime.len() || body_len > body.len() { return Err(()); }
        let url_bytes = url.get_mut(..url_len).ok_or(())?;
        fill(url_bytes)?;
        if url_bytes.iter().any(|byte| *byte == 0) { return Err(()); }
        let mime_bytes = mime.get_mut(..mime_len).ok_or(())?;
        fill(mime_bytes)?;
        if mime_bytes.iter().any(|byte| *byte == 0) { return Err(()); }
        fill(body.get_mut(..body_len).ok_or(())?)?;
        url[url_len] = 0;
        mime[mime_len] = 0;
        let document = NavigationInput { url: url.as_ptr(), mime: mime.as_ptr(), body: body.as_ptr(), body_size: body_len, status: 200, loader_id: core::ptr::null() };
        commit(frame, Some(document), false, true, events)?;
    }
}

#[cfg(feature = "std")]
fn report_rust_allocator(phase: &str) -> std::io::Result<()> {
    use std::io::Write;

    let allocation = Box::new([0u8; 64]);
    let in_pool = manganese_blink_in_brp_pool(allocation.as_ptr().addr());
    writeln!(std::io::stderr(), "blink allocator: Rust Box in BackupRefPtr pool {phase} = {in_pool}")
}

unsafe extern "C" fn drive(host: *mut c_void, frame: *mut c_void) -> i32 {
    let Some(frame) = NonNull::new(frame) else { return 1; };
    #[cfg(feature = "std")]
    if report_rust_allocator("with live frame").is_err() { return 1; }
    let mut frame = Frame(frame);
    // SAFETY: the bridge calls back on the main thread with main's live Documents and one live frame.
    let docs = unsafe { &*host.cast::<Documents<'_>>() };
    let result = match docs {
        Documents::Session => session(&mut frame, false),
        Documents::SessionEvents | Documents::SessionScript => session(&mut frame, true),
        Documents::Navigation(url, mime) => {
            let mut body = [0; 65536];
            let mut size = 0;
            loop {
                if size == body.len() { return 1; }
                let Some(rest) = body.get_mut(size..) else { return 1; };
                match input(rest) {
                    Ok(0) => break,
                    Ok(count) => size += count,
                    Err(()) => return 1,
                }
            }
            let doc = NavigationInput { url: url.as_ptr().cast(), mime: mime.as_ptr().cast(), body: body.as_ptr(), body_size: size, status: 200, loader_id: core::ptr::null() };
            commit(&mut frame, Some(doc), false, false, false)
        }
        Documents::Baseline | Documents::Script => commit(&mut frame, None, matches!(docs, Documents::Script), false, false),
    };
    i32::from(result.is_err())
}

#[cfg(feature = "std")]
fn main() -> std::process::ExitCode {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    if report_rust_allocator("before role selection").is_err() { return std::process::ExitCode::FAILURE; }
    let args: Vec<_> = std::env::args_os()
        .map(|arg| CString::new(arg.as_bytes()).expect("Unix arguments cannot contain NUL"))
        .collect();
    let argv: Vec<_> = args.iter().map(|arg| arg.as_ptr().cast()).collect();
    // SAFETY: args owns every terminated string and argv stays live throughout the call.
    let status = unsafe { run(argv.len() as i32, argv.as_ptr()) };
    std::process::ExitCode::from(status as u8)
}

/// Runs the Blink frame on the main thread.
///
/// # Safety
/// The C runtime supplies `argc` readable argument pointers to live NUL-terminated strings.
#[cfg_attr(not(feature = "std"), unsafe(export_name = "main"))]
pub unsafe extern "C" fn run(argc: i32, argv: *const *const u8) -> i32 {
    if argv.is_null() || argc < 1 { return 1; }
    // SAFETY: the runtime guarantees argc argument pointers and their NUL-terminated contents.
    let args = unsafe { core::slice::from_raw_parts(argv, argc as usize) };
    // SAFETY: the caller guarantees every argument is a live C string.
    let arg = |ptr: &*const u8| unsafe { CStr::from_ptr((*ptr).cast()) };
    let mut documents = match &args[1..] {
        [] => Documents::Baseline,
        [mode] if arg(mode).to_bytes() == b"--script" => Documents::Script,
        [mode] if arg(mode).to_bytes() == b"--session" => Documents::Session,
        [mode] if arg(mode).to_bytes() == b"--session-events" => Documents::SessionEvents,
        [mode] if arg(mode).to_bytes() == b"--session-script" => Documents::SessionScript,
        [mode, url, mime] if arg(mode).to_bytes() == b"--navigation" => Documents::Navigation(arg(url), arg(mime)),
        _ => return 1,
    };
    let Ok(icu) = EmbeddedFile::new(c"manganese-icu", ICU_DATA) else { return 1; };
    let Ok(snapshot) = EmbeddedFile::new(c"manganese-v8-snapshot", V8_SNAPSHOT) else { return 1; };
    // SAFETY: the bridge owns both descriptors and synchronously drives documents before releasing its frame.
    unsafe { manganese_blink_run(icu.into_raw(), snapshot.into_raw(), matches!(documents, Documents::Script | Documents::SessionScript),
        None, (&raw mut documents).cast(), drive) }
}
