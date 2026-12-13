use std::ffi::{CString, c_void};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, IntoRawFd};
use std::os::unix::net::UnixStream;

#[path = "fonts.rs"]
mod fonts;

#[path = "paint.rs"]
mod paint;

#[repr(C)]
struct Navigation {
    url: *const u8,
    mime: *const u8,
    body: *const u8,
    length: usize,
    status: i32,
    loader_id: *const i8,
}

unsafe extern "C" {
    fn manganese_blink_resources(frame: *mut c_void, state: *mut c_void,
        fetch: unsafe extern "C" fn(*mut c_void, bool, *const u8, usize, *mut u8, usize) -> usize);
    fn manganese_blink_run(icu: i32, snapshot: i32, script: bool,
        prepare: Option<unsafe extern "C" fn(*mut c_void, *mut [u8; 32]) -> i32>, host: *mut c_void,
        drive: unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32) -> i32;
    fn manganese_blink_commit(frame: *mut c_void, input: *const Navigation, capture: *mut c_void,
        lifecycle: *mut c_void, output: *mut u8, capacity: usize) -> i32;
    fn manganese_blink_dispatch(frame: *mut c_void, client: u32, id: i32, method: *const i8, data: *const u8,
        length: usize, output: *mut u8, capacity: usize, state: *mut c_void,
        notify: InspectorNotify) -> i32;
    fn manganese_blink_wait(frame: *mut c_void, fd: i32, state: *mut c_void, notify: InspectorNotify) -> bool;
    fn manganese_blink_detach(frame: *mut c_void, client: u32);
    fn manganese_blink_add_script(frame: *mut c_void, client: u32, identifier: *const i8,
        source: *const u8, source_size: usize, world: *const u8, world_size: usize,
        command_line: bool, immediate: bool, state: *mut c_void, notify: InspectorNotify) -> bool;
}

type InspectorNotify = unsafe extern "C" fn(*mut c_void, u32, *const u8, usize) -> bool;

struct Lifecycle {
    url: CString,
    events: Vec<u8>,
    title: Vec<u8>,
}

fn inspector_frame(socket: &mut UnixStream, kind: u8, client: u32, message: &[u8]) -> io::Result<()> {
    let length = u32::try_from(message.len()).map_err(io::Error::other)?;
    socket.write_all(&[kind])?;
    socket.write_all(&client.to_le_bytes())?;
    socket.write_all(&length.to_le_bytes())?;
    socket.write_all(message)
}

unsafe extern "C" fn notify(state: *mut c_void, client: u32, message: *const u8, length: usize) -> bool {
    // SAFETY: dispatch and wait lend the socket for this synchronous callback.
    let socket = unsafe { &mut *state.cast::<UnixStream>() };
    if (1..=32 << 20).contains(&length) && !message.is_null() {
        // SAFETY: Blink provides the message bytes for the duration of the callback.
        let message = unsafe { std::slice::from_raw_parts(message, length) };
        if inspector_frame(socket, 1, client, message).is_ok() { return true; }
    }
    let _ = socket.shutdown(Shutdown::Both);
    false
}

fn asset(name: &std::ffi::CStr, data: &[u8]) -> io::Result<std::fs::File> {
    use rustix::fs::{memfd_create, MemfdFlags};
    let flags = MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | MemfdFlags::NOEXEC_SEAL;
    let mut file = std::fs::File::from(memfd_create(name, flags)?);
    file.write_all(data)?;
    Ok(file)
}

#[derive(Debug)]
pub(super) enum Role {
    Launcher(bool),
    Renderer(bool),
}

struct NamespaceMaps {
    uid: String,
    gid: String,
    script: bool,
}

