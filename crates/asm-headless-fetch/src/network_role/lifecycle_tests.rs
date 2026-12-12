use std::collections::BTreeSet;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::Duration;

use profile_cookies::{CookieStore, SessionCookies, StoreConfig};

use super::cookie_persistence::{BrowserStore, BrowserStoreCleanup};
use super::document_lifetime_tests::launch;
use super::{BodyDelivery, DocumentTransfer, RequestError, RequestFields, RequestParameters};
use crate::NavigationService;
use crate::debugger_cookies::Operation;
use crate::process_documents::ProcessDocuments;
use crate::resource_fetch::HeadAction;
use crate::test_support::{RelayMode, spawn_relay};

#[derive(Debug, PartialEq, Eq)]
struct Resources {
    descriptors: usize,
    children: BTreeSet<u32>,
    role_threads: usize,
}

impl Resources {
    fn current() -> Self {
        let descriptors = fs::read_dir("/proc/self/fd").unwrap().count();
        let mut children = BTreeSet::new();
        let mut role_threads = 0;
        for task in fs::read_dir("/proc/self/task").unwrap() {
            let task = task.unwrap().path();
            let name = match fs::read_to_string(task.join("comm")) {
                Ok(name) => name,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => panic!("read task name: {error}"),
            };
            if matches!(name.trim_end(), "page-navigation" | "devtools-endpoi" | "network-file-br" | "cookie-profile") {
                role_threads += 1;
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
        response: b"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=x\r\nContent-Length: 1000\r\nConnection: close\r\n\r\nfirst".to_vec(),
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

fn shutdown_during_cookie_persistence(database: &std::path::Path) {
    use devtools_endpoint::cookie_access::CookieMethod;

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
        let operation = Operation::decode(CookieMethod::SetMany, false, payload.as_bytes()).ok().unwrap();
        let mut request = std::pin::pin!(documents.manage_cookies(operation));
        smol::future::or(async { applying.recv().await.unwrap() }, async {
            let _ = request.as_mut().await;
            panic!("cookie management completed while SQLite was paused");
        }).await;
        documents.close();
        assert!(!worker.is_finished());
        release.send(()).unwrap();
        request.await.unwrap();
        worker.await.unwrap();
    })));
    smol::block_on(cleanup.finish()).unwrap();
    let mut reopened = CookieStore::open(database, config).unwrap();
    let rows = reopened.load().unwrap().cookies;
    assert_eq!(rows.iter().map(|cookie| cookie.name.as_str()).collect::<Vec<_>>(), ["drained"]);
    reopened.close().unwrap();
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
    assert_eq!(live.role_threads, baseline.role_threads + 1, "seeded file broker task");
    assert!(role.close().unwrap().success());
    assert_eq!(Resources::current(), baseline);

    let root = std::env::temp_dir().join(format!("manganese-lifetimes-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    shutdown_during_connect();
    assert_eq!(Resources::current(), baseline, "after SOCKS connect");
    shutdown_during_body_streaming();
    assert_eq!(Resources::current(), baseline, "after body streaming");
    shutdown_during_cookie_persistence(&root.join("Cookies"));
    assert_eq!(Resources::current(), baseline, "after cookie persistence");
    fs::remove_dir_all(root).unwrap();
}
