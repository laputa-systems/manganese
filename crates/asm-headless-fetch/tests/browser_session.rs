#[path = "support/download.rs"]
mod download;
use download::{DownloadProbeProfile, run_document_download_probe};

use std::io::{BufRead, BufReader, Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use asm_headless_fetch::{ConnectionCounter, NavigationProfile, NavigationService, NetworkResponse};
use asm_headless_fetch::test_support::{Closing, HttpsOrigin, OriginScript, ROOT, RelayMode, fixture_tls, spawn_relay};
use asm_headless_fetch::network_role::NetworkRole;
use net_policy::hsts::HstsPreloads;

struct FixtureProbe(Child);

impl Drop for FixtureProbe {
    fn drop(&mut self) {
        if let Err(error) = self.0.wait() { eprintln!("could not reap the CDP fixture probe: {error}"); }
    }
}

struct SessionProbe(Child);
impl Drop for SessionProbe {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = Command::new("kill").arg("-TERM").arg(self.0.id().to_string()).status();
        }
        let _ = self.0.wait();
    }
}

#[test]
fn the_appliance_client_discovers_real_target_lifetimes() {
    let relay = spawn_relay(RelayMode::Capture { response: Vec::new() });
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(),
        Arc::clone(relay.counter()), fixture_tls).expect("the navigation service starts");
    let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/discovery.py");
    let output = Command::new("python3").arg("-B").arg(probe).arg(format!("http://{}", service.endpoint().local_addr()))
        .output().expect("the appliance CDP client runs");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn the_appliance_client_navigates_http_and_https_through_flattened_sessions() {
    let mut h2 = HttpsOrigin::new(OriginScript::H2Respond { body: b"secure".to_vec(), closing: Closing::CloseNotify });
    h2.alpn = vec![b"h2".to_vec()];
    let cases = [
        ("HTTP://Forms.TEST:80/a%2Fb?q=x%26y#here", "http://forms.test/a%2Fb?q=x%26y#here", "201", "http/1.1", RelayMode::Capture {
            response: b"HTTP/1.1 201 Created\r\nContent-Type: text/html\r\nContent-Length: 5\r\n\r\nplain".to_vec(),
        }, b"plain".as_slice()),
        ("https://verified.https.test/witness", "https://verified.https.test/witness", "200", "h2", RelayMode::Https(h2), b"secure".as_slice()),
    ];
    let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_navigation.py");
    for (url, document_url, status, protocol, mode, body) in cases {
        let mut relay = spawn_relay(mode);
        let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(),
            Arc::clone(relay.counter()), fixture_tls).expect("the navigation service starts");
        let endpoint = format!("http://{}", service.endpoint().local_addr());
        let output = Command::new("python3").arg("-B").arg(&probe).args([&endpoint, url, status, protocol, document_url])
            .output().expect("the appliance CDP client runs");
        assert!(output.status.success(), "{url}: {}", String::from_utf8_lossy(&output.stderr));
        let frame = std::str::from_utf8(&output.stdout).expect("the client returned a frame id").trim();
        let response = completed_document(&service, frame);
        assert_eq!(response.body, body, "{url}");
        if protocol == "http/1.1" {
            let bytes = relay.observations().request_bytes.lock().unwrap();
            assert!(bytes.starts_with(b"GET /a%2Fb?q=x%26y HTTP/1.1\r\n"), "{bytes:?}");
        }
        drop(service);
        relay.stop_and_join();
        assert_eq!(relay.counter().active(), 0);
    }
}

#[test]
fn the_appliance_workload_document_traverses_its_socks_fixture() {
    let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/workload_document.py");
    let mut peer = Command::new("python3").arg("-B").arg(probe)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("the workload fixture starts");
    let mut output = BufReader::new(peer.stdout.take().unwrap());
    let mut address = String::new();
    output.read_line(&mut address).unwrap();
    let counter = Arc::new(ConnectionCounter::default());
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), address.trim().parse().unwrap(),
        Arc::clone(&counter), fixture_tls).unwrap();
    writeln!(peer.stdin.take().unwrap(), "http://{}", service.endpoint().local_addr()).unwrap();
    let mut frame = String::new();
    output.read_line(&mut frame).unwrap();
    let mut expected = Vec::new();
    output.read_to_end(&mut expected).unwrap();
    assert!(peer.wait().unwrap().success(), "the contract client must receive the fixture document");
    let response = completed_document(&service, frame.trim());
    assert_eq!(response.status, 200);
    assert_eq!(response.body, expected);
    drop(service);
    assert_eq!(counter.active(), 0);
}


fn completed_document(service: &NavigationService, frame: &str) -> NetworkResponse {
    let before = Instant::now();
    loop {
        if let Some(done) = service.take_completion(frame) { return done.outcome.expect("a completed document"); }
        assert!(before.elapsed() < Duration::from_secs(5), "{frame}: missing completion");
        std::thread::yield_now();
    }
}

#[test]
fn the_appliance_client_observes_fresh_and_bypassed_document_gets() {
    run_document_cache_probe(&[], CacheProbeTransport::Local);
}

#[test]
fn a_document_bypasses_the_cache_after_the_entry_lock_times_out() {
    run_document_cache_probe(&["--lock-timeout"], CacheProbeTransport::Local);
}

#[test]
fn process_backed_document_cache_revalidates_and_shares_concurrent_reads() {
    run_document_cache_probe(&[], CacheProbeTransport::Process);
}