extern "C" fn exec_renderer(context: *mut c_void) -> i32 {
    // SAFETY: clone copied the launcher's address space with the initialized maps.
    let maps = unsafe { &*context.cast::<NamespaceMaps>() };
    let null = std::ptr::null::<libc::c_char>();
    let args = [c"/proc/self/exe".as_ptr(), c"--type=renderer".as_ptr(),
        if maps.script { null } else { c"--disable-javascript".as_ptr() }, null];
    if write_mapping("/proc/self/setgroups", "deny").is_ok()
        && write_mapping("/proc/self/uid_map", &maps.uid).is_ok()
        && write_mapping("/proc/self/gid_map", &maps.gid).is_ok() {
        // SAFETY: the child installs its own maps before exec. Both pointer lists end in NULL.
        unsafe { libc::execve(args[0], args.as_ptr(), [null].as_ptr()); }
    }
    127
}

fn launch(script: bool) -> io::Result<()> {
    // SAFETY: getuid has no arguments or preconditions.
    let uid = unsafe { libc::getuid() };
    // SAFETY: getgid has no arguments or preconditions.
    let gid = unsafe { libc::getgid() };
    rustix::thread::set_no_new_privs(true)?;
    let mut maps = NamespaceMaps { uid: format!("1000 {uid} 1"), gid: format!("1000 {gid} 1"), script };
    let flags = libc::CLONE_NEWUSER | libc::CLONE_NEWPID | libc::CLONE_NEWNET | libc::SIGCHLD;
    let mut stack = vec![0u128; 65536];
    // SAFETY: the child has a private copy of the aligned downward-growing stack and maps.
    // The single-threaded launcher requests no TID or TLS pointers.
    let pid = unsafe { libc::clone(exec_renderer, stack.as_mut_ptr_range().end.cast(), flags, (&raw mut maps).cast()) };
    if pid < 0 { return Err(io::Error::last_os_error()); }
    supervise(pid)
}

fn supervise(pid: libc::pid_t) -> io::Result<()> {
    use std::time::{Duration, Instant};
    // POLLHUP is unconditional. Watching POLLIN would spin on the renderer's requests.
    let mut watch = libc::pollfd { fd: libc::STDIN_FILENO, events: 0, revents: 0 };
    let mut deadline = None;
    let mut killed = false;
    let mut raw = 0;
    loop {
        let status = if killed { std::ptr::null_mut() } else { &raw mut raw };
        // SAFETY: pid identifies our child and status is null or points to writable storage.
        match unsafe { libc::waitpid(pid, status, libc::WNOHANG) } {
            -1 => {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted { continue; }
                return Err(error);
            }
            0 => (),
            _ if killed => return Ok(()),
            _ => break,
        }
        if let Some(end) = deadline {
            if !killed && Instant::now() >= end {
                // SAFETY: the unreaped PID belongs to our namespace init, even if it just exited.
                if unsafe { libc::kill(pid, libc::SIGKILL) } < 0 {
                    return Err(io::Error::last_os_error());
                }
                killed = true;
            }
            let _ = rustix::thread::nanosleep(&rustix::time::Timespec { tv_sec: 0, tv_nsec: 2_000_000 });
        } else {
            // SAFETY: watch is one writable pollfd and remains live throughout poll.
            let ready = unsafe { libc::poll(&raw mut watch, 1, 250) };
            if ready > 0 || (ready < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted) {
                deadline = Some(Instant::now() + Duration::from_millis(300));
            }
        }
    }
    use std::os::unix::process::ExitStatusExt;
    let status = std::process::ExitStatus::from_raw(raw);
    if !status.success() { return Err(io::Error::other(format!("renderer exited with {status}"))); }
    Ok(())
}

fn write_mapping(path: &str, value: &str) -> io::Result<()> {
    let fd = rustix::fs::open(path, rustix::fs::OFlags::WRONLY, rustix::fs::Mode::empty())?;
    std::fs::File::from(fd).write_all(value.as_bytes())
}

