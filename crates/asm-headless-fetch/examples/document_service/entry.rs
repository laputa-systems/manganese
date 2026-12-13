use std::error::Error;
use std::io::{self, Write};
use std::path::Path;

use asm_headless_fetch::network_role::{self, NetworkRole};
use asm_headless_fetch::{InitialPages, NavigationService, StartupTrace, Termination, chrome_request_event};

#[path = "startup.rs"]
mod startup;
#[cfg(feature = "blink-renderer")]
#[path = "renderer.rs"]
mod renderer;

#[cfg(not(test))]
#[unsafe(no_mangle)]
unsafe extern "C" fn main(argc: libc::c_int, argv: *const *const libc::c_char) -> libc::c_int {
    use std::ffi::{CStr, OsString};
    use std::os::unix::ffi::OsStringExt;

    if argc < 1 { return 1; }
    for fd in 0..=2 {
        // SAFETY: F_GETFD checks the inherited descriptor without a pointer argument.
        if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 { return 1; }
    }
    // SAFETY: musl supplies argc live, NUL-terminated strings for the duration of main.
    let args = unsafe { std::slice::from_raw_parts(argv, argc as usize) }.iter().map(|&arg| {
        // SAFETY: each pointer belongs to the startup vector above.
        OsString::from_vec(unsafe { CStr::from_ptr(arg) }.to_bytes().to_vec())
    });
    match run(args) {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(io::stderr(), "Error: {error:?}");
            1
        }
    }
}

fn run(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<(), Box<dyn Error>> {
    network_role::install_broken_pipe_policy()?;
    let argv0 = args.next().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut browser = match startup::Launch::parse(args)? {
        startup::Launch::Browser(browser) => browser,
        #[cfg(feature = "blink-renderer")]
        startup::Launch::Renderer { script } => return Ok(renderer::serve(script)?),
        startup::Launch::Network(relay) => {
            return Ok(network_role::serve_with_inherited_trust_anchor(relay)?);
        }
    };
    asm_headless_fetch::initialize_role_executable(&argv0)?;
    let epoll = rustix::event::epoll::create(rustix::event::epoll::CreateFlags::empty())?;
    rustix::io::fcntl_setfd(&epoll, rustix::io::FdFlags::CLOEXEC)?;
    smol::initialize_stream_reactor_with_epoll(epoll)?;
    smol::retire_idle_threads();
    let termination = Termination::install()?;
    let environment = startup::Environment::read()?;
    let trace_network = environment.trace_network;
    if trace_network && browser.startup_trace.is_some() {
        return Err("MANGANESE_NETWORK_TRACE and --trace-startup cannot both collect one launch".into());
    }
    let mut startup_trace = browser.startup_trace.take().map(StartupTrace::begin);
    let profile = browser.navigation_profile(environment)?;
    let directory = Path::new("/etc/chromium/policies/managed");
    let policy = managed_policy(directory)?;
    let anchor = std::fs::read(&browser.trust_anchor)?;
    let launch_network = browser.network_launcher(anchor, policy.certificates, policy.auth_schemes);
    let role = timed(&mut startup_trace, "NetworkProcessLaunch", || NetworkRole::supervised(launch_network))?;
    let network_process = role.pid();
    let pages = if browser.restore { InitialPages::Restored } else {
        match browser.start_url.take() {
            Some(url) if url.as_str() != "about:blank" => InitialPages::At(url),
            _ => InitialPages::Blank,
        }
    };
    let service = timed(&mut startup_trace, "NavigationServiceStart", || {
        NavigationService::start_browser(browser.debugger, profile, role, pages)
    })?;
    let mut startup_trace = startup_trace.map(|trace| {
        let requests = service.enable_network_diagnostics()
            .ok_or_else(|| io::Error::other("the startup trace needs a network process"))?;
        trace.start_writer(network_process, requests)
    }).transpose()?;
    let _ = writeln!(io::stderr(), "\nDevTools listening on {}", service.debugger_url());
    let trace = if trace_network {
        service.enable_network_diagnostics()
    } else { None };
    if browser.cookie_witness { cookie_cross_site_witness(&service)?; }
    let stopped = service.wait_for_shutdown_or(async {
        termination.requested().await?;
        // The frozen browser writes no startup trace when a signal ends it first.
        if let Some(trace) = startup_trace.take() { trace.abandon(); }
        Ok(())
    });
    drop(startup_trace);
    stopped?;
    if let Some(trace) = trace { write_network_trace(trace.take())?; }
    Ok(())
}

fn timed<T>(trace: &mut Option<StartupTrace>, name: &'static str, step: impl FnOnce() -> T) -> T {
    match trace {
        Some(trace) => trace.span(name, step),
        None => step(),
    }
}

fn cookie_cross_site_witness(service: &NavigationService) -> Result<(), Box<dyn Error>> {
    use asm_headless_fetch::{DocumentResourceRequest, ResourceMode, ResourceRedirectMode, ResourceResponse};
    use net_policy::cors::CredentialsMode;
    use std::time::{Duration, Instant};

    let frame = devtools_endpoint::launch::PAGE_ID;
    let deadline = Instant::now() + Duration::from_secs(15);
    let document = loop {
        if let Some(document) = service.take_completion(frame) { break document; }
        if Instant::now() >= deadline { return Err("cookie witness document did not commit".into()); }
        std::thread::sleep(Duration::from_millis(10));
    };
    document.outcome?;
    for url in ["https://verified.https.test/cookie-same", "https://resource.other.test/cookie-seed",
        "https://resource.other.test/cookie-echo", "https://resource.other.test/cookie-redirect"] {
        let request = DocumentResourceRequest { frame_id: frame.into(), loader_id: document.loader_id.clone(),
            url: url.into(), method: http::Method::GET, headers: http::HeaderMap::new(), body: Vec::new(),
            credentials: CredentialsMode::Include, mode: ResourceMode::NoCors, redirect: ResourceRedirectMode::Follow };
        let response = smol::block_on(service.fetch_document_resource(request, runtime::Deadline::after(Duration::from_secs(5))?))?;
        let same_origin = url.ends_with("/cookie-same");
        if same_origin != matches!(response, ResourceResponse::Readable(_)) {
            return Err(format!("unexpected resource response for {url}: {response:?}").into());
        }
    }
    std::fs::write("/tmp/cookie-cross-site.complete", [])?;
    Ok(())
}

#[derive(Default)]
struct ManagedPolicy {
    auth_schemes: Option<String>,
    certificates: Vec<Vec<u8>>,
}

fn decode_managed_certificate(value: &str) -> Option<Vec<u8>> {
    use base64::{alphabet, engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig}, Engine};
    const DECODER: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true));
    DECODER.decode(value).ok().filter(|der| !der.is_empty())
}

