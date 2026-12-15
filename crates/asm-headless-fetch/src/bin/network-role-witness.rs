use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use asm_headless_fetch::{ConnectionCounter, NavigationProfile, NavigationService};
use asm_headless_fetch::test_support::{fixture_tls, rsa_fixture_tls};
use asm_headless_fetch::network_role::{self, NetworkRole};
use tls_client::{BrowserTls, CertificatePolicy, TrustEntry, TrustKind};

fn main() -> io::Result<()> {
    network_role::install_broken_pipe_policy()?;
    let mut args = std::env::args().skip(1);
    let mode = args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing witness mode"))?;
    if mode == "--verify-stack-guard" && args.next().is_none() { return verify_stack_guard(); }
    let address = args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing relay address or request frame"))?;
    if mode == "--inspect-h2-request" && args.next().is_none() { return inspect_h2_request(&address); }
    let relay = address.parse::<SocketAddr>().map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    match mode.as_str() {
        "--native-document" => {
            let [anchor, url]: [String; 2] = args.by_ref().take(2).collect::<Vec<_>>().try_into()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "expected trust anchor and document URL"))?;
            let user_agent = args.next();
            if args.next().is_some() { return Err(io::Error::other("unexpected native document argument")); }
            native_document(relay, &anchor, &url, user_agent)
        }
        "--network-role" => match args.next().as_deref() {
            None => network_role::serve(relay, fixture_tls()),
            Some("--bootstrap-anchor") => match args.next().as_deref() {
                None => network_role::serve_with_inherited_trust_anchor(relay),
                Some("--verify-time") => {
                    let raw = args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing verify time"))?;
                    if args.next().is_some() { return Err(io::Error::new(io::ErrorKind::InvalidInput, "unexpected network role argument")); }
                    let time = raw.parse::<i64>().map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
                    network_role::serve_with_inherited_trust_anchor_at(relay, time)
                }
                _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "unexpected network role argument")),
            },
            _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "unexpected network role argument")),
        },
        "--network-role-rsa" if args.next().is_none() => network_role::serve(relay, rsa_fixture_tls()),
        "--browser-local" | "--browser-process" | "--download-profile-local" | "--download-profile-process" => {
            let directory = PathBuf::from(args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing profile path"))?);
            let location = PathBuf::from(args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing cache or download path"))?);
            let mut manual_resume = false;
            let mut trust_root = None;
            while let Some(argument) = args.next() {
                match argument.as_str() {
                    "--manual-resume" if mode.starts_with("--download-profile-") && !manual_resume => manual_resume = true,
                    "--trust-root" if mode.starts_with("--download-profile-") && trust_root.is_none() => {
                        trust_root = Some(PathBuf::from(args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing trust root"))?));
                    }
                    _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "unexpected browser argument")),
                }
            }
            let endpoint = SocketAddr::from(([127, 0, 0, 1], 0));
            let local = || Arc::new(ConnectionCounter::default());
            let local_trust = trust_root.as_ref().map(std::fs::read).transpose()?;
            let process = || -> io::Result<NetworkRole> {
                let mut command = Command::new(std::env::current_exe()?);
                command.arg("--network-role").arg(relay.to_string()).arg("--bootstrap-anchor");
                NetworkRole::spawn_with_trust_anchor(command, local_trust.as_deref().unwrap_or(include_bytes!("../../data/root.der")))
            };
            let profile = NavigationProfile { directory, disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
            let service = match mode.as_str() {
                "--browser-local" => NavigationService::start_with_profile_storage(endpoint, relay, local(), fixture_tls,
                    NavigationProfile { disk_cache_root: Some(location), ..profile }),
                "--browser-process" => NavigationService::start_with_profile_and_network_role(endpoint,
                    NavigationProfile { disk_cache_root: Some(location), ..profile }, process()?),
                "--download-profile-local" => NavigationService::start_with_profile_and_download_directory(endpoint, relay, local(),
                    move || local_trust.map_or_else(fixture_tls, trusted_tls),
                    profile.directory, location),
                "--download-profile-process" => NavigationService::start_process_with_profile(endpoint, process()?, profile, location),
                _ => unreachable!("the witness mode was matched"),
            }?;
            println!("http://{}", service.endpoint().local_addr());
            io::stdout().flush()?;
            let trace_path = std::env::var_os("MANGANESE_RESUME_TRACE");
            let trace = trace_path.as_ref().and_then(|_| service.enable_network_diagnostics());
            if manual_resume {
                let mut guid = String::new();
                io::stdin().read_line(&mut guid)?;
                match smol::block_on(service.resume_download(guid.trim())) {
                    Ok(()) => println!("resumed"),
                    Err(error) => println!("resume rejected: {error}"),
                }
                io::stdout().flush()?;
            }
            if let (Some(path), Some(trace)) = (trace_path, trace) {
                let batch = trace.take();
                let events: Vec<_> = batch.records.into_iter().map(|record| {
                    let request = record.fields.into_iter().find_map(|field| match (field.name.as_str(), field.value) {
                        ("request", diagnostics::OwnedValue::Unsigned(id)) => Some(id),
                        _ => None,
                    });
                    serde_json_lenient::json!({"name": record.name, "request": request})
                }).collect();
                std::fs::write(path, serde_json_lenient::to_vec(&serde_json_lenient::json!({"dropped": batch.dropped, "events": events}))?)?;
            }
            service.wait_for_shutdown()
        }
        _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid witness invocation")),
    }
}

fn native_document(relay: SocketAddr, anchor: &str, url: &str, user_agent: Option<String>) -> io::Result<()> {
    let mut child = Command::new(std::env::current_exe()?);
    child.arg("--network-role").arg(relay.to_string()).arg("--bootstrap-anchor");
    let der = std::fs::read(anchor)?;
    let role = if let Some(user_agent) = user_agent {
        let context = network_role::NetworkContextHeaders { user_agent, ..Default::default() };
        NetworkRole::spawn_with_context(child, &der, "basic,digest,ntlm,negotiate", &context)?
    } else { NetworkRole::spawn_with_trust_anchor(child, &der)? };
    let hex = |data: &[u8]| data.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let mut redirects = Vec::new();
    let (head, body) = smol::block_on(async {
        let document = role.start_native_document(-1, url).await?;
        document.receive_with_redirects(|hop| {
            redirects.push(serde_json_lenient::json!({
                "url": hop.destination, "headers": hex(&hop.response.headers.serialize_for_mojo()),
                "length": hop.response.content_length, "encoded": hop.response.encoded_data_length,
                "alpn": hop.response.alpn_negotiated_protocol,
                "peer": hop.response.tls.as_ref().and_then(|tls| tls.peer_chain.as_ref()).map(|chain| chain.iter().map(|der| hex(der)).collect::<Vec<_>>()),
            }));
            std::ops::ControlFlow::Continue(())
        }, |_| {}).await.map_err(io::Error::other)
    })?;
    let tls = head.tls.ok_or_else(|| io::Error::other("missing document SSLInfo"))?;
    let chain = |certs: Option<Vec<Vec<u8>>>| certs.map(|certs| certs.iter().map(|cert| hex(cert)).collect::<Vec<_>>());
    println!("{}", serde_json_lenient::json!({
        "redirects": redirects, "headers": hex(&head.headers.serialize_for_mojo()), "length": head.content_length,
        "encoded": head.encoded_data_length, "alpn": head.alpn_negotiated_protocol, "body": hex(&body),
        "peer": chain(tls.peer_chain), "verified": chain(tls.verified_chain),
        "hashes": tls.public_key_hashes.iter().map(|hash| hex(hash)).collect::<Vec<_>>(),
        "group": tls.key_exchange_group, "signature": tls.peer_signature_algorithm, "connection": tls.connection_status,
        "certStatus": tls.cert_status, "knownRoot": tls.is_issued_by_known_root, "handshake": format!("{:?}", tls.handshake), "ct": format!("{:?}", tls.certificate_transparency),
    }));
    Ok(())
}

fn verify_stack_guard() -> io::Result<()> {
    let limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: the initialized limit is read by the kernel for this process only.
    if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &raw const limit) } == -1 { return Err(io::Error::last_os_error()); }
    let mut stack = std::mem::MaybeUninit::<libc::stack_t>::uninit();
    // SAFETY: the null input queries the current stack into a valid output buffer.
    if unsafe { libc::sigaltstack(std::ptr::null(), stack.as_mut_ptr()) } == -1 { return Err(io::Error::last_os_error()); }
    // SAFETY: a successful query initialized the output buffer.
    let stack = unsafe { stack.assume_init() };
    assert_eq!(stack.ss_flags & libc::SS_DISABLE, 0, "startup must enable the alternate stack");
    for signal in [libc::SIGBUS, libc::SIGSEGV] {
        let mut disposition = std::mem::MaybeUninit::<libc::sigaction>::uninit();
        // SAFETY: a null action queries the disposition into the supplied buffer.
        if unsafe { libc::sigaction(signal, std::ptr::null(), disposition.as_mut_ptr()) } == -1 { return Err(io::Error::last_os_error()); }
        // SAFETY: sigaction successfully initialized the output buffer.
        let disposition = unsafe { disposition.assume_init() };
        assert!(!matches!(disposition.sa_sigaction, libc::SIG_IGN | libc::SIG_DFL), "missing handler for signal {signal}");
        assert_ne!(disposition.sa_flags & libc::SA_ONSTACK, 0, "signal {signal} must use the alternate stack");
    }
    std::thread::Builder::new().name("network-role-stack-probe".into()).stack_size(64 * 1024)
        .spawn(|| consume_stack(128))?.join().unwrap();
    Err(io::Error::other("the guarded thread returned after exhausting its stack"))
}