fn run_document_cache_probe(args: &[&str], transport: CacheProbeTransport) {
    let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_cache.py");
    let mut peer = Command::new("python3").arg("-B").arg(probe).args(args)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut origin = String::new();
    BufReader::new(peer.stdout.take().unwrap()).read_line(&mut origin).unwrap();
    let mut relay = spawn_relay(RelayMode::Forward(origin.trim().parse().unwrap()));
    let address = SocketAddr::from(([127, 0, 0, 1], 0));
    let service = match transport {
        CacheProbeTransport::Local => NavigationService::start(address, relay.address(), Arc::clone(relay.counter()), fixture_tls),
        CacheProbeTransport::Process => NavigationService::start_with_network_role(address, network_witness_role(relay.address())),
    }.unwrap();
    writeln!(peer.stdin.take().unwrap(), "http://{}", service.endpoint().local_addr()).unwrap();
    assert!(peer.wait().unwrap().success(), "the cache decisions and byte counts match at the origin and the client");
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn disk_cache_reopens_and_clears_across_browser_restarts() {
    run_disk_cache_probe(None, CacheProbeTransport::Local, DiskCacheProbe::Plain);
}

#[test]
#[ignore = "requires the extracted frozen x86-64 Hydrogen archive in MANGANESE_FROZEN_BROWSER"]
fn disk_cache_reopens_in_both_frozen_and_candidate_browsers() {
    let browser = std::env::var_os("MANGANESE_FROZEN_BROWSER").expect("set the extracted Hydrogen chrome path");
    run_disk_cache_probe(Some(Path::new(&browser)), CacheProbeTransport::Local, DiskCacheProbe::Plain);
}

#[test]
#[ignore = "requires MANGANESE_FROZEN_BROWSER"]
fn disk_cache_hands_off_documents_and_resources_with_recovery() {
    run_disk_profile_witness(ProfileWitness::Handoff);
}

#[test]
#[ignore = "requires MANGANESE_FROZEN_BROWSER"]
fn disk_cache_evicts_in_chromium_order_after_hits_in_either_browser() {
    run_disk_profile_witness(ProfileWitness::Recency);
}

#[derive(Clone, Copy)]
enum ProfileWitness { Handoff, Recency }

fn run_disk_profile_witness(witness: ProfileWitness) {
    use asm_headless_fetch::{DocumentResourceRequest, ResourceMode, ResourceRedirectMode, ResourceResponse};
    use net_policy::cors::CredentialsMode;

    let browser = std::env::var_os("MANGANESE_FROZEN_BROWSER").expect("select the verified Hydrogen executable");
    let work = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let mut failures = Vec::new();
    for transport in [CacheProbeTransport::Local, CacheProbeTransport::Process] {
        let name = match transport { CacheProbeTransport::Local => "local", CacheProbeTransport::Process => "process" };
        let root = work.join(".work/tmp").join(format!("disk-profile-{}-{name}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let mut child = SessionProbe(Command::new("python3").arg("-B").arg(work.join("oracle/harness/http-cache-profile/witness.py"))
            .arg(&root).arg(&browser)
            .args(match witness { ProfileWitness::Handoff => None, ProfileWitness::Recency => Some("--recency") }).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap());
        let mut input = child.0.stdin.take().unwrap();
        let output = BufReader::new(child.0.stdout.take().unwrap());
        let mut current_case = None;
        let mut service = None;
        for line in output.lines() {
            let line = line.unwrap();
            match line.split_ascii_whitespace().collect::<Vec<_>>().as_slice() {
                ["case", path, relay] => { current_case = Some((Path::new(path).to_owned(), relay.parse::<SocketAddr>().unwrap())); }
                ["start"] => {
                    let (path, relay) = current_case.as_ref().expect("the case publishes its profile and relay");
                    let storage = NavigationProfile { directory: path.join("profile"), disk_cache_root: Some(path.join("disk")),
                        adblock_seed: None, hsts_preloads: None };
                    let address = SocketAddr::from(([127, 0, 0, 1], 0));
                    let browser = match transport {
                        CacheProbeTransport::Local => NavigationService::start_with_profile_storage(address, *relay, Arc::new(ConnectionCounter::default()), fixture_tls, storage),
                        CacheProbeTransport::Process => NavigationService::start_with_profile_and_network_role(address, storage, profile_witness_role(*relay)),
                    }.unwrap();
                    writeln!(input, "http://{}", browser.endpoint().local_addr()).unwrap();
                    service = Some(browser);
                }
                [command @ ("resource" | "resource-length"), frame, loader, path, language] => {
                    let mut headers = http::HeaderMap::new();
                    headers.insert(http::header::ACCEPT_LANGUAGE, language.parse().unwrap());
                    let request = DocumentResourceRequest { frame_id: (*frame).into(), loader_id: (*loader).into(),
                        url: format!("http://forms.test/{path}"), method: http::Method::GET, headers, body: Vec::new(),
                        credentials: CredentialsMode::SameOrigin, mode: ResourceMode::SameOrigin, redirect: ResourceRedirectMode::Follow };
                    let browser = service.as_ref().expect("a running browser handles resource requests");
                    let deadline = runtime::Deadline::after(Duration::from_secs(5)).unwrap();
                    let response = smol::block_on(browser.fetch_document_resource(request, deadline)).expect("the resource completes");
                    let ResourceResponse::Readable(response) = response else { panic!("same-origin resource must be readable"); };
                    let answer = if *command == "resource-length" {
                        serde_json_lenient::to_string(&(response.status, response.body.len()))
                    } else {
                        serde_json_lenient::to_string(&(response.status, String::from_utf8(response.body).unwrap()))
                    };
                    writeln!(input, "{}", answer.unwrap()).unwrap();
                }
                ["closed"] => service.take().expect("browser was started").wait_for_shutdown().unwrap(),
                _ => panic!("unexpected profile witness command {line:?}"),
            }
        }
        if child.0.wait().unwrap().success() {
            std::fs::remove_dir_all(root).unwrap();
        } else {
            failures.push(format!("{name} profile handoff failed in {}", root.display()));
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn process_backed_disk_cache_reopens_and_clears_across_restarts() {
    let browser = std::env::var_os("MANGANESE_FROZEN_BROWSER");
    run_disk_cache_probe(browser.as_deref().map(Path::new), CacheProbeTransport::Process, DiskCacheProbe::Plain);
}

#[test]
fn disk_cache_reopens_encoded_documents_in_both_transports() {
    let browser = std::env::var_os("MANGANESE_FROZEN_BROWSER");
    for transport in [CacheProbeTransport::Local, CacheProbeTransport::Process] {
        for fixture in [DiskCacheProbe::Gzip, DiskCacheProbe::Stacked] {
            run_disk_cache_probe(browser.as_deref().map(Path::new), transport, fixture);
        }
    }
}

#[test]
fn disk_cache_reopens_cookie_vary_documents_in_both_transports() {
    let browser = std::env::var_os("MANGANESE_FROZEN_BROWSER");
    for transport in [CacheProbeTransport::Local, CacheProbeTransport::Process] {
        for fixture in [DiskCacheProbe::CookieVary, DiskCacheProbe::LegacyVary] {
            run_disk_cache_probe(browser.as_deref().map(Path::new), transport, fixture);
        }
    }
}

#[test]
fn disk_cache_reopens_sparse_ranges_in_both_transports() {
    let browser = std::env::var_os("MANGANESE_FROZEN_BROWSER");
    for transport in [CacheProbeTransport::Local, CacheProbeTransport::Process] {
        run_disk_cache_probe(browser.as_deref().map(Path::new), transport, DiskCacheProbe::Sparse);
    }
}

#[test]
fn disk_cache_recovers_truncated_documents_in_both_transports() {
    let browser = std::env::var_os("MANGANESE_FROZEN_BROWSER");
    let browser = browser.as_deref().map(Path::new);
    for transport in [CacheProbeTransport::Local, CacheProbeTransport::Process] {
        for changed_etag in [false, true] {
            run_disk_cache_probe(browser, transport, DiskCacheProbe::Truncated { changed_etag, candidate_first: false });
            if browser.is_some() {
                run_disk_cache_probe(browser, transport, DiskCacheProbe::Truncated { changed_etag, candidate_first: true });
            }
        }
    }
}

#[test]
fn disk_cache_recovers_after_browser_death_in_both_transports() {
    let browser = std::env::var_os("MANGANESE_FROZEN_BROWSER");
    let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/http-cache-crash/witness.py");
    for separate_process in [false, true] {
        for complete in [false, true] {
            let writers: &[bool] = if browser.is_some() { &[false, true] } else { &[true] };
            for &candidate_writes in writers {
                let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
                    .join(format!("cache-crash-{}-{separate_process}-{complete}-{candidate_writes}", std::process::id()));
                std::fs::create_dir(&root).unwrap();
                let mut command = Command::new("python3");
                command.arg("-B").arg(&harness).arg(&root).arg("--candidate").arg(env!("CARGO_BIN_EXE_network-role-witness"));
                if let Some(browser) = &browser {
                    command.arg("--frozen-browser").arg(browser);
                    if candidate_writes { command.arg("--candidate-first"); }
                }
                if separate_process { command.arg("--separate-process"); }
                if complete { command.arg("--complete"); }
                let output = command.output().unwrap();
                assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stderr), String::from_utf8_lossy(&output.stdout));
                std::fs::remove_dir_all(root).unwrap();
            }
        }
    }
}

#[derive(Clone, Copy)]
enum DiskCacheProbe { Plain, Gzip, Stacked, CookieVary, LegacyVary, Sparse, Truncated { changed_etag: bool, candidate_first: bool } }

#[derive(Clone, Copy, Debug)]
enum CacheProbeTransport { Local, Process }

fn network_witness_role(relay: SocketAddr) -> NetworkRole {
    let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
    command.arg("--network-role").arg(relay.to_string());
    NetworkRole::spawn(command).unwrap()
}

fn profile_witness_role(relay: SocketAddr) -> NetworkRole {
    trusting_witness_role(relay, ROOT)
}

fn trusting_witness_role(relay: SocketAddr, anchor: &[u8]) -> NetworkRole {
    let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
    command.arg("--network-role").arg(relay.to_string()).arg("--bootstrap-anchor");
    NetworkRole::spawn_with_trust_anchor(command, anchor).unwrap()
}

#[test]
fn basic_credentials_stay_in_their_protection_space() {
    run_origin_fixture("http-auth/witness.py", &["--protection-space"], &[0, 0, 0, 0, 0, 0, 1, 0, 0], 8);
}

#[test]
fn digest_credentials_match_the_frozen_browser_at_the_origin() {
    run_origin_fixture("http-auth-digest/witness.py", &[], &[0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8], 9);
}

#[test]
fn digest_reuse_renews_a_stale_nonce_before_reading_its_body() {
    run_origin_fixture("http-auth-digest/witness.py", &["--reuse"], &[0; 7], 5);
}

#[test]
fn combined_authentication_fields_offer_only_their_first_challenge() {
    run_origin_fixture("http-auth-combined/witness.py", &[], &[0, 0, 1, 1, 2, 2, 3, 3, 4, 5, 5, 6], 12);
}

#[test]
fn document_content_streams_while_the_origin_connection_is_open() {
    run_origin_fixture("network-stream-content/witness.py", &[], &[0; 4], 4);
}

#[test]
fn local_storage_commands_resolve_the_committed_origin_and_broadcast_to_it() {
    run_origin_fixture("dom-storage/witness.py", &[], &[0, 1, 0, 1, 0, 0], 48);
}

#[test]
fn dom_storage_quota_matches_the_frozen_browser_in_both_transports() {
    run_origin_fixture("dom-storage/quota.py", &[], &[0, 0, 1], 2);
}

#[test]
#[ignore = "requires the pinned Hydrogen browser"]
fn restored_session_storage_crosses_the_hydrogen_boundary() {
    let browser = std::env::var_os("MANGANESE_FROZEN_BROWSER").expect("the pinned Hydrogen browser");
    for mode in ["existing", "empty"] {
        for transport in [CacheProbeTransport::Local, CacheProbeTransport::Process] {
            let label = match transport { CacheProbeTransport::Local => "local", CacheProbeTransport::Process => "process" };
            let scratch = std::env::var_os("MANGANESE_SESSION_SCRATCH").map_or_else(
                || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp"), std::path::PathBuf::from);
            let root = scratch.join(format!("session-assembly-{}-{mode}-{label}", std::process::id()));
            std::fs::create_dir_all(&root).unwrap();
            let profile = root.join("profile");
            let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/session-storage/assembly.py");
            let mut probe = SessionProbe(Command::new("python3").arg("-B").arg(script).arg(&browser).arg(&profile).arg(mode)
                .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("the session probe starts"));
            let mut input = probe.0.stdin.take().unwrap();
            let mut output = BufReader::new(probe.0.stdout.take().unwrap()).lines();
            let port: u16 = output.next().unwrap().unwrap().parse().unwrap();
            if mode == "empty" {
                assert_eq!(output.next().unwrap().unwrap(), "prepare-empty");
                profile_sessions::write(&profile, &[]).unwrap();
                writeln!(input, "prepared").unwrap();
            }
            assert_eq!(output.next().unwrap().unwrap(), "start");
            let mut relay = spawn_relay(RelayMode::Forward(SocketAddr::from(([127, 0, 0, 1], port))));
            let address = SocketAddr::from(([127, 0, 0, 1], 0));
            let start = || {
                let config = NavigationProfile { directory: profile.clone(), disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
                match transport {
                    CacheProbeTransport::Local => NavigationService::restore_with_profile_storage(address, relay.address(), Arc::clone(relay.counter()), fixture_tls, config),
                    CacheProbeTransport::Process => NavigationService::restore_with_profile_and_network_role(address, config, profile_witness_role(relay.address())),
                }.expect("the session restores")
            };
            let service = start();
            writeln!(input, "http://{}", service.endpoint().local_addr()).unwrap();
            assert_eq!(output.next().unwrap().unwrap(), "closed");
            service.wait_for_shutdown().unwrap();
            writeln!(input, "closed").unwrap();
            let service = start();
            writeln!(input, "http://{}", service.endpoint().local_addr()).unwrap();
            assert_eq!(output.next().unwrap().unwrap(), "reclosed");
            service.wait_for_shutdown().unwrap();
            writeln!(input, "reclosed").unwrap();
            let result = output.next().unwrap().unwrap();
            assert!(probe.0.wait().unwrap().success(), "{result}");
            assert!(result.contains("candidate_to_hydrogen"), "{result}");
            relay.stop_and_join();
            std::fs::remove_dir_all(root).unwrap();
        }
    }
}

#[test]
fn explicit_relay_shutdown_reports_worker_failure() {
    let mut relay = spawn_relay(RelayMode::RejectConnect);
    let mut client = std::net::TcpStream::connect(relay.address()).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    client.write_all(&[4, 0]).unwrap();
    let mut reply = [0u8; 1];
    assert_eq!(client.read(&mut reply).unwrap(), 0);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| relay.stop_and_join()));
    assert!(result.is_err(), "explicit shutdown must report the worker failure");
}

#[test]
#[ignore = "requires the pinned Hydrogen browser"]
fn restored_selected_tab_is_observable_and_saved_across_hydrogen() {
    let browser = std::env::var_os("MANGANESE_FROZEN_BROWSER").expect("the pinned Hydrogen browser");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp").join(format!("selected-session-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let profile = root.join("profile");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/session-storage/selected.py");
    let mut probe = SessionProbe(Command::new("python3").arg("-B").arg(script).arg(browser).arg(&profile)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("the selected-tab fixture starts"));
    let mut input = probe.0.stdin.take().unwrap();
    let mut output = BufReader::new(probe.0.stdout.take().unwrap()).lines();
    let port: u16 = output.next().unwrap().unwrap().parse().unwrap();
    assert_eq!(output.next().unwrap().unwrap(), "start");
    let lease = profile_sessions::SessionLease::open(&profile).unwrap();
    assert_eq!(lease.tabs().len(), 2);
    assert_eq!(lease.selected_index(), Some(0));
    assert!(lease.tabs()[0].url.ends_with("/first"));
    assert!(lease.tabs()[1].url.ends_with("/second"));
    drop(lease);
    let mut relay = spawn_relay(RelayMode::Forward(SocketAddr::from(([127, 0, 0, 1], port))));
    let config = NavigationProfile { directory: profile.clone(), disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
    let service = NavigationService::restore_with_profile_storage(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls, config).unwrap();
    writeln!(input, "http://{}", service.endpoint().local_addr()).unwrap();
    assert_eq!(output.next().unwrap().unwrap(), "closed");
    service.wait_for_shutdown().unwrap();
    let lease = profile_sessions::SessionLease::open(&profile).unwrap();
    assert_eq!(lease.selected_index(), Some(1));
    assert!(lease.tabs()[0].url.ends_with("/first"));
    assert!(lease.tabs()[1].url.ends_with("/second"));
    drop(lease);
    writeln!(input, "closed").unwrap();
    let result = output.next().unwrap().unwrap();
    assert!(probe.0.wait().unwrap().success(), "{result}");
    assert!(result.contains("selected"), "{result}");
    relay.stop_and_join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "requires complex session profiles captured from the pinned Hydrogen browser"]
fn accepts_hydrogen_multiple_windows_without_rewriting_the_session() {
    let root = std::path::PathBuf::from(std::env::var_os("MANGANESE_SESSION_CAPTURE_ROOT").expect("captured Hydrogen profiles"));
    for mode in ["windows"] {
        let profile = root.join(mode);
        let sessions = profile.join("Default/Sessions");
        let mut before: Vec<_> = std::fs::read_dir(&sessions).unwrap().map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), std::fs::read(entry.path()).unwrap())
        }).collect();
        before.sort_by(|left, right| left.0.cmp(&right.0));
        let lease = profile_sessions::SessionLease::open(&profile).expect("the captured windows are supported");
        assert_eq!(lease.tabs().iter().map(|tab| tab.window_id).collect::<std::collections::BTreeSet<_>>().len(), 2);
        assert!(lease.active_window().is_some_and(|window| lease.tabs().iter().any(|tab| tab.window_id == window)));
        drop(lease);
        let mut after: Vec<_> = std::fs::read_dir(sessions).unwrap().map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), std::fs::read(entry.path()).unwrap())
        }).collect();
        after.sort_by(|left, right| left.0.cmp(&right.0));
        assert_eq!(before, after, "{mode} session files changed");
    }
}