fn confine() -> io::Result<()> {
    fonts::prepare()?;
    let mut instructions = sandbox::Role::Renderer.filter(std::process::id());
    let program = libc::sock_fprog {
        len: u16::try_from(instructions.len()).map_err(io::Error::other)?,
        filter: instructions.as_mut_ptr(),
    };
    // SAFETY: the kernel copies the program and its live instruction slice synchronously.
    let result = unsafe { libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER,
        libc::SECCOMP_FILTER_FLAG_TSYNC, &raw const program) };
    if result < 0 { return Err(io::Error::last_os_error()); }
    if result != 0 { return Err(io::Error::other(format!("unsynchronized renderer thread {result}"))); }
    Ok(())
}

pub(super) fn serve(role: Role) -> io::Result<()> {
    let script = match role {
        Role::Launcher(script) => return launch(script),
        Role::Renderer(script) => script,
    };
    if std::process::id() != 1 { return Err(io::Error::other("expected renderer PID namespace")); }
    let icu = asset(c"icu", include_bytes!(env!("BLINK_ICU_DATA")))?;
    let snapshot = asset(c"snapshot", include_bytes!(env!("BLINK_V8_SNAPSHOT")))?;
    let mut socket = services::Channel::attach_stdin()?.into_stream();
    // SAFETY: Blink owns the two descriptors and borrows the socket until it returns.
    let code = unsafe { manganese_blink_run(icu.into_raw_fd(), snapshot.into_raw_fd(), script, Some(prepare),
        (&raw mut socket).cast(), drive) };
    if code != 0 { return Err(io::Error::other(format!("Blink renderer exited with {code}"))); }
    Ok(())
}

unsafe extern "C" fn prepare(host: *mut c_void, frame_id: *mut [u8; 32]) -> i32 {
    // SAFETY: serve lends the live socket exclusively for this synchronous callback.
    let socket = unsafe { &mut *host.cast::<UnixStream>() };
    // SAFETY: the bridge lends an initialized, writable 32-byte array disjoint from the socket.
    let frame_id = unsafe { &mut *frame_id };
    let mut prepare = || -> io::Result<bool> {
        confine()?;
        socket.write_all(&[1])?;
        if Reader(socket).read(&mut frame_id[..1])? == 0 { return Ok(false); }
        Reader(socket).read_exact(&mut frame_id[1..])?;
        Ok(true)
    };
    match prepare() {
        Ok(ready) => i32::from(ready),
        Err(error) => { eprintln!("renderer: {error}"); -1 }
    }
}

unsafe extern "C" fn drive(host: *mut c_void, frame: *mut c_void) -> i32 {
    // SAFETY: serve lends its live socket to this synchronous callback.
    let socket = unsafe { &mut *host.cast::<UnixStream>() };
    match run(socket, frame) {
        Ok(()) => 0,
        Err(error) => { eprintln!("renderer: {error}"); 1 }
    }
}

#[unsafe(no_mangle)]
extern "C" fn manganese_blink_host_observe(_: *mut c_void, _: u32, _: *const u8, _: usize) -> i32 {
    1
}

#[unsafe(no_mangle)]
unsafe extern "C" fn manganese_blink_lifecycle(state: *mut c_void, kind: u32, url: *const u8, length: usize) -> i32 {
    // SAFETY: commit supplies its exclusive lifecycle borrow and lends the string bytes for this callback.
    let lifecycle = unsafe { &mut *state.cast::<Lifecycle>() };
    if url.is_null() || length > 1 << 20 { return 1; }
    // SAFETY: the bridge lends a string buffer with at least length readable bytes.
    let bytes = unsafe { std::slice::from_raw_parts(url, length) };
    if kind == 5 && lifecycle.events == [1, 2] {
        lifecycle.title.extend_from_slice(bytes);
        return 0;
    }
    if bytes != lifecycle.url.as_bytes() || lifecycle.events.len() >= 2 ||
        kind != lifecycle.events.len() as u32 + 1 { return 1; }
    lifecycle.events.push(kind as u8);
    0
}

struct Reader<'a>(&'a UnixStream);

impl Read for Reader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        Ok(rustix::io::retry_on_intr(|| rustix::io::read(self.0, &mut *buffer))?)
    }
}