#[inline(never)]
fn consume_stack(depth: usize) {
    let frame = [0_u8; 4096];
    std::hint::black_box(&frame);
    if depth > 0 { consume_stack(depth - 1); }
    std::hint::black_box(&frame);
}

fn trusted_tls(der: Vec<u8>) -> BrowserTls {
    let root = TrustEntry { der, kind: TrustKind::Anchor, dns_names: Vec::new(), cidrs: Vec::new() };
    BrowserTls::new(CertificatePolicy::new(vec![root]))
}

fn inspect_h2_request(frame: &str) -> io::Result<()> {
    if frame.len() % 2 != 0 || frame.len() > 2 * (16_384 + 9) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid size for an HTTP/2 request frame"));
    }
    let mut wire = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\x00\x00\x00\x04\x00\x00\x00\x00\x00".to_vec();
    for pair in frame.as_bytes().chunks_exact(2) {
        let hex = std::str::from_utf8(pair).map_err(io::Error::other)?;
        wire.push(u8::from_str_radix(hex, 16).map_err(io::Error::other)?);
    }
    let (peer, transport) = std::os::unix::net::UnixStream::pair()?;
    let mut peer = smol::Async::new(peer)?;
    let transport = smol::Async::new(transport)?;
    smol::block_on(smol::future::or(async {
        use smol::io::AsyncWriteExt;
        peer.write_all(&wire).await?;
        let mut server = h2::server::handshake(transport).await.map_err(io::Error::other)?;
        let (request, _reply) = server.accept().await.ok_or(io::ErrorKind::UnexpectedEof)?.map_err(io::Error::other)?;
        let mut headers = serde_json_lenient::Map::new();
        for name in ["range", "if-range", "accept-encoding", "sec-fetch-site", "sec-fetch-mode", "sec-fetch-dest"] {
            if let Some(value) = request.headers().get(name) {
                headers.insert(name.to_owned(), serde_json_lenient::Value::String(value.to_str().map_err(io::Error::other)?.to_owned()));
            }
        }
        println!("{}", serde_json_lenient::json!({"method": request.method().as_str(), "path": request.uri().path(), "headers": headers}));
        Ok(())
    }, async {
        smol::Timer::after(Duration::from_secs(5)).await;
        Err(io::Error::new(io::ErrorKind::TimedOut, "HTTP/2 request frame did not complete"))
    }))
}