#[test]
fn ordinary_profile_shutdown_preserves_prior_session_after_multiple_navigations() {
    for transport in [CacheProbeTransport::Local, CacheProbeTransport::Process] {
        let label = match transport { CacheProbeTransport::Local => "local", CacheProbeTransport::Process => "process" };
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp").join(format!("ordinary-session-{}-{label}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let profile = root.join("profile");
        let saved = profile_sessions::RestoredTab { window_id: 1, url: "https://previous.test/".into(), namespace: "11111111_1111_4111_8111_111111111111".into() };
        profile_sessions::write(&profile, &[saved]).unwrap();
        let directory = profile.join("Default/Sessions");
        let before: Vec<_> = std::fs::read_dir(&directory).unwrap().map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), std::fs::read(entry.path()).unwrap())
        }).collect();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/session-storage/ordinary.py");
        let mut probe = SessionProbe(Command::new("python3").arg("-B").arg(script)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap());
        let mut input = probe.0.stdin.take().unwrap();
        let mut output = BufReader::new(probe.0.stdout.take().unwrap()).lines();
        let port: u16 = output.next().unwrap().unwrap().parse().unwrap();
        let mut relay = spawn_relay(RelayMode::Forward(SocketAddr::from(([127, 0, 0, 1], port))));
        let address = SocketAddr::from(([127, 0, 0, 1], 0));
        let config = NavigationProfile { directory: profile, disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
        let service = match transport {
            CacheProbeTransport::Local => NavigationService::start_with_profile_storage(address, relay.address(), Arc::clone(relay.counter()), fixture_tls, config),
            CacheProbeTransport::Process => NavigationService::start_with_profile_and_network_role(address, config, profile_witness_role(relay.address())),
        }.unwrap();
        writeln!(input, "http://{}", service.endpoint().local_addr()).unwrap();
        assert_eq!(output.next().unwrap().unwrap(), "closed");
        service.wait_for_shutdown().expect("ordinary shutdown does not persist a partial session");
        assert!(probe.0.wait().unwrap().success());
        let after: Vec<_> = std::fs::read_dir(directory).unwrap().map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), std::fs::read(entry.path()).unwrap())
        }).collect();
        assert_eq!(before, after, "ordinary startup must preserve the prior session");
        relay.stop_and_join();
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn ordinary_restore_preserves_multiple_windows_through_target_changes() {
    run_session_windows(None, CacheProbeTransport::Local);
}

