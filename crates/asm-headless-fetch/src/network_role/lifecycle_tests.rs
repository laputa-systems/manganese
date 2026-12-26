use std::collections::BTreeSet;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpStream;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use profile_cookies::{CookieStore, SessionCookies, StoreConfig};

use super::cookie_persistence::{BrowserStore, BrowserStoreCleanup};
use super::document_lifetime_tests::launch;
use super::{BodyDelivery, DocumentTransfer, RequestError, RequestFields, RequestParameters};
use crate::{CookieProfileOpenTimeout, NavigationProfile, NavigationService};
use debugger_cookies::Operation;
use crate::process_documents::ProcessDocuments;
use crate::resource_fetch::HeadAction;
use crate::test_support::{RelayMode, spawn_relay};

#[derive(Debug, PartialEq, Eq)]
struct Resources {
    descriptors: usize,
    children: BTreeSet<u32>,
    role_threads: BTreeSet<(u32, String)>,
}

impl Resources {
    fn settled(baseline: &Self) -> Self {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let current = Self::current();
            if current == *baseline || Instant::now() >= deadline { return current; }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn current() -> Self {
        let descriptors = fs::read_dir("/proc/self/fd").unwrap().count();
        let mut children = BTreeSet::new();
        let mut role_threads = BTreeSet::new();
        for task in fs::read_dir("/proc/self/task").unwrap() {
            let task = task.unwrap().path();
            let stat = match fs::read_to_string(task.join("stat")) {
                Ok(stat) => stat,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => panic!("read task status: {error}"),
            };
            let (identity, fields) = stat.rsplit_once(") ").expect("Linux task stat");
            let (tid, name) = identity.split_once(" (").expect("Linux task identity");
            // Linux can expose exited tasks in /proc until task cleanup completes.
            if matches!(name, "page-navigation" | "devtools-endpoi" | "network-file-br" | "cookie-profile") &&
                !matches!(fields.as_bytes()[0], b'Z' | b'X' | b'x') {
                role_threads.insert((tid.parse().unwrap(), name.to_owned()));
            }
            match fs::read_to_string(task.join("children")) {
                Ok(ids) => children.extend(ids.split_whitespace().map(|id| id.parse::<u32>().unwrap())),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => panic!("read children: {error}"),
            }
        }
        Self { descriptors, children, role_threads }
    }
}

async fn within<T>(case: &str, future: impl Future<Output = T>) -> T {
    smol::future::or(future, async {
        smol::Timer::after(Duration::from_secs(30)).await;
        panic!("{case} did not finish");
    }).await
}

#[test]
#[ignore = "requires the Blink launcher and isolated descriptor and child counts"]
fn renderer_releases_frame_and_process() {
    use std::io::Read;
    let launcher = std::env::var_os("MANGANESE_LAUNCHER").expect("renderer launcher");
    let baseline = Resources::current();
    for (page, inspect) in [
        (b"<p>first</p>".as_slice(), false),
        (b"<script>document.title='live'</script>", true),
    ] {
        let mut command = Command::new(&launcher);
        command.arg("--renderer-role").env_clear();
        let (channel, mut process) = services::NetworkProcess::spawn(command).unwrap().into_parts();
        let mut stream = channel.into_stream();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        stream.write_all(&200_i32.to_le_bytes()).unwrap();
        for field in [b"http://renderer.test/".as_slice(), b"text/html", page] {
            stream.write_all(&(field.len() as u32).to_le_bytes()).unwrap();
            stream.write_all(field).unwrap();
        }
        let mut events = [0; 2];
        stream.read_exact(&mut events).unwrap();
        assert_eq!(events, [1, 2]);
        if inspect {
            let message = br#"{"id":1,"method":"Runtime.evaluate","params":{"expression":"document.title","returnByValue":true}}"#;
            stream.write_all(&1_i32.to_le_bytes()).unwrap();
            for field in [b"Runtime.evaluate".as_slice(), message] {
                stream.write_all(&(field.len() as u32).to_le_bytes()).unwrap();
                stream.write_all(field).unwrap();
            }
            let mut size = [0; 4];
            stream.read_exact(&mut size).unwrap();
            let size = u32::from_le_bytes(size) as usize;
            assert!((1..=32 << 20).contains(&size));
            let mut reply = vec![0; size];
            stream.read_exact(&mut reply).unwrap();
            let reply: serde_json_lenient::Value = serde_json_lenient::from_slice(&reply).unwrap();
            assert_eq!(reply["id"], 1);
            assert_eq!(reply["result"]["result"]["value"], "live");
        }
        let live = Resources::current();
        assert!(live.children.contains(&process.id()));
        assert!(live.descriptors > baseline.descriptors);
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(status) = process.try_wait().unwrap() {
                assert!(status.success(), "renderer exited with {status}");
                break;
            }
            assert!(Instant::now() < deadline, "renderer shutdown timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
        drop((stream, process));
        assert_eq!(Resources::settled(&baseline), baseline);
    }
}

fn shutdown_during_connect() {
    let (greeting, received) = smol::channel::bounded(1);
    let (eof, closed) = smol::channel::bounded(1);
    let mut relay = spawn_relay(RelayMode::StallHandshake { greeting_seen: greeting, observed: eof });
    let browser = NavigationService::start_with_network_role("127.0.0.1:0".parse().unwrap(), launch(relay.address())).unwrap();
    let mut connection = TcpStream::connect(browser.endpoint().local_addr()).unwrap();
    connection.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    connection.write_all(b"PUT /json/new?http://forms.test/connect HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
    let mut client = BufReader::new(connection);
    let mut status = String::new();
    client.read_line(&mut status).unwrap();
    assert!(status.starts_with("HTTP/1.1 200 "), "{status:?}");
    smol::block_on(within("SOCKS greeting", received.recv())).unwrap();
    browser.shutdown().unwrap();
    smol::block_on(within("relay EOF", closed.recv())).unwrap();
    assert!(relay.observations().peer_closed.load(Ordering::SeqCst));
    relay.stop_and_join();
}

fn shutdown_during_body_streaming() {
    let mut relay = spawn_relay(RelayMode::Replay {
        response: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Disposition: attachment; filename=x\r\nContent-Length: 1000\r\nConnection: close\r\n\r\nfirst".to_vec(),
        hold_open: true,
    });
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(within("body stream teardown", async {
        let collector = diagnostics::Collector::new(64, 4096);
        let diagnostics = std::sync::Arc::new(std::sync::OnceLock::from(collector.clone()));
        let (documents, worker) = ProcessDocuments::start(&executor, launch(relay.address()), diagnostics);
        let (seen, first) = smol::channel::bounded(1);
        let url = "http://forms.test/body";
        let fields = RequestFields::from_info(crate::navigation_request_info(url), documents.headers.as_ref());
        let parameters = RequestParameters::Document { fields, transfer: DocumentTransfer::Navigation, capture_cache_body: false };
        let mut request = std::pin::pin!(documents.request_with_body(url, parameters, None, |head| async move {
            assert_eq!(head.delivery, BodyDelivery::Download);
            Ok(HeadAction::Read)
        },
            |bytes| {
                let seen = seen.clone();
                async move {
                    seen.send(bytes).await.unwrap();
                    std::future::pending::<io::Result<()>>().await
                }
            }));
        let chunk = smol::future::or(async { first.recv().await.unwrap() }, async {
            let _ = request.as_mut().await;
            panic!("the request finished before streaming a chunk");
        }).await;
        assert_eq!(chunk, b"first");
        assert!(collector.take().records.iter().any(|record| record.name == "network.factory_started"));
        documents.close();
        worker.await.unwrap();
        assert!(matches!(request.await, Err(failure) if matches!(failure.error, RequestError::Control(_))));
    })));
    relay.stop_and_join();
}

fn shutdown_during_cookie_persistence(database: &std::path::Path, persistence_times_out: bool) {
    use devtools_endpoint::cookie_access::{CookieMethod, CookieTarget};

    let config = StoreConfig::new(SessionCookies::Restore, None);
    let cleanup = BrowserStoreCleanup::default();
    let mut started = BrowserStore::start(database.to_owned(), config.clone(), &cleanup).unwrap();
    let mut store = smol::block_on(within("cookie database startup", started.ready())).unwrap();
    let applying = store.observe_queued_apply();
    let pause = store.pause_handle();
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(within("cookie persistence teardown", async {
        let (documents, worker) = ProcessDocuments::start_with_cookie_store(&executor, launch("127.0.0.1:9".parse().unwrap()),
            Default::default(), store);
        assert_eq!(documents.navigation_cookie_header("https://forms.test/").await.unwrap(), "");
        let (release, blocked) = std::sync::mpsc::sync_channel(1);
        pause.pause(blocked).await.unwrap().recv().await.unwrap();
        let expiry = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 3600;
        let payload = format!(r#"{{"params":{{"cookies":[{{"name":"drained","value":"yes","url":"https://forms.test/","expires":{expiry}}}]}}}}"#);
        let operation = Operation::decode(CookieMethod::SetMany, CookieTarget::Page, payload.as_bytes()).ok().unwrap();
        let mut request = std::pin::pin!(documents.manage_cookies(operation));
        smol::future::or(async { applying.recv().await.unwrap() }, async {
            let _ = request.as_mut().await;
            panic!("cookie management completed while SQLite was paused");
        }).await;
        let shutdown_started = Instant::now();
        documents.close();
        assert!(!worker.is_finished());
        if persistence_times_out {
            let error = worker.await.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            let Err(error) = request.await else { panic!("accepted a cookie after shutdown timed out"); };
            assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
            let elapsed = shutdown_started.elapsed();
            let timeout = super::SHUTDOWN_TIMEOUT;
            assert!(elapsed >= timeout && elapsed < timeout + Duration::from_secs(2), "{elapsed:?}");
            release.send(()).unwrap();
        } else {
            release.send(()).unwrap();
            request.await.unwrap();
            worker.await.unwrap();
        }
    })));
    smol::block_on(cleanup.finish()).unwrap();
    let mut reopened = CookieStore::open(database, config).unwrap();
    let rows = reopened.load().unwrap().cookies;
    let expected: &[&str] = if persistence_times_out { &[] } else { &["drained"] };
    assert_eq!(rows.iter().map(|cookie| cookie.name.as_str()).collect::<Vec<_>>(), expected);
    reopened.close().unwrap();
    if persistence_times_out {
        println!("cookie persistence deadline: waiter got TimedOut, reopened store had no expired write");
    } else {
        println!("cookie persistence drain: acknowledged write survived reopen");
    }
}

fn startup_under_sqlite_lease(root: &std::path::Path, database: &str, process: bool) {
    let default = root.join("Default");
    fs::create_dir_all(&default).unwrap();
    let path = default.join(database);
    let config = StoreConfig::new(SessionCookies::Restore, None);
    CookieStore::open(&default.join("Cookies"), config.clone()).unwrap().close().unwrap();
    profile_history::HistoryStore::open_or_create(&default.join("History")).unwrap();
    let lease = fs::File::options().read(true).write(true).open(&path).unwrap();
    // SAFETY: F_SETLEASE takes an integer lease type and the File keeps the descriptor live.
    assert_eq!(unsafe { libc::fcntl(lease.as_raw_fd(), libc::F_SETLEASE, libc::F_WRLCK) }, 0,
        "acquiring a Linux write lease: {}", io::Error::last_os_error());
    // SAFETY: F_SETOWN takes an integer owner. Zero disables SIGIO for this live descriptor.
    assert_eq!(unsafe { libc::fcntl(lease.as_raw_fd(), libc::F_SETOWN, 0) }, 0);
    let unavailable = fs::File::options().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(&path).unwrap_err();
    assert_eq!(unavailable.kind(), io::ErrorKind::WouldBlock, "a blocking open must conflict with the lease");
    let baseline = Resources::current();
    let role = process.then(|| launch("127.0.0.1:9".parse().unwrap()));
    let profile = NavigationProfile { directory: root.to_owned(), disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
    let timeout = Duration::from_millis(500);
    let started = Instant::now();
    let error = NavigationService::start_for_profile_test("127.0.0.1:0".parse().unwrap(), role, profile, timeout).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{database}: {error}");
    assert_eq!(error.get_ref().is_some_and(|source| source.is::<CookieProfileOpenTimeout>()), database == "Cookies");
    assert!(started.elapsed() >= timeout && started.elapsed() < Duration::from_secs(5), "{database}: {:?}", started.elapsed());
    assert_eq!(Resources::settled(&baseline), baseline, "startup left resources behind for {database}");
    drop(lease);
    CookieStore::open(&default.join("Cookies"), config).unwrap().close().unwrap();
    profile_history::HistoryStore::open_or_create(&default.join("History")).unwrap();
    println!("{database} lease (process={process}): timed out, resources returned to baseline, both stores reopened");
}

#[test]
fn shutting_down_in_flight_releases_owned_resources() {
    let mut child = Command::new("timeout");
    child.args(["-k", "5", "120"]).arg(std::env::current_exe().unwrap());
    child.args(["--ignored", "--exact", "network_role::lifecycle_tests::isolated_teardown", "--nocapture"]);
    let status = child.status().unwrap();
    assert!(status.success(), "isolated teardown returned {status}");
}

#[test]
#[ignore = "requires an isolated process for descriptor and child counts"]
fn isolated_teardown() {
    smol::block_on(smol::Timer::after(Duration::ZERO));
    let (reader, writer) = std::os::unix::net::UnixStream::pair().unwrap();
    drop(smol::Async::new(reader).unwrap());
    drop(writer);
    let baseline = Resources::current();
    let descriptor = fs::File::open("/dev/null").unwrap();
    assert_eq!(Resources::current().descriptors, baseline.descriptors + 1, "seeded descriptor");
    drop(descriptor);
    let role = launch("127.0.0.1:9".parse().unwrap());
    let live = Resources::current();
    assert!(live.children.contains(&role.pid()), "seeded child");
    assert_eq!(live.role_threads.len(), baseline.role_threads.len() + 1, "seeded file broker task");
    assert!(role.close().unwrap().success());
    assert_eq!(Resources::settled(&baseline), baseline);

    let root = std::env::temp_dir().join(format!("manganese-lifetimes-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    startup_under_sqlite_lease(&root.join("process-cookies"), "Cookies", true);
    startup_under_sqlite_lease(&root.join("local-cookies"), "Cookies", false);
    startup_under_sqlite_lease(&root.join("process-history"), "History", true);
    assert_eq!(Resources::settled(&baseline), baseline, "after SQLite startup timeouts");
    shutdown_during_connect();
    assert_eq!(Resources::settled(&baseline), baseline, "after SOCKS connect");
    shutdown_during_body_streaming();
    assert_eq!(Resources::settled(&baseline), baseline, "after body streaming");
    shutdown_during_cookie_persistence(&root.join("Cookies"), false);
    assert_eq!(Resources::settled(&baseline), baseline, "after cookie persistence");
    shutdown_during_cookie_persistence(&root.join("ExpiredCookies"), true);
    assert_eq!(Resources::settled(&baseline), baseline, "after timed-out cookie persistence");
    fs::remove_dir_all(root).unwrap();
}