fn field(socket: &mut UnixStream, limit: usize) -> io::Result<Vec<u8>> {
    let mut size = [0; 4];
    Reader(socket).read_exact(&mut size)?;
    let size = u32::from_le_bytes(size) as usize;
    if size > limit { return Err(io::Error::other("renderer field too large")); }
    let mut bytes = vec![0; size];
    Reader(socket).read_exact(&mut bytes)?;
    Ok(bytes)
}

fn word(socket: &mut UnixStream) -> io::Result<[u8; 4]> {
    let mut word = [0; 4];
    Reader(socket).read_exact(&mut word)?;
    Ok(word)
}

fn add_script(socket: &mut UnixStream, frame: *mut c_void, owner: u32, immediate: bool) -> io::Result<u32> {
    let identifier = u32::from_le_bytes(word(socket)?);
    let name = CString::new(identifier.to_string())?;
    let mut command_line = [0];
    Reader(socket).read_exact(&mut command_line)?;
    let source = field(socket, 1 << 20)?;
    let world = field(socket, 1 << 20)?;
    // SAFETY: drive owns the frame and lends the buffers and socket only during registration.
    if !unsafe { manganese_blink_add_script(frame, owner, name.as_ptr(), source.as_ptr(), source.len(),
        world.as_ptr(), world.len(), command_line[0] == 1, immediate, std::ptr::from_mut(socket).cast(), notify) } {
        return Err(io::Error::other("Blink rejected a document script"));
    }
    Ok(identifier)
}

unsafe extern "C" fn fetch(state: *mut c_void, css: bool, url: *const u8, length: usize,
    output: *mut u8, capacity: usize) -> usize {
    let Ok(size) = u16::try_from(length) else { return 0; };
    // SAFETY: commit lends its socket exclusively until the factory detaches.
    let socket = unsafe { &mut *state.cast::<UnixStream>() };
    // SAFETY: the factory borrows the URL and a disjoint output allocation during fetch.
    let url = unsafe { std::slice::from_raw_parts(url, length) };
    let result = socket.write_all(&[if css { 3 } else { 4 }])
        .and_then(|()| socket.write_all(&size.to_le_bytes()))
        .and_then(|()| socket.write_all(url))
        .and_then(|()| field(socket, capacity));
    let Ok(body) = result else { return 0; };
    // SAFETY: field rejects lengths larger than the borrowed buffer.
    unsafe { std::ptr::copy_nonoverlapping(body.as_ptr(), output, body.len()) };
    body.len()
}