#[test]
#[ignore = "requires the extracted Hydrogen executable in MANGANESE_FROZEN_BROWSER"]
fn hydrogen_and_manganese_restore_each_others_session_windows() {
    let browser = std::env::var_os("MANGANESE_FROZEN_BROWSER").expect("the pinned Hydrogen executable");
    for transport in [CacheProbeTransport::Local, CacheProbeTransport::Process] {
        run_session_windows(Some(&browser), transport);
    }
}

fn run_session_windows(browser: Option<&std::ffi::OsStr>, transport: CacheProbeTransport) {
    use std::collections::BTreeMap;

    let label = match transport { CacheProbeTransport::Local => "local", CacheProbeTransport::Process => "process" };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("session-windows-roundtrip-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let profile = root.join("profile");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/session-storage/window_roundtrip.py");
    let mut command = Command::new("python3");
    command.arg("-B").arg(script).current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    if let Some(browser) = browser {
        // Chromium's singleton socket path must fit in sockaddr_un.sun_path.
        command.arg(browser).arg(&profile)
            .env("TMPDIR", ".work/tmp")
            .env("XDG_CONFIG_HOME", root.join("hydrogen-config"));
    }
    let mut probe = SessionProbe(command.stdin(Stdio::piped()).stdout(Stdio::piped())
        .spawn().expect("the window probe starts"));
    let mut input = probe.0.stdin.take().unwrap();
    let mut output = BufReader::new(probe.0.stdout.take().unwrap()).lines();
    let port: u16 = output.next().unwrap().unwrap().parse().unwrap();
    let mut relay = spawn_relay(RelayMode::Forward(SocketAddr::from(([127, 0, 0, 1], port))));
    let config = || NavigationProfile { directory: profile.clone(), disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
    let address = SocketAddr::from(([127, 0, 0, 1], 0));
    let start = || {
        match transport {
            CacheProbeTransport::Process => NavigationService::restore_with_profile_and_network_role(address, config(), profile_witness_role(relay.address())),
            CacheProbeTransport::Local => NavigationService::restore_with_profile_storage(address, relay.address(), Arc::clone(relay.counter()), fixture_tls, config()),
        }.expect("Manganese starts with session restore")
    };
    if browser.is_some() {
        assert_eq!(output.next().transpose().unwrap().as_deref(), Some("seeded"));
    } else {
        let service = start();
        writeln!(input, "http://{}", service.endpoint().local_addr()).unwrap();
        assert_eq!(output.next().transpose().unwrap().as_deref(), Some("closed-create"));
        service.wait_for_shutdown().unwrap();
    }

    let seed = profile_sessions::SessionLease::open(&profile).expect("Manganese reads the seed");
    let [a, b, c, d] = seed.tabs() else { panic!("unexpected seed tabs: {:?}", seed.tabs()); };
    assert_eq!([a, b, c, d].map(|tab| tab.url.rsplit('/').next().unwrap()), ["A", "B", "C", "D"]);
    let first_window = a.window_id;
    let second_window = c.window_id;
    assert_eq!(b.window_id, first_window);
    assert_eq!(d.window_id, second_window);
    assert_ne!(first_window, second_window);
    let seed_tabs = seed.tabs().to_vec();
    let seed_bounds = seed.window_bounds().clone();
    let selected = BTreeMap::from([(first_window, 1), (second_window, 1)]);
    assert_eq!(seed.selected_windows(), &selected);
    assert_eq!(seed.active_window(), Some(second_window));
    drop(seed);

    let service = start();
    let restored = service.endpoint().session_pages().unwrap();
    assert_eq!(restored.pages.iter().map(|page| (&page.url, page.window_id, &page.namespace)).collect::<Vec<_>>(),
        seed_tabs.iter().map(|tab| (&tab.url, tab.window_id, &tab.namespace)).collect::<Vec<_>>());
    assert_eq!(restored.window_bounds, seed_bounds);
    assert_eq!(restored.selected_by_window, selected);
    assert_eq!(restored.active_window, Some(second_window));
    writeln!(input, "http://{}", service.endpoint().local_addr()).unwrap();
    assert_eq!(output.next().transpose().unwrap().as_deref(), Some("closed-restore"));
    service.wait_for_shutdown().unwrap();

    let lease = profile_sessions::SessionLease::open(&profile).unwrap();
    let mut windows = BTreeMap::<i32, Vec<&str>>::new();
    for tab in lease.tabs() { windows.entry(tab.window_id).or_default().push(tab.url.rsplit('/').next().unwrap_or_default()); }
    assert_eq!(windows, BTreeMap::from([(first_window, vec!["A"]), (second_window, vec!["C", "D2", "E"])]));
    for (saved, seeded) in lease.tabs()[..3].iter().zip([&seed_tabs[0], &seed_tabs[2], &seed_tabs[3]]) {
        assert_eq!(saved.namespace, seeded.namespace);
    }
    assert_eq!(lease.window_bounds(), &seed_bounds);
    assert_eq!(lease.selected_windows(), &BTreeMap::from([(first_window, 0), (second_window, 1)]));
    assert_eq!(lease.active_window(), Some(second_window));
    drop(lease);
    if browser.is_some() {
        writeln!(input, "reopen").unwrap();
        assert_eq!(output.next().transpose().unwrap().as_deref(), Some("verified"));
    }
    assert!(probe.0.wait().unwrap().success());
    relay.stop_and_join();
    if std::env::var_os("MANGANESE_KEEP_SESSION_PROFILE").is_none() {
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn restore_mode_excludes_a_second_browser_for_the_same_profile() {
    use std::os::unix::{net::UnixStream, process::CommandExt};

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp").join(format!("restore-exclusive-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let profile = root.join("profile");
    let tab = profile_sessions::RestoredTab { window_id: 1, url: "about:blank".into(), namespace: "11111111_1111_4111_8111_111111111111".into() };
    profile_sessions::write(&profile, &[tab.clone()]).unwrap();
    let start = || {
        let config = NavigationProfile { directory: profile.clone(), disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
        NavigationService::restore_with_profile_storage(SocketAddr::from(([127, 0, 0, 1], 0)),
            SocketAddr::from(([127, 0, 0, 1], 1)), Arc::new(ConnectionCounter::default()), fixture_tls, config)
    };
    let first = start().expect("the first browser owns the session");
    let error = start().expect_err("a second restore browser cannot acquire the same session");
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    let (mut parent, child) = UnixStream::pair().unwrap();
    let deadline = Some(Duration::from_secs(30));
    parent.set_read_timeout(deadline).unwrap();
    child.set_read_timeout(deadline).unwrap();
    std::thread::scope(|scope| {
        let child = scope.spawn(move || {
            let mut command = Command::new("/bin/true");
            let hold_before_exec = move || {
                let written = rustix::io::retry_on_intr(|| rustix::io::write(&child, &[1]))?;
                let read = rustix::io::retry_on_intr(|| rustix::io::read(&child, &mut [0]))?;
                if written != 1 || read != 1 {
                    return Err(rustix::io::Errno::IO.into());
                }
                Ok(())
            };
            // SAFETY: The child only uses async-signal-safe read and write calls on its inherited socket.
            unsafe { command.pre_exec(hold_before_exec) };
            command.status().unwrap()
        });
        parent.read_exact(&mut [0]).expect("the child has inherited the lock descriptor");
        drop(first);
        let reopened = start();
        parent.write_all(&[1]).unwrap();
        assert!(child.join().unwrap().success());
        drop(reopened.expect("the next browser acquires the released lease before the child execs"));
    });
    assert_eq!(profile_sessions::read(&profile).unwrap(), vec![tab]);
    std::fs::remove_dir_all(root).unwrap();
}

fn run_origin_fixture(script: &str, arguments: &[&str], routes: &[usize], expected_observations: usize) {
    for transport in [CacheProbeTransport::Local, CacheProbeTransport::Process] {
        let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness").join(script);
        let mut child = FixtureProbe(Command::new("python3").arg("-B").arg(probe).arg("--candidate").args(arguments)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap());
        let mut output = BufReader::new(child.0.stdout.take().unwrap());
        let mut ports = String::new();
        output.read_line(&mut ports).unwrap();
        let ports: Vec<u16> = ports.split_whitespace().map(|port| port.parse().unwrap()).collect();
        let origins = routes.iter().map(|&index| RelayMode::Forward(SocketAddr::from(([127, 0, 0, 1], ports[index])))).collect();
        let mut relay = spawn_relay(RelayMode::Concurrent(origins));
        let address = SocketAddr::from(([127, 0, 0, 1], 0));
        let service = match transport {
            CacheProbeTransport::Local => NavigationService::start(address, relay.address(), Arc::clone(relay.counter()), fixture_tls),
            CacheProbeTransport::Process => NavigationService::start_with_network_role(address, network_witness_role(relay.address())),
        }.unwrap();
        writeln!(child.0.stdin.take().unwrap(), "http://{}", service.endpoint().local_addr()).unwrap();
        let mut observations = String::new();
        output.read_to_string(&mut observations).unwrap();
        assert!(child.0.wait().unwrap().success(), "{observations}");
        assert_eq!(observations.lines().count(), expected_observations);
        service.wait_for_shutdown().unwrap();
        relay.stop_and_join();
    }
}

fn run_disk_cache_probe(browser: Option<&Path>, transport: CacheProbeTransport, fixture: DiskCacheProbe) {
    use smol::io::{AsyncBufReadExt, AsyncWriteExt};
    use smol::stream::StreamExt;

    let mode = match transport { CacheProbeTransport::Local => "local", CacheProbeTransport::Process => "process" };
    let reference = if browser.is_some() { "frozen" } else { "internal" };
    let variant = match fixture {
        DiskCacheProbe::Plain => "plain", DiskCacheProbe::Gzip => "gzip", DiskCacheProbe::Stacked => "stacked",
        DiskCacheProbe::CookieVary => "cookie-vary", DiskCacheProbe::LegacyVary => "legacy-vary", DiskCacheProbe::Sparse => "sparse",
        DiskCacheProbe::Truncated { .. } => "truncated",
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("disk-cache-restart-{}-{mode}-{reference}-{variant}", std::process::id()));
    std::fs::create_dir_all(root.join("profile/Default")).unwrap();
    let script = match fixture {
        DiskCacheProbe::Plain | DiskCacheProbe::Gzip | DiskCacheProbe::Stacked => "devtools-endpoint/document_cache_restart.py",
        DiskCacheProbe::CookieVary | DiskCacheProbe::LegacyVary => "http-cache-vary/witness.py",
        DiskCacheProbe::Sparse => "http-cache-range/witness.py",
        DiskCacheProbe::Truncated { .. } => "http-cache-truncated/witness.py",
    };
    let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness").join(script);
    let mut process = smol::process::Command::new("python3");
    process.arg("-B").arg(probe).arg(&root).stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true);
    if let Some(browser) = browser { process.arg("--frozen-browser").arg(browser); }
    if matches!(fixture, DiskCacheProbe::Gzip) { process.arg("--gzip"); }
    if matches!(fixture, DiskCacheProbe::Stacked) { process.arg("--stacked"); }
    if matches!(fixture, DiskCacheProbe::LegacyVary) { process.arg("--legacy-md5"); }
    if matches!(fixture, DiskCacheProbe::Sparse) && browser.is_some() { process.arg("--mixed"); }
    if let DiskCacheProbe::Truncated { changed_etag, candidate_first } = fixture {
        if browser.is_some() { process.arg("--mixed"); }
        if changed_etag { process.arg("--changed-etag"); }
        if candidate_first { process.arg("--candidate-first"); }
    }
    let mut peer = process.spawn().expect("the cache restart probe starts");
    let mut input = peer.stdin.take().expect("the cache restart probe accepts commands");
    let mut responses = smol::io::BufReader::new(peer.stdout.take().expect("the cache restart probe reports its state")).lines();
    let relay: SocketAddr = cache_probe_step("SOCKS address", async { responses.next().await.transpose() })
        .expect("the probe publishes its SOCKS address").parse().unwrap();
    while let Some(start) = cache_probe_step("next browser or EOF", async { responses.next().await.transpose() }) {
        assert_eq!(start, "start");
        let counter = Arc::new(ConnectionCounter::default());
        let storage = NavigationProfile { directory: root.join("profile"), disk_cache_root: Some(root.join("disk")), adblock_seed: None, hsts_preloads: None };
        let address = SocketAddr::from(([127, 0, 0, 1], 0));
        let service = match transport {
            CacheProbeTransport::Local => NavigationService::start_with_profile_storage(address, relay, Arc::clone(&counter), fixture_tls, storage),
            CacheProbeTransport::Process => NavigationService::start_with_profile_and_network_role(address, storage, profile_witness_role(relay)),
        }.unwrap();
        let challenge = matches!((transport, fixture), (CacheProbeTransport::Process, DiskCacheProbe::Plain));
        let directory = root.join("disk/Default/Cache/Cache_Data");
        let pinned = root.join("pinned-cache");
        if challenge {
            std::fs::rename(&directory, &pinned).unwrap();
            std::fs::create_dir(&directory).unwrap();
            std::fs::write(directory.join("0000000000000000_0"), b"outside grant").unwrap();
        }
        let endpoint = format!("http://{}\n", service.endpoint().local_addr());
        cache_probe_step("DevTools endpoint", input.write_all(endpoint.as_bytes()));
        let closed = cache_probe_step("browser shutdown acknowledgement", async { responses.next().await.transpose() })
            .expect("the probe confirms browser shutdown");
        assert_eq!(closed, "closed");
        service.wait_for_shutdown().unwrap();
        if challenge {
            assert_eq!(std::fs::read(directory.join("0000000000000000_0")).unwrap(), b"outside grant");
            assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
            std::fs::remove_dir_all(&directory).unwrap();
            std::fs::rename(&pinned, &directory).unwrap();
        }
        assert_eq!(counter.active(), 0);
    }
    drop(input);
    let status = cache_probe_step("probe exit", peer.status());
    assert!(status.success(), "the origin and CDP cache results must match across restarts: {status}");
    std::fs::remove_dir_all(root).unwrap();
}

fn cache_probe_step<T>(phase: &str, step: impl Future<Output = std::io::Result<T>>) -> T {
    smol::block_on(smol::future::or(step, async {
        smol::Timer::after(Duration::from_secs(120)).await;
        panic!("cache restart probe timed out waiting for {phase}");
    })).unwrap_or_else(|error| panic!("cache restart probe failed during {phase}: {error}"))
}

#[test]
fn navigation_referrers_use_the_frozen_wire_policy() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp").join(format!("navigation-referrers-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_referrer.py");
    let child = Command::new("python3").args(["-B"]).arg(script).arg(&root).stdin(Stdio::piped()).stdout(Stdio::piped())
        .spawn().expect("the request referrer probe starts");
    let mut probe = FixtureProbe(child);
    let mut input = probe.0.stdin.take().expect("the request probe accepts an endpoint");
    let mut replies = BufReader::new(probe.0.stdout.take().expect("the request probe reports its SOCKS address")).lines();
    let relay = replies.next().expect("the probe publishes a SOCKS address").unwrap().parse().unwrap();
    assert_eq!(replies.next().expect("the probe asks to start the browser").unwrap(), "start");
    let counter = Arc::new(ConnectionCounter::default());
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay, Arc::clone(&counter), fixture_tls).unwrap();
    writeln!(input, "http://{}", service.endpoint().local_addr()).unwrap();
    assert_eq!(replies.next().expect("the probe closes the browser").unwrap(), "closed");
    service.wait_for_shutdown().unwrap();
    assert!(probe.0.wait().unwrap().success(), "origin headers must match the frozen navigations");
    assert_eq!(counter.active(), 0);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn hsts_navigation_reports_the_frozen_internal_redirect() {
    let timeout = Duration::from_secs(30);
    let seed = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nStrict-Transport-Security: max-age=120\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nok".to_vec(),
        closing: Closing::CloseNotify,
    }).with_read_timeout(timeout);
    let answer = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(), closing: Closing::CloseNotify,
    }).with_read_timeout(timeout);
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![seed, answer]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_hsts.py");
    let output = Command::new("python3").arg("-B").arg(script).arg("--candidate").arg(format!("http://{}", service.endpoint().local_addr()))
        .output().expect("the HSTS CDP probe runs");
    assert!(output.status.success(), "{}\nRelay: {:#?}", String::from_utf8_lossy(&output.stderr), relay.observations());
    assert_eq!(*relay.observations().connect_target.lock().unwrap(), "verified.https.test:443");
    drop(service);
    relay.stop_and_join();
}