fn managed_policy(directory: &Path) -> io::Result<ManagedPolicy> {
    use serde::Deserialize;
    use serde_json_lenient::{Deserializer, Value};
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(ManagedPolicy::default()),
        Err(error) => return Err(error),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.is_file() { files.push(path); }
    }
    files.sort_unstable();
    let mut policy = ManagedPolicy::default();
    let (mut auth_seen, mut certs_seen) = (false, false);
    for path in files.into_iter().rev() {
        let contents = match std::fs::read(&path) {
            Ok(contents) => contents,
            Err(error) => { eprintln!("{}: {error}", path.display()); continue; }
        };
        let mut json = Deserializer::from_slice(contents.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&contents));
        json.set_ignore_trailing_commas(true);
        json.set_allow_comments(true);
        match Value::deserialize(&mut json).and_then(|value| json.end().map(|()| value)) {
            Ok(Value::Object(values)) => {
                if !auth_seen && let Some(value) = values.get("AuthSchemes") {
                    auth_seen = true;
                    policy.auth_schemes = value.as_str().map(str::to_owned);
                }
                if !certs_seen && let Some(value) = values.get("CACertificates") {
                    certs_seen = true;
                    if let Some(entries) = value.as_array() {
                        policy.certificates = entries.iter().filter_map(|value| value.as_str())
                            .filter_map(decode_managed_certificate).collect();
                    }
                }
                if auth_seen && certs_seen { break; }
            }
            Ok(_) => eprintln!("{}: expected a policy dictionary", path.display()),
            Err(error) => eprintln!("{}: {error}", path.display()),
        }
    }
    Ok(policy)
}

#[cfg(test)]
mod tests {
    use super::{decode_managed_certificate, managed_policy};

    #[test]
    fn managed_certificates_use_chromium_strict_base64() {
        assert_eq!(decode_managed_certificate("AA=="), Some(vec![0]));
        assert_eq!(decode_managed_certificate("AB=="), Some(vec![0]));
        for value in ["AA", "AA==\n", " AA==", "AA===", "AA_="] {
            assert_eq!(decode_managed_certificate(value), None, "{value:?}");
        }
    }

    #[test]
    fn managed_policy_resolves_each_key_from_one_ordered_scan() {
        let directory = std::env::temp_dir().join(format!("manganese-managed-policy-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let result = (|| {
            std::fs::write(directory.join("a.json"), r#"{"AuthSchemes":"basic","CACertificates":["AQ=="]}"#).unwrap();
            std::fs::write(directory.join("b.json"), r#"{"CACertificates":["Ag==","AB==","AQ==\n",5]}"#).unwrap();
            let policy = managed_policy(&directory).unwrap();
            assert_eq!(policy.auth_schemes.as_deref(), Some("basic"));
            assert_eq!(policy.certificates, [vec![2], vec![0]]);
        })();
        std::fs::remove_dir_all(directory).unwrap();
        result
    }
}

fn write_network_trace(mut trace: diagnostics::Batch) -> Result<(), Box<dyn Error>> {
    trace.records.sort_by_key(|record| record.context.time_ns);
    let events = trace.records.iter().map(|record| chrome_request_event(record, "manganese.network"))
        .collect::<io::Result<Vec<_>>>()?;
    if trace.dropped != 0 { eprintln!("network trace dropped {} records", trace.dropped); }
    let mut output = io::stdout().lock();
    serde_json_lenient::to_writer(&mut output, &events)?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}