fn run(socket: &mut UnixStream, frame: *mut c_void) -> io::Result<()> {
    let status = i32::from_le_bytes(word(socket)?);
    let loader_id = CString::new(field(socket, 32)?)?;
    let url = CString::new(field(socket, 65535)?)?;
    let mime = CString::new(field(socket, 8192)?)?;
    let body = field(socket, 64 << 20)?;
    let overrides = u32::from_le_bytes(word(socket)?);
    if overrides > 4096 { return Err(io::Error::other("too many renderer overrides")); }
    let mut reply = vec![0; 32 << 20];
    for _ in 0..overrides {
        let owner = u32::from_le_bytes(word(socket)?);
        let message = field(socket, 32 << 10)?;
        let request: serde_json_lenient::Value = serde_json_lenient::from_slice(&message).map_err(io::Error::other)?;
        let id = request["id"].as_i64().and_then(|id| i32::try_from(id).ok())
            .ok_or_else(|| io::Error::other("missing renderer override call ID"))?;
        let method = match request["method"].as_str() {
            Some("Network.setUserAgentOverride") => c"Network.setUserAgentOverride",
            Some("Emulation.setDeviceMetricsOverride") => c"Emulation.setDeviceMetricsOverride",
            _ => return Err(io::Error::other("invalid renderer override")),
        };
        // SAFETY: drive owns the frame and each buffer remains valid throughout the synchronous call.
        let count = unsafe { manganese_blink_dispatch(frame, owner, id, method.as_ptr(),
            message.as_ptr(), message.len(), reply.as_mut_ptr(), reply.len(), std::ptr::null_mut(), ignore_notification) };
        if count <= 0 { return Err(io::Error::other("no renderer override response")); }
        let result: serde_json_lenient::Value = serde_json_lenient::from_slice(&reply[..count as usize]).map_err(io::Error::other)?;
        if let Some(error) = result.get("error") {
            eprintln!("renderer override rejected: {error}");
        }
    }
    let scripts = u32::from_le_bytes(word(socket)?);
    if scripts > 4096 { return Err(io::Error::other("too many document scripts")); }
    for _ in 0..scripts {
        let owner = u32::from_le_bytes(word(socket)?);
        add_script(socket, frame, owner, false)?;
    }
    let mut lifecycle = Lifecycle { url, events: Vec::new(), title: Vec::new() };
    let input = Navigation { url: lifecycle.url.as_ptr().cast(), mime: mime.as_ptr().cast(), body: body.as_ptr(),
        length: body.len(), status, loader_id: loader_id.as_ptr() };
    // SAFETY: the factory detaches before commit returns, while socket is still borrowed.
    unsafe { manganese_blink_resources(frame, std::ptr::from_mut(socket).cast(), fetch) };
    // SAFETY: drive owns the frame borrow and all navigation buffers outlive the synchronous commit.
    let status = unsafe { manganese_blink_commit(frame, &input, std::ptr::null_mut(),
        (&raw mut lifecycle).cast(), std::ptr::null_mut(), 0) };
    if status != 0 || lifecycle.events != [1, 2] { return Err(io::Error::other("incomplete Blink lifecycle")); }
    socket.write_all(&lifecycle.events)?;
    socket.write_all(&(lifecycle.title.len() as u32).to_le_bytes())?;
    socket.write_all(&lifecycle.title)?;
    loop {
        // SAFETY: wait borrows the frame and socket synchronously and stops watching before returning.
        if !unsafe { manganese_blink_wait(frame, socket.as_raw_fd(), std::ptr::from_mut(socket).cast(), notify) } {
            return Err(io::Error::other("inspector notification failed"));
        }
        let mut kind = [0];
        if Reader(socket).read(&mut kind)? == 0 { return Ok(()); }
        let client = u32::from_le_bytes(word(socket)?);
        match kind[0] {
            0 => (),
            1 => {
                // SAFETY: drive owns the live frame until the socket loop returns.
                unsafe { manganese_blink_detach(frame, client) };
                continue;
            }
            2 => {
                let id = i32::from_le_bytes(word(socket)?);
                let identifier = add_script(socket, frame, client, true)?;
                let response = format!(r#"{{"id":{id},"result":{{"identifier":"{identifier}"}}}}"#);
                inspector_frame(socket, 0, client, response.as_bytes())?;
                continue;
            }
            _ => return Err(io::Error::other("invalid renderer request")),
        }
        let id = i32::from_le_bytes(word(socket)?);
        let method = CString::new(field(socket, 128)?)?;
        let data = field(socket, 32 << 20)?;
        if method.as_bytes() == b"Page.captureScreenshot" {
            // SAFETY: drive holds the live frame exclusively until the socket loop returns.
            let response = unsafe { paint::capture(frame, id, &data) }?;
            inspector_frame(socket, 0, client, &response)?;
            continue;
        }
        // SAFETY: the session borrows the inputs and socket during dispatch and writes at most reply.len() bytes.
        let count = unsafe { manganese_blink_dispatch(frame, client, id, method.as_ptr(),
            data.as_ptr(), data.len(), reply.as_mut_ptr(), reply.len(),
            std::ptr::from_mut(socket).cast(), notify) };
        if count <= 0 { return Err(io::Error::other("no inspector response")); }
        inspector_frame(socket, 0, client, &reply[..count as usize])?;
    }
}

unsafe extern "C" fn ignore_notification(_: *mut c_void, _: u32, _: *const u8, _: usize) -> bool { true }