#[test]
fn hsts_profile_restarts_and_hands_off_to_the_frozen_browser() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("hsts-profile-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let origin = |header: &str| HttpsOrigin::new(OriginScript::Respond {
        response: format!("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n{header}Cache-Control: no-store\r\nConnection: close\r\n\r\nok").into_bytes(),
        closing: Closing::CloseNotify,
    });
    let mut replies = vec![origin("Strict-Transport-Security: max-age=3600\r\n"), origin("")];
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_hsts.py");
    let mut command = Command::new("python3");
    command.arg("-B").arg(script).arg(&root).arg("--handoff");
    let profile = root.join("profile");
    let mut profiles = vec![&profile, &profile];
    let frozen_profile = root.join("frozen-profile");
    if let Some(browser) = std::env::var_os("MANGANESE_FROZEN_CHROME") {
        command.arg("--frozen-browser").arg(browser);
        profiles.push(&frozen_profile);
        replies.push(origin(""));
    }
    let mut relay = spawn_relay(RelayMode::HttpsSequence(replies));
    let child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut fixture = FixtureProbe(child);
    let mut input = fixture.0.stdin.take().unwrap();
    let mut output = BufReader::new(fixture.0.stdout.take().unwrap()).lines();
    for directory in profiles {
        assert_eq!(output.next().expect("probe requests another browser").unwrap(), "start");
        let service = NavigationService::start_with_profile(SocketAddr::from(([127, 0, 0, 1], 0)),
            relay.address(), Arc::clone(relay.counter()), fixture_tls, directory.clone()).unwrap();
        writeln!(input, "http://{}", service.endpoint().local_addr()).unwrap();
        assert_eq!(output.next().expect("probe closes the browser").unwrap(), "closed");
        service.wait_for_shutdown().unwrap();
        assert_eq!(std::mem::take(&mut *relay.observations().connect_target.lock().unwrap()), "verified.https.test:443");
    }
    assert!(fixture.0.wait().unwrap().success());
    relay.stop_and_join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn hsts_profile_accepts_relative_user_data_directory() {
    let root = Path::new("../../.work/tmp").join(format!("hsts-relative-{}", std::process::id()));
    let default = root.join("Default");
    std::fs::create_dir_all(&default).unwrap();
    let path = default.join("TransportSecurity");
    let relay = spawn_relay(RelayMode::Capture { response: Vec::new() });
    let start = || NavigationService::start_with_profile(SocketAddr::from(([127, 0, 0, 1], 0)),
        relay.address(), Arc::clone(relay.counter()), fixture_tls, root.clone());
    std::fs::write(&path, br#"{"version":3,"sts":[]}"#).unwrap();
    let error = start().err().expect("relative profile must read existing HSTS state");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    std::fs::write(&path, br#"{"version":2,"sts":[]}"#).unwrap();
    start().unwrap().shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn hsts_profile_rejects_unreadable_state_without_overwriting_it() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("hsts-invalid-profile-{}", std::process::id()));
    let default = root.join("Default");
    std::fs::create_dir_all(&default).unwrap();
    let path = default.join("TransportSecurity");
    let future_profile = br#"{"version":3,"sts":[]}"#;
    std::fs::write(&path, future_profile).unwrap();
    let relay = spawn_relay(RelayMode::Capture { response: Vec::new() });
    let start = || NavigationService::start_with_profile(SocketAddr::from(([127, 0, 0, 1], 0)),
        relay.address(), Arc::clone(relay.counter()), fixture_tls, root.clone());
    let error = start().err().expect("unsupported HSTS must prevent a downgrade during startup");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(std::fs::read(&path).unwrap(), future_profile);
    std::fs::remove_file(&path).unwrap();
    let outside = root.join("outside");
    let empty_profile = br#"{"version":2,"sts":[]}"#;
    std::fs::write(&outside, empty_profile).unwrap();
    std::os::unix::fs::symlink(&outside, &path).unwrap();
    assert!(start().is_err(), "HSTS input must be local to the open profile directory");
    assert_eq!(std::fs::read(&outside).unwrap(), empty_profile);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "requires the pinned Chromium source table in MANGANESE_HSTS_PRELOAD and frozen Hydrogen in MANGANESE_FROZEN_CHROME"]
fn hsts_static_preloads_match_frozen_navigation_and_relay_targets() {
    let source = std::env::var_os("MANGANESE_HSTS_PRELOAD").expect("fetch transport_security_state_static.json");
    let native = std::env::var_os("MANGANESE_FROZEN_CHROME").expect("locate the frozen Hydrogen browser");
    let bytes = std::fs::read(source).unwrap();
    let hsts_preloads = Some(HstsPreloads::from_hydrogen_snapshot(&bytes).unwrap());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("hsts-static-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_hsts.py");
    let child = Command::new("python3").arg("-B").arg(script).arg(&root).arg("--preloads")
        .arg("--frozen-browser").arg(native).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut fixture = FixtureProbe(child);
    let mut input = fixture.0.stdin.take().unwrap();
    let mut output = BufReader::new(fixture.0.stdout.take().unwrap()).lines();
    let relay = output.next().expect("probe publishes the refusing SOCKS relay").unwrap().parse().unwrap();
    assert_eq!(output.next().expect("probe requests the candidate browser").unwrap(), "start");
    let profile = NavigationProfile { directory: root.join("profile"), disk_cache_root: None, adblock_seed: None, hsts_preloads };
    let counter = Arc::new(ConnectionCounter::default());
    let service = NavigationService::start_with_profile_storage(SocketAddr::from(([127, 0, 0, 1], 0)),
        relay, Arc::clone(&counter), fixture_tls, profile).unwrap();
    writeln!(input, "http://{}", service.endpoint().local_addr()).unwrap();
    assert_eq!(output.next().expect("probe closes the browser").unwrap(), "closed");
    service.wait_for_shutdown().unwrap();
    assert!(fixture.0.wait().unwrap().success());
    assert_eq!(counter.active(), 0);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "requires an extracted frozen Hydrogen browser in MANGANESE_FROZEN_CHROME"]
fn automatic_https_upgrade_and_fallback_match_frozen_navigation() {
    run_document_policy_probe("document_https_upgrades.py", &["--compare"], &["candidate"]);
}

#[test]
#[ignore = "requires an extracted frozen Hydrogen browser in MANGANESE_FROZEN_CHROME"]
fn authentication_after_https_upgrade_matches_frozen_navigation() {
    run_trusting_policy_probe("document_https_upgrades.py", &["--authentication"], &["candidate"], TLS_FIXTURE_ROOT);
}

#[test]
#[ignore = "requires an extracted frozen Hydrogen browser in MANGANESE_FROZEN_CHROME"]
fn certificate_transparency_compliance_matches_frozen_navigation() {
    run_trusting_policy_probe("document_ct_compliance.py", &[], &["candidate"], TLS_FIXTURE_ROOT);
}

/// The CA of the harness's `*.example.io` TLS origins.
const TLS_FIXTURE_ROOT: &[u8] = include_bytes!("../../../oracle/harness/devtools-endpoint/tls-fixture-root.der");

fn trusting(anchor: &[u8]) -> tls_client::BrowserTls {
    let entry = tls_client::TrustEntry { kind: tls_client::TrustKind::Anchor, der: anchor.to_vec(), dns_names: Vec::new(), cidrs: Vec::new() };
    tls_client::BrowserTls::new(tls_client::CertificatePolicy::new(vec![entry]))
}

#[test]
#[ignore = "requires an extracted frozen Hydrogen browser in MANGANESE_FROZEN_CHROME"]
fn automatic_https_fallback_allowance_reopens_in_both_browsers() {
    run_document_policy_probe("document_https_upgrades.py", &["--profile-handoff"], &["native", "candidate"]);
}

#[test]
#[ignore = "requires an extracted frozen Hydrogen browser in MANGANESE_FROZEN_CHROME"]
fn document_interception_matches_frozen_navigation() {
    run_document_policy_probe("document_interception.py", &[], &["candidate"]);
}

#[test]
#[ignore = "requires an extracted frozen Hydrogen browser in MANGANESE_FROZEN_CHROME"]
fn document_authentication_matches_frozen_navigation() {
    run_document_policy_probe("document_auth.py", &[], &["candidate"]);
}

#[test]
#[ignore = "requires an extracted frozen Hydrogen browser in MANGANESE_FROZEN_CHROME"]
fn document_outcomes_match_frozen_navigation() {
    run_document_policy_probe("document_outcomes.py", &[], &["candidate"]);
}

#[test]
#[ignore = "requires an extracted frozen Hydrogen browser in MANGANESE_FROZEN_CHROME"]
fn refused_download_history_matches_frozen_navigation() {
    run_document_policy_probe("document_download_rows.py", &[], &["candidate", "reopen"]);
}

#[test]
#[ignore = "requires an extracted frozen Hydrogen browser in MANGANESE_FROZEN_CHROME"]
fn refused_download_bodies_match_frozen_navigation() {
    run_trusting_policy_probe("document_download_refusal.py", &[], &["candidate"], TLS_FIXTURE_ROOT);
}

fn run_document_policy_probe(script: &str, args: &[&str], profiles: &[&str]) {
    run_trusting_policy_probe(script, args, profiles, ROOT);
}

/// Runs a policy probe whose candidate trusts `anchor` alone.
fn run_trusting_policy_probe(script: &str, args: &[&str], profiles: &[&str], anchor: &'static [u8]) {
    let native = std::env::var_os("MANGANESE_FROZEN_CHROME").expect("locate the frozen Hydrogen browser");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint").join(script);
    for transport in [CacheProbeTransport::Local, CacheProbeTransport::Process] {
        let root = std::env::var_os("TMPDIR").map(PathBuf::from)
            .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp"));
        let child = Command::new("python3").arg("-B").arg(&script).arg(root).args(args)
            .arg("--frozen-browser").arg(&native).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut fixture = FixtureProbe(child);
        let mut input = fixture.0.stdin.take().unwrap();
        let mut output = BufReader::new(fixture.0.stdout.take().unwrap()).lines();
        let scratch = PathBuf::from(output.next().expect("probe publishes its profile root").unwrap());
        let relay = output.next().expect("probe publishes the SOCKS relay").unwrap().parse().unwrap();
        let share = scratch.join("share");
        std::fs::create_dir(&share).unwrap();
        for name in profiles {
            assert_eq!(output.next().expect("probe requests the candidate browser").unwrap(), "start");
            let counter = Arc::new(ConnectionCounter::default());
            let address = SocketAddr::from(([127, 0, 0, 1], 0));
            let directory = scratch.join(name);
            let service = match transport {
                CacheProbeTransport::Local => NavigationService::start_with_profile_and_download_directory(address, relay, Arc::clone(&counter), move || trusting(anchor), directory, share.clone()),
                CacheProbeTransport::Process => {
                    let profile = NavigationProfile { directory, disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
                    NavigationService::start_process_with_profile(address, trusting_witness_role(relay, anchor), profile, share.clone())
                }
            }.unwrap();
            writeln!(input, "http://{}", service.endpoint().local_addr()).unwrap();
            assert_eq!(output.next().expect("probe closes the browser").unwrap(), "closed");
            service.wait_for_shutdown().unwrap();
            assert_eq!(counter.active(), 0);
        }
        assert!(fixture.0.wait().unwrap().success(), "the browsers differ over the {transport:?} transport");
    }
}

#[test]
fn the_appliance_client_saves_received_attachments_in_its_download_share() {
    run_document_download_probe("local", 0, DownloadProbeProfile::VerifyHistory, |address, relay, downloads, profile| {
        NavigationService::start_with_profile_and_download_directory(address, relay.address(), Arc::clone(relay.counter()), fixture_tls, profile, downloads).unwrap()
    });
}

#[test]
fn the_network_process_streams_downloads_and_recovers_interrupted_responses() {
    run_document_download_probe("process", 0, DownloadProbeProfile::VerifyHistory, |address, relay, downloads, directory| {
        let profile = NavigationProfile { directory, disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
        NavigationService::start_process_with_profile(address, profile_witness_role(relay.address()), profile, downloads).unwrap()
    });
}


#[test]
fn a_reopened_browser_recognizes_the_guid_of_its_completed_download() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp").join(format!("download-history-{}", std::process::id()));
    let share = root.join("share");
    let profile = root.join("profile");
    std::fs::create_dir_all(&share).unwrap();
    std::fs::create_dir_all(profile.join("Default")).unwrap();
    let mut previous = None;
    if let Some(seed) = std::env::var_os("MANGANESE_DOWNLOAD_HISTORY_SEED") {
        std::fs::copy(seed, profile.join("Default/History")).unwrap();
        previous = Some(std::env::var("MANGANESE_DOWNLOAD_HISTORY_GUID").expect("the GUID in the seed profile"));
    }
    for read_only in [false, true] {
        let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_download_history.py");
        let mut command = Command::new("python3");
        command.arg("-B").arg(probe);
        if let Some(guid) = &previous { command.arg("--guid").arg(guid); }
        if read_only { command.arg("--read-only"); }
        let mut peer = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut output = BufReader::new(peer.stdout.take().unwrap());
        let mut origin = String::new();
        output.read_line(&mut origin).unwrap();
        let mut relay = spawn_relay(RelayMode::Forward(origin.trim().parse().unwrap()));
        let service = NavigationService::start_with_profile_and_download_directory(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(),
            Arc::clone(relay.counter()), fixture_tls, profile.clone(), share.clone()).unwrap();
        writeln!(peer.stdin.take().unwrap(), "http://{}", service.endpoint().local_addr()).unwrap();
        if !read_only {
            let mut guid = String::new();
            output.read_line(&mut guid).unwrap();
            previous = Some(guid.trim().to_owned());
        }
        assert!(peer.wait().unwrap().success(), "the browser recognizes the download in its own profile");
        drop(service);
        relay.stop_and_join();
    }
    assert_eq!(std::fs::read(share.join("history.bin")).unwrap(), b"history");
    if std::env::var_os("MANGANESE_DOWNLOAD_HISTORY_SEED").is_some() {
        eprintln!("profile handoff {} {}", profile.display(), previous.unwrap());
    } else {
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn downloads_reopen_after_sigkill_and_cancel_on_browser_close() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("download-checkpoint-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/download-restart/candidate_checkpoint.py");
    for mode in ["local", "process"] {
        let directory = root.join(mode);
        let output = Command::new("python3").arg("-B").arg(&probe)
            .args([env!("CARGO_BIN_EXE_network-role-witness"), mode]).arg(&directory).output().unwrap();
        assert!(output.status.success(), "{mode}: {}", String::from_utf8_lossy(&output.stderr));
        let mut guids = std::str::from_utf8(&output.stdout).unwrap().lines();
        let clean_guid = guids.next().unwrap();
        let abrupt_guid = guids.next().unwrap();
        let mut clean = profile_downloads::DownloadStore::open(&directory.join("clean/profile")).unwrap();
        assert!(clean.get(clean_guid).unwrap().is_none());
        assert!(clean.records().unwrap().is_empty());
        clean.close().unwrap();
        let mut abrupt = profile_downloads::DownloadStore::open(&directory.join("abrupt/profile")).unwrap();
        let record = abrupt.get(abrupt_guid).unwrap().unwrap();
        assert_eq!(record.checkpoint.received_bytes, 131072);
        assert_eq!(abrupt.records().unwrap().len(), 1);
        abrupt.close().unwrap();
        for case in ["exact", "short", "extra", "alter", "early", "weak", "redirect-full"] {
            let mut recovered = profile_downloads::DownloadStore::open(&directory.join(format!("resume-{case}/profile"))).unwrap();
            assert!(recovered.records().unwrap().is_empty(), "{mode}/{case} kept a completed checkpoint");
            recovered.close().unwrap();
        }
        for case in ["symlink", "validator-mismatch", "redirect-range"] {
            let mut rejected = profile_downloads::DownloadStore::open(&directory.join(format!("resume-{case}/profile"))).unwrap();
            let saved = rejected.get(abrupt_guid).unwrap().expect("the failed resume can still be retried");
            assert_eq!(saved.checkpoint.received_bytes, 131072);
            rejected.close().unwrap();
        }
        let mut rejected = profile_downloads::DownloadStore::open(&directory.join("resume-redirect-cross/profile")).unwrap();
        assert_eq!(rejected.records().unwrap().len(), 1, "{mode} lost the cross-origin redirect checkpoint");
        rejected.close().unwrap();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "requires a pinned Hydrogen capture from the appliance-abrupt download witness"]
fn both_transports_resume_a_frozen_hydrogen_download_in_its_profile() {
    let capture = std::env::var_os("MANGANESE_NATIVE_DOWNLOAD_CAPTURE").expect("native download capture");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("resume-native-download-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/download-restart/candidate_checkpoint.py");
    for mode in ["local", "process"] {
        let directory = root.join(mode);
        let output = Command::new("python3").arg("-B").arg(&probe)
            .args([env!("CARGO_BIN_EXE_network-role-witness"), mode]).arg(&directory).arg(&capture).output().unwrap();
        assert!(output.status.success(), "{mode}: {}", String::from_utf8_lossy(&output.stderr));
        let mut recovered = profile_downloads::DownloadStore::open(&directory.join("profile")).unwrap();
        assert!(recovered.records().unwrap().is_empty(), "{mode} retained a completed checkpoint");
        recovered.close().unwrap();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "requires a pinned Hydrogen capture from the trusted HTTPS download witness"]
fn both_transports_resume_a_verified_https_download() {
    let capture = std::env::var_os("MANGANESE_TLS_DOWNLOAD_CAPTURE").expect("native TLS download capture");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("resume-native-tls-download-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/download-restart/candidate_tls_resume.py");
    for mode in ["local", "process"] {
        let directory = root.join(mode);
        let output = Command::new("python3").arg("-B").arg(&probe)
            .args([env!("CARGO_BIN_EXE_network-role-witness"), mode]).arg(&capture).arg(&directory).output().unwrap();
        assert!(output.status.success(), "{mode}: {}", String::from_utf8_lossy(&output.stderr));
        let mut verified = profile_downloads::DownloadStore::open(&directory.join("verified/profile")).unwrap();
        assert!(verified.records().unwrap().is_empty(), "{mode} retained a completed TLS checkpoint");
        verified.close().unwrap();
        let mut untrusted = profile_downloads::DownloadStore::open(&directory.join("untrusted/profile")).unwrap();
        let retained = untrusted.records().unwrap();
        assert_eq!(retained.len(), 1);
        assert_eq!(retained[0].checkpoint.received_bytes, 131072);
        untrusted.close().unwrap();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_published_download_is_reconciled_after_the_history_write_fails() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("download-publication-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/download-restart/candidate_publication.py");
    for mode in ["local", "process"] {
        let directory = root.join(mode);
        let output = Command::new("python3").arg("-B").arg(&probe)
            .args([env!("CARGO_BIN_EXE_network-role-witness"), mode]).arg(&directory).output().unwrap();
        assert!(output.status.success(), "{mode}: {}", String::from_utf8_lossy(&output.stderr));
        let guid = std::str::from_utf8(&output.stdout).unwrap().trim();
        for case in ["published", "staged", "changed"] {
            let mut store = profile_downloads::DownloadStore::open(&directory.join(format!("{case}/profile"))).unwrap();
            let record = store.get(guid).unwrap();
            assert_eq!(record.is_some(), case == "changed", "{mode}/{case} checkpoint state");
            if let Some(record) = record { assert_eq!(record.partial_hash().len(), 32); }
            store.close().unwrap();
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn abandoning_a_resume_closes_the_origin_and_keeps_the_checkpoint() {
    use profile_downloads::{Checkpoint, DownloadRecord, DownloadStore};
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("abandoned-download-resume-{}", std::process::id()));
    let guid = "80000000-0000-4000-8000-000000000001";
    for mode in ["local", "process"] {
        let profile = root.join(mode).join("profile");
        let share = root.join(mode).join("downloads");
        std::fs::create_dir_all(&share).unwrap();
        let mut store = DownloadStore::open_or_create(&profile).unwrap();
        let mut saved = DownloadRecord::new(Checkpoint {
            guid: guid.to_owned(), url_chain: vec!["http://forms.test/attachment".to_owned()], etag: String::new(), last_modified: String::new(),
            total_bytes: 8, received_bytes: 0, state: 0, interrupt_reason: 0, current_path: Default::default(),
            target_path: Path::new("/home/browser/Downloads/abandoned.bin").to_owned(),
        }).unwrap();
        store.put(&mut saved).unwrap();
        store.close().unwrap();
        let (arrival, started) = smol::channel::bounded(1);
        let (observed, left) = smol::channel::bounded(1);
        let (release, released) = std::sync::mpsc::sync_channel(1);
        let mut relay = spawn_relay(RelayMode::Stall { request_seen: arrival, release: released, observed });
        let address = SocketAddr::from(([127, 0, 0, 1], 0));
        let service = if mode == "local" {
            NavigationService::start_with_profile_and_download_directory(address, relay.address(), Arc::clone(relay.counter()),
                fixture_tls, profile.clone(), share)
        } else {
            NavigationService::start_process_with_profile(address, profile_witness_role(relay.address()),
                NavigationProfile { directory: profile.clone(), disk_cache_root: None, adblock_seed: None, hsts_preloads: None }, share)
        }.unwrap();
        let mut resume = Box::pin(service.resume_download(guid));
        assert!(smol::block_on(smol::future::poll_once(resume.as_mut())).is_none());
        smol::block_on(smol::future::or(async {
            started.recv().await.unwrap_or_else(|_| panic!("{mode} relay exited before reaching the held origin"));
        }, smol::future::or(async {
            let result = resume.as_mut().await;
            panic!("{mode} resume finished before the held origin: {result:?}");
        }, async {
            smol::Timer::after(Duration::from_secs(30)).await;
            panic!("{mode} did not reach the held origin");
        })));
        drop(resume);
        release.send(()).unwrap();
        smol::block_on(smol::future::or(async {
            left.recv().await.unwrap_or_else(|_| panic!("{mode} relay exited before observing cancellation"));
        }, async {
            smol::Timer::after(Duration::from_secs(30)).await;
            panic!("{mode} did not release the held origin");
        }));
        assert!(relay.observations().peer_closed.load(std::sync::atomic::Ordering::Acquire), "{mode} stopped the abandoned transfer");
        drop(service);
        relay.stop_and_join();
        let mut store = DownloadStore::open(&profile).unwrap();
        assert!(store.get(guid).unwrap().is_some(), "{mode} can still resume the download");
        store.close().unwrap();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "compares with the frozen browser's observations in MANGANESE_SNIFFING_REFERENCE; run make box BOX=downloads"]
fn downloads_and_navigations_report_the_types_the_frozen_browser_sniffs() {
    let lane = std::env::var("MANGANESE_SNIFFING_LANE").expect("the sniffing case set");
    let reference = std::env::var_os("MANGANESE_SNIFFING_REFERENCE").expect("the frozen browser observations");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_sniffing.py");
    let mut failed = Vec::new();
    for transport in [CacheProbeTransport::Local, CacheProbeTransport::Process] {
        eprintln!("sniffing over the {transport:?} transport");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
            .join(format!("sniffing-{transport:?}-{}", std::process::id()));
        std::fs::create_dir_all(root.join("downloads")).unwrap();
        let profile = root.join("profile");
        let child = Command::new("python3").arg("-B").arg(&script).arg(&lane).arg("--reference").arg(&reference)
            .arg("--profile").arg(&profile).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut fixture = FixtureProbe(child);
        let mut input = fixture.0.stdin.take().unwrap();
        let mut output = BufReader::new(fixture.0.stdout.take().unwrap()).lines();
        let origin = output.next().expect("probe publishes its origin").unwrap().parse().unwrap();
        let mut relay = spawn_relay(RelayMode::Forward(origin));
        for _ in 0..2 {
            assert_eq!(output.next().expect("probe requests the candidate browser").unwrap(), "start");
            let address = SocketAddr::from(([127, 0, 0, 1], 0));
            let downloads = root.join("downloads");
            let service = match transport {
                CacheProbeTransport::Local => NavigationService::start_with_profile_and_download_directory(address, relay.address(),
                    Arc::clone(relay.counter()), || trusting(TLS_FIXTURE_ROOT), profile.clone(), downloads),
                CacheProbeTransport::Process => {
                    let profile = NavigationProfile { directory: profile.clone(), disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
                    NavigationService::start_process_with_profile(address, trusting_witness_role(relay.address(), TLS_FIXTURE_ROOT), profile, downloads)
                }
            }.unwrap();
            writeln!(input, "http://{}", service.endpoint().local_addr()).unwrap();
            assert_eq!(output.next().expect("probe closes the browser").unwrap(), "closed");
            service.wait_for_shutdown().unwrap();
        }
        writeln!(input, "stopped").unwrap();
        if !fixture.0.wait().unwrap().success() { failed.push(format!("{transport:?}")); }
        relay.stop_and_join();
        std::fs::remove_dir_all(root).unwrap();
    }
    assert!(failed.is_empty(), "the browsers differ over the {failed:?} transports");
}
