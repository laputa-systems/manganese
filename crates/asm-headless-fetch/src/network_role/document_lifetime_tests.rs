use std::io;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use super::{NetworkRole, RequestError};
use crate::process_documents::ProcessDocuments;
use crate::test_support::{RelayMode, spawn_relay};

const COOKIE_PERSISTENCE_TEST_TIMEOUT: Duration = Duration::from_secs(120);

#[test]
#[ignore = "runs only as the bootstrapped network role"]
fn native_child() {
    let relay = std::env::var("MANGANESE_RESOURCE_TEST_RELAY").unwrap().parse().unwrap();
    crate::network_role::serve_with_inherited_trust_anchor(relay).unwrap();
}

pub(super) fn launch(address: std::net::SocketAddr) -> NetworkRole {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--ignored", "--exact", "network_role::document_lifetime_tests::native_child", "--nocapture"])
        .env("MANGANESE_RESOURCE_TEST_RELAY", address.to_string());
    NetworkRole::spawn_with_trust_anchor(command, crate::test_support::ROOT).unwrap()
}

#[test]
fn cookie_management_replies_after_persisting_sets_and_deletes() {
    use super::cookie_persistence::{BrowserStore, BrowserStoreCleanup};
    use super::{ClientMessage, ServerMessage};
    use debugger_cookies::{Operation, Reply};
    use devtools_endpoint::cookie_access::{CookieMethod, CookieTarget};
    use profile_cookies::{CookieStore, SessionCookies, StoreConfig};

    let path = std::env::var_os("TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir)
        .join(format!("cookie-management-persistence-{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    let database = path.join("Cookies");
    let config = StoreConfig::new(SessionCookies::Restore, None);
    let cleanup = BrowserStoreCleanup::default();
    let mut starting = BrowserStore::start(database.clone(), config.clone(), &cleanup).unwrap();
    let mut store = smol::block_on(starting.ready()).unwrap();
    let role = launch("127.0.0.1:9".parse().unwrap());
    let expiry = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 3600;
    let set = Operation::decode(CookieMethod::SetMany, CookieTarget::Page, &serde_json_lenient::to_vec(&serde_json_lenient::json!({
        "params": {"cookies": [
            {"name":"kept", "value":"one", "url":"https://forms.test/", "expires":expiry},
            {"name":"removed", "value":"two", "url":"https://forms.test/", "expires":expiry}
        ]}
    })).unwrap()).ok().unwrap();
    let delete = Operation::decode(CookieMethod::Delete, CookieTarget::Page,
        br#"{"params":{"name":"removed","url":"https://forms.test/"}}"#).ok().unwrap();

    smol::block_on(smol::future::or(async {
        let socket = &role.socket;
        store.initialize(socket).await.unwrap();
        for (id, operation, expected_changes) in [(1, set, 2), (2, delete, 1)] {
            socket.send(&ClientMessage::ManageCookies { id, operation }).await.unwrap();
            let Some(ServerMessage::CookiePersist { sequence, changes }) = socket.receive().await.unwrap() else {
                panic!("cookie mutation replied before requesting persistence");
            };
            assert_eq!(changes.len(), expected_changes);
            store.apply(socket, sequence, changes).await.unwrap();
            assert!(matches!(socket.receive().await.unwrap(),
                Some(ServerMessage::ManagedCookies { id: response, reply: Some(Reply::Done) }) if response == id));
        }
    }, async {
        smol::Timer::after(COOKIE_PERSISTENCE_TEST_TIMEOUT).await;
        panic!("cookie management witness timed out");
    }));
    assert!(role.close().unwrap().success());
    smol::block_on(store.close()).unwrap();
    let mut reopened = CookieStore::open(&database, config).unwrap();
    let rows = reopened.load().unwrap().cookies;
    assert_eq!(rows.iter().map(|cookie| cookie.name.as_str()).collect::<Vec<_>>(), ["kept"]);
    reopened.close().unwrap();
    std::fs::remove_dir_all(path).unwrap();
}

fn reserve_all_but(role: &NetworkRole, available: usize) -> Vec<services::RouterState> {
    let link = role.socket.node_link.as_ref().unwrap();
    let mut reservations = Vec::new();
    loop {
        match link.allocate_router_state() {
            Ok(state) => reservations.push(state),
            Err(error) if error.kind() == io::ErrorKind::OutOfMemory => break,
            Err(error) => panic!("cannot reserve router states: {error}"),
        }
    }
    reservations.truncate(reservations.len().checked_sub(available).unwrap());
    reservations
}

#[test]
fn ordinary_document_uses_factory_and_preserves_delivery() {
    use crate::network_role::{DocumentTransfer, RequestFields, RequestParameters};
    use crate::resource_fetch::HeadAction;
    use diagnostics::Collector;
    use std::sync::OnceLock;

    let reply = || RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: session=ok\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() };
    let mut relay = spawn_relay(RelayMode::Concurrent(vec![reply(), reply(), reply(), reply(), reply()]));
    let role = launch(relay.address());
    let _reservations = reserve_all_but(&role, 3);
    let collector = Collector::new(64, 4096);
    let diagnostics = Arc::new(OnceLock::new());
    diagnostics.set(collector.clone()).unwrap();
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(smol::future::or(async {
        let (documents, worker) = ProcessDocuments::start(&executor, role, diagnostics);
        let url = "http://forms.test/document";
        for _ in 0..5 {
            let mut info = crate::navigation_request_info(url);
            info.cookie_line = b"browser=sent".to_vec();
            info.referrer = Some("http://referrer.test/source".into());
            let parameters = RequestParameters::Document { fields: RequestFields::from_info(info, documents.headers.as_ref()),
                transfer: DocumentTransfer::Navigation, capture_cache_body: false };
            let result = documents.request(url, parameters, |head| {
                assert!(head.head.headers.iter().any(|(name, value)| name.eq_ignore_ascii_case(b"set-cookie") && value == b"session=ok"));
                Ok(HeadAction::Read)
            }).await.unwrap();
            assert_eq!(result.response.body, b"ok");
        }
        assert_eq!(collector.take().records.iter().filter(|record| record.name == "network.factory_started").count(), 5);
        documents.close();
        worker.await.unwrap();
    }, async { smol::Timer::after(Duration::from_secs(15)).await; panic!("ordinary factory requests failed to finish"); })));
    let wire = relay.observations().request_bytes.lock().unwrap();
    assert!(wire.windows(b"Cookie: browser=sent\r\n".len()).any(|line| line == b"Cookie: browser=sent\r\n"));
    assert!(wire.windows(b"Referer: http://referrer.test/source\r\n".len()).any(|line| line == b"Referer: http://referrer.test/source\r\n"));
    drop(wire);
    relay.stop_and_join();
}

#[test]
fn native_factory_reuses_worker_after_cancellation_and_success() {
    use std::ops::ControlFlow;

    let (seen, request_seen) = smol::channel::bounded(1);
    let (release, held) = std::sync::mpsc::sync_channel(1);
    let (observed, closed) = smol::channel::bounded(1);
    let reply = || RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() };
    let redirect = RelayMode::Capture { response: b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() };
    let (head_sent, _) = smol::channel::bounded(1);
    let (body_release, gate) = std::sync::mpsc::sync_channel(1);
    let sibling = RelayMode::Https(crate::test_support::HttpsOrigin::new(crate::test_support::OriginScript::DeferredBody {
        partial: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\no".to_vec(),
        rest: b"k".to_vec(), head_sent, release: gate,
    }));
    let mut relay = spawn_relay(RelayMode::Concurrent(vec![RelayMode::Stall { request_seen: seen, release: held, observed }, sibling, redirect, RelayMode::RejectConnect, reply()]));
    let role = launch(relay.address());
    let _reservations = reserve_all_but(&role, 6);
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(smol::future::or(async {
        let (documents, worker) = ProcessDocuments::start(&executor, role, Arc::default());
        let url = "http://forms.test/native";
        let payload = documents.headers.as_ref().unwrap().document_get_message(-1, url).unwrap();
        let fetch = || documents.native_document(url, payload.clone(), |_, _| {}, |_| ControlFlow::Continue(()),
            |head| assert_eq!(head.headers.status_line(), b"HTTP/1.1 200 OK"));
        let mut stalled = Box::pin(fetch());
        smol::future::or(async { request_seen.recv().await.unwrap(); }, async {
            panic!("stalled request completed: {:?}", stalled.as_mut().await);
        }).await;
        let sibling_url = "https://verified.https.test/sibling";
        let sibling_payload = documents.headers.as_ref().unwrap().document_get_message(-2, sibling_url).unwrap();
        let (head, received) = smol::channel::bounded(1);
        let sibling = documents.native_document(sibling_url, sibling_payload, |_, _| {}, |_| ControlFlow::Continue(()), |_| head.try_send(()).unwrap());
        let cancel = async {
            received.recv().await.unwrap();
            drop(stalled);
            release.send(()).unwrap();
            closed.recv().await.unwrap();
            body_release.send(()).unwrap();
        };
        let (result, ()) = smol::future::zip(sibling, cancel).await;
        assert_eq!(result.unwrap().1, b"ok");
        let rejected = documents.native_document(url, payload.clone(), |_, _| {}, |_| ControlFlow::Break(()), |_| panic!("redirect was followed")).await;
        assert!(matches!(rejected, Err(RequestError::Cancelled)));
        assert!(matches!(fetch().await, Err(RequestError::Network(_))));
        assert_eq!(fetch().await.unwrap().1, b"ok");
        documents.close();
        worker.await.unwrap();
    }, async { smol::Timer::after(Duration::from_secs(15)).await; panic!("native factory failed to drain"); })));
    relay.stop_and_join();
}

#[test]
fn shutdown_reaps_a_worker_with_every_document_slot_occupied() {
    use super::MAX_ACTIVE_REQUESTS;
    use std::ops::ControlFlow;
    use std::rc::Rc;

    let (seen, greetings) = smol::channel::bounded(MAX_ACTIVE_REQUESTS);
    let (observed, closed) = smol::channel::bounded(MAX_ACTIVE_REQUESTS);
    let mut gates = Vec::new();
    let tunnels = (0..MAX_ACTIVE_REQUESTS).map(|_| {
        let (gate, release) = std::sync::mpsc::sync_channel(1);
        gates.push(gate);
        RelayMode::Stall { request_seen: seen.clone(), release, observed: observed.clone() }
    }).collect();
    let mut relay = spawn_relay(RelayMode::Concurrent(tunnels));
    let role = launch(relay.address());
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(smol::future::or(async {
        let (documents, worker) = ProcessDocuments::start(&executor, role, Arc::default());
        let documents = Rc::new(documents);
        let mut tasks = Vec::new();
        for index in 0..MAX_ACTIVE_REQUESTS {
            let documents = Rc::clone(&documents);
            tasks.push(executor.spawn(async move {
                let url = format!("http://target{index}.test/stalled");
                let payload = documents.headers.as_ref().unwrap().document_get_message(-1, &url).unwrap();
                documents.native_document(&url, payload, |_, _| {}, |_| ControlFlow::Continue(()), |_| {}).await
            }));
        }
        for _ in 0..MAX_ACTIVE_REQUESTS { greetings.recv().await.unwrap(); }
        let url = "http://queued.test/stalled";
        let payload = documents.headers.as_ref().unwrap().document_get_message(-1, url).unwrap();
        let mut queued = std::pin::pin!(documents.native_document(url, payload, |_, _| {}, |_| ControlFlow::Continue(()), |_| {}));
        assert!(smol::future::poll_once(queued.as_mut()).await.is_none());
        documents.close();
        worker.await.unwrap();
        assert!(matches!(queued.await, Err(RequestError::Control(_))));
        drop(gates);
        for task in tasks { assert!(matches!(task.await, Err(RequestError::Control(_)))); }
        for _ in 0..MAX_ACTIVE_REQUESTS { closed.recv().await.unwrap(); }
    }, async { smol::Timer::after(Duration::from_secs(12)).await; panic!("a full native worker failed to shut down"); })));
    relay.stop_and_join();
}

#[test]
fn native_worker_observes_cookies_before_each_filtered_response() {
    use super::{InboundParcel, ServerMessage};
    use super::browser_binding::{BrowserNative, NativeNotice};

    let mut relay = spawn_relay(RelayMode::Concurrent(vec![
        RelayMode::Capture { response: b"HTTP/1.1 302 Found\r\nLocation: /next\r\nSet-Cookie: first=1; Path=/\r\nSet-Cookie: second=2\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() },
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: final=3\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
    ]));
    let role = launch(relay.address());
    smol::block_on(smol::future::or(async {
        let socket = &role.socket;
        let target = "http://forms.test/start";
        let payload = socket.context_headers.get().unwrap().document_get_message(-55, target).unwrap();
        socket.send(&super::ClientMessage::SubscribeNativeCookies).await.unwrap();
        let (loader, client) = socket.start_document_payload(&payload).await.unwrap();
        let (notice, events) = smol::channel::bounded(2);
        let (result, completed) = smol::channel::bounded(1);
        let mut request = BrowserNative::new(loader, client, target.into(), notice, result, true);
        let mut observed = Vec::new();
        let link = socket.node_link.as_ref().unwrap();
        loop {
            let parcel = socket.receive_service_payload(link).await.unwrap().unwrap();
            if let InboundParcel::Assembly(bytes) = parcel {
                let ServerMessage::NativeCookies { loader: route, target, values } = serde_json_lenient::from_slice(&bytes).unwrap() else { panic!("unexpected companion message") };
                observed.push((target.clone(), values.clone()));
                request.observe_cookies(route, &target, values).unwrap();
                continue;
            }
            if request.accept(socket, parcel).await.unwrap() { break; }
            if let Ok(notice) = events.try_recv() {
                match notice {
                    NativeNotice::Redirect(_, hop, cookies) => {
                        assert_eq!(observed.len(), 1);
                        assert_eq!(cookies, vec![b"first=1; Path=/".to_vec(), b"second=2".to_vec()]);
                        assert!(hop.response.headers.enumerate_header(b"set-cookie").next().is_none());
                        request.follow(socket).await.unwrap();
                    }
                    NativeNotice::Head(head, cookies) => {
                        assert_eq!(observed.len(), 2);
                        assert_eq!(cookies, vec![b"final=3".to_vec()]);
                        assert!(head.headers.enumerate_header(b"set-cookie").next().is_none());
                    }
                }
            }
        }
        request.finish(socket).await.unwrap();
        assert_eq!(completed.recv().await.unwrap().unwrap().1, b"ok");
        assert_eq!(observed.iter().map(|(target, _)| target.as_str()).collect::<Vec<_>>(), [target, "http://forms.test/next"]);
    }, async { smol::Timer::after(Duration::from_secs(15)).await; panic!("native cookie observations timed out"); }));
    assert!(role.close().unwrap().success());
    relay.stop_and_join();
}

#[test]
fn native_process_delivers_cookie_observations_before_navigation_callbacks() {
    use std::cell::RefCell;
    use std::ops::ControlFlow;
    use profile_cookies::{SessionCookies, StoreConfig};

    let mut relay = spawn_relay(RelayMode::Concurrent(vec![
        RelayMode::Capture { response: b"HTTP/1.1 302 Found\r\nLocation: /next\r\nSet-Cookie: hop=1; Path=/; Max-Age=3600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() },
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: final=2; Path=/next; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
    ]));
    let directory = std::env::temp_dir().join(format!("manganese-native-cookies-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let config = StoreConfig::new(SessionCookies::Discard, None);
    let jar = RefCell::new(cookies::CookieJar::open(&directory, config.clone()).unwrap());
    let seen = RefCell::new(Vec::new());
    let role = launch(relay.address());
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(smol::future::or(async {
        let (documents, worker) = ProcessDocuments::start(&executor, role, Arc::default());
        let target = "http://forms.test/start";
        let payload = documents.headers.as_ref().unwrap().document_get_message(-56, target).unwrap();
        let response = documents.native_document(target, payload, |url, values| {
            seen.borrow_mut().push((url.to_owned(), values.to_vec()));
            for value in values {
                assert!(jar.borrow_mut().set_from_navigation(url, std::str::from_utf8(value).unwrap()).unwrap().status.is_include());
            }
        }, |hop| {
            assert_eq!(jar.borrow_mut().navigation_header(&hop.destination), "hop=1");
            assert!(hop.response.headers.enumerate_header(b"set-cookie").next().is_none());
            ControlFlow::Continue(())
        }, |head| {
            assert_eq!(jar.borrow_mut().navigation_header("http://forms.test/next"), "final=2; hop=1");
            assert!(head.headers.enumerate_header(b"set-cookie").next().is_none());
        }).await.unwrap();
        assert_eq!(response.1, b"ok");
        documents.close();
        worker.await.unwrap();
    }, async { smol::Timer::after(Duration::from_secs(15)).await; panic!("cookie observation timed out"); })));
    assert_eq!(*seen.borrow(), vec![
        ("http://forms.test/start".into(), vec![b"hop=1; Path=/; Max-Age=3600".to_vec()]),
        ("http://forms.test/next".into(), vec![b"final=2; Path=/next; Max-Age=3600".to_vec()]),
    ]);
    drop(jar);
    let mut reopened = cookies::CookieJar::open(&directory, config).unwrap();
    assert_eq!(reopened.navigation_header("http://forms.test/next"), "final=2; hop=1");
    assert_eq!(reopened.navigation_header("http://forms.test/other"), "hop=1");
    assert_eq!(reopened.navigation_header("http://other.test/next"), "");
    drop(reopened);
    std::fs::remove_dir_all(directory).unwrap();
    relay.stop_and_join();
}

#[test]
fn ordinary_factory_publishes_native_pipe_and_filtered_header_companion() {
    use super::{BodyDelivery, ClientMessage, DocumentCompanion, DocumentTransfer, InboundParcel, ServerMessage};
    use super::browser_binding::{BrowserNative, NativeNotice};
    use crate::resource_fetch::HeadAction;

    let mut relay = spawn_relay(RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: role=worker\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbody".to_vec() });
    let role = launch(relay.address());
    smol::block_on(smol::future::or(async {
        let socket = &role.socket;
        let target = "http://forms.test/ordinary";
        let payload = socket.context_headers.get().unwrap().document_get_message(-1, target).unwrap();
        let companion = DocumentCompanion { id: 1, transfer: DocumentTransfer::Navigation, capture_cache_body: false, cookie_line: Vec::new(), cookie_owner: false, cookie_expectation: None, trace: false };
        let (loader, client) = socket.start_document_with_companion(&payload, Some(companion)).await.unwrap();
        let (notice, events) = smol::channel::bounded(1);
        let (result, completed) = smol::channel::bounded(1);
        let mut request = BrowserNative::new(loader, client, target.into(), notice, result, false);
        let link = socket.node_link.as_ref().unwrap();
        let mut companion_seen = false;
        loop {
            let parcel = socket.receive_service_payload(link).await.unwrap().unwrap();
            if let InboundParcel::Assembly(bytes) = parcel {
                let message: ServerMessage = serde_json_lenient::from_slice(&bytes).unwrap();
                let ServerMessage::NativeResponseInfo { id, delivery, filtered_headers, .. } = message else { panic!("unexpected assembly response") };
                assert_eq!(id, 1);
                assert_eq!(delivery, BodyDelivery::Document);
                assert_eq!(filtered_headers, [(0, b"Set-Cookie".to_vec(), b"role=worker".to_vec())]);
                companion_seen = true;
                continue;
            }
            if request.accept(socket, parcel).await.unwrap() { break; }
            if let Ok(NativeNotice::Head(head, _)) = events.try_recv() {
                assert!(companion_seen);
                assert!(head.headers.enumerate_header(b"set-cookie").next().is_none());
                socket.send(&ClientMessage::Decide { id: 1, action: HeadAction::Read }).await.unwrap();
            }
        }
        request.finish(socket).await.unwrap();
        assert_eq!(completed.recv().await.unwrap().unwrap().1, b"body");
    }, async { smol::Timer::after(Duration::from_secs(15)).await; panic!("ordinary native producer timed out"); }));
    assert!(role.close().unwrap().success());
    relay.stop_and_join();
}

#[test]
fn ordinary_factory_redirect_completes_one_hop_after_browser_decision() {
    use super::{ClientMessage, DocumentCompanion, DocumentTransfer, InboundParcel, ServerMessage};
    use crate::resource_fetch::HeadAction;

    let mut relay = spawn_relay(RelayMode::Capture { response: b"HTTP/1.1 302 Found\r\nLocation: /next\r\nSet-Cookie: redirect=1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() });
    let role = launch(relay.address());
    smol::block_on(smol::future::or(async {
        let socket = &role.socket;
        let target = "http://forms.test/start";
        let payload = socket.context_headers.get().unwrap().document_get_message(-1, target).unwrap();
        let companion = DocumentCompanion { id: 1, transfer: DocumentTransfer::Navigation, capture_cache_body: false, cookie_line: Vec::new(), cookie_owner: false, cookie_expectation: None, trace: false };
        let (loader, client) = socket.start_document_with_companion(&payload, Some(companion)).await.unwrap();
        let link = socket.node_link.as_ref().unwrap();
        let Some(InboundParcel::Assembly(bytes)) = socket.receive_service_payload(link).await.unwrap() else { panic!("missing redirect companion") };
        let ServerMessage::NativeResponseInfo { filtered_headers, .. } = serde_json_lenient::from_slice(&bytes).unwrap() else { panic!("invalid redirect companion") };
        assert_eq!(filtered_headers, [(1, b"Set-Cookie".to_vec(), b"redirect=1".to_vec())]);
        let Some(InboundParcel::ClientNotification(parcel, bytes)) = socket.receive_service_payload(link).await.unwrap() else { panic!("missing native redirect") };
        assert_eq!((parcel.sublink, parcel.parcel_sequence), (client, 0));
        let redirect = super::DocumentRedirect::decode(&bytes, target, fetch::referrer::REDUCE_ON_CROSS_ORIGIN).unwrap();
        assert_eq!(redirect.destination, "http://forms.test/next");
        assert!(redirect.response.headers.enumerate_header(b"set-cookie").next().is_none());
        socket.send(&ClientMessage::Decide { id: 1, action: HeadAction::Read }).await.unwrap();
        let Some(InboundParcel::ClientNotification(parcel, bytes)) = socket.receive_service_payload(link).await.unwrap() else { panic!("missing native completion") };
        assert_eq!((parcel.sublink, parcel.parcel_sequence), (client, 1));
        assert_eq!(super::decode_document_completion(&bytes, 0, false).unwrap().error, 0);
        for expected in [(client, 2), (loader, 0)] {
            let Some(InboundParcel::Closed(close)) = socket.receive_service_payload(link).await.unwrap() else { panic!("missing route closure") };
            assert_eq!((close.sublink, close.sequence_length), expected);
        }
        socket.close_document_route(client, 0).await.unwrap();
        socket.close_document_route(loader, 0).await.unwrap();
    }, async { smol::Timer::after(Duration::from_secs(15)).await; panic!("ordinary native redirect timed out"); }));
    assert!(role.close().unwrap().success());
    relay.stop_and_join();
}

#[test]
fn native_worker_delivers_tls_signed_timestamp_from_real_handshake() {
    use crate::https::test_support::{Closing, HttpsOrigin, OriginScript, Presented, SCT_ROOT};

    let mut origin = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        closing: Closing::CloseNotify,
    });
    origin.presented = Presented::SignedTimestamp;
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--ignored", "--exact", "network_role::document_lifetime_tests::native_child", "--nocapture"])
        .env("MANGANESE_RESOURCE_TEST_RELAY", relay.address().to_string());
    let role = NetworkRole::spawn_with_trust_anchor(command, SCT_ROOT).unwrap();
    smol::block_on(smol::future::or(async {
        let load = role.start_native_document(-1, "https://verified.https.test/sct").await.unwrap();
        let (head, body) = load.receive(|_| {}).await.unwrap();
        let tls = head.tls.unwrap();
        assert_eq!(tls.signed_certificate_timestamps.len(), 1);
        let sct = &tls.signed_certificate_timestamps[0];
        assert_eq!(sct.log_id, [0x5a; 32]);
        assert_eq!(sct.timestamp_unix_micros, 1_234_000);
        assert_eq!(sct.signature, b"x");
        assert_eq!(sct.origin, tls_client::SctOrigin::Embedded);
        assert_eq!(sct.status, tls_client::SctStatus::LogUnknown);
        assert_eq!(body, b"ok");
    }, async { smol::Timer::after(Duration::from_secs(15)).await; panic!("SCT native worker timed out"); }));
    relay.stop_and_join();
}

#[test]
fn ordinary_factory_delivers_signed_timestamps_through_native_response() {
    use super::{ClientMessage, DocumentCompanion, DocumentTransfer, InboundParcel, ServerMessage};
    use super::browser_binding::{BrowserNative, NativeNotice};
    use crate::https::test_support::{Closing, HttpsOrigin, OriginScript, Presented, SCT_ROOT};
    use crate::resource_fetch::HeadAction;

    let mut origin = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        closing: Closing::CloseNotify,
    });
    origin.presented = Presented::SignedTimestamp;
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--ignored", "--exact", "network_role::document_lifetime_tests::native_child", "--nocapture"])
        .env("MANGANESE_RESOURCE_TEST_RELAY", relay.address().to_string());
    let role = NetworkRole::spawn_with_trust_anchor(command, SCT_ROOT).unwrap();
    smol::block_on(smol::future::or(async {
        let socket = &role.socket;
        let target = "https://verified.https.test/sct";
        let payload = socket.context_headers.get().unwrap().document_get_message(-1, target).unwrap();
        let companion = DocumentCompanion { id: 1, transfer: DocumentTransfer::Navigation, capture_cache_body: false, cookie_line: Vec::new(), cookie_owner: false, cookie_expectation: None, trace: false };
        let (loader, client) = socket.start_document_with_companion(&payload, Some(companion)).await.unwrap();
        let (notice, events) = smol::channel::bounded(1);
        let (result, completed) = smol::channel::bounded(1);
        let mut request = BrowserNative::new(loader, client, target.into(), notice, result, false);
        let link = socket.node_link.as_ref().unwrap();
        let mut companion_seen = false;
        loop {
            let parcel = socket.receive_service_payload(link).await.unwrap().unwrap();
            if let InboundParcel::Assembly(bytes) = parcel {
                let ServerMessage::NativeResponseInfo { id: 1, .. } = serde_json_lenient::from_slice(&bytes).unwrap() else { panic!("unexpected SCT companion") };
                companion_seen = true;
                continue;
            }
            if request.accept(socket, parcel).await.unwrap() { break; }
            if let Ok(NativeNotice::Head(head, _)) = events.try_recv() {
                assert!(companion_seen);
                let timestamps = head.tls.unwrap().signed_certificate_timestamps;
                assert_eq!(timestamps.len(), 1);
                assert_eq!(timestamps[0].status, tls_client::SctStatus::LogUnknown);
                assert_eq!(timestamps[0].origin, tls_client::SctOrigin::Embedded);
                assert_eq!(timestamps[0].log_id, [0x5a; 32]);
                socket.send(&ClientMessage::Decide { id: 1, action: HeadAction::Read }).await.unwrap();
            }
        }
        request.finish(socket).await.unwrap();
        assert_eq!(completed.recv().await.unwrap().unwrap().1, b"ok");
    }, async { smol::Timer::after(Duration::from_secs(15)).await; panic!("ordinary SCT native worker timed out"); }));
    assert!(role.close().unwrap().success());
    relay.stop_and_join();
}

#[test]
fn download_resume_factory_preserves_range_and_fetch_metadata() {
    use super::{NetworkContextHeaders, RequestFields};

    let target = "https://verified.https.test/attachment";
    let context = NetworkContextHeaders::default();
    let mut request = crate::navigation_info_with_defaults(target, context.user_agent.as_bytes(), context.accept_language.as_bytes());
    request.caller_headers = vec![
        (b"Range".to_vec(), b"bytes=131072-".to_vec()),
        (b"If-Range".to_vec(), b"\"download-restart\"".to_vec()),
        (b"Accept-Encoding".to_vec(), b"identity".to_vec()),
        (b"Sec-Fetch-Site".to_vec(), b"none".to_vec()),
        (b"Sec-Fetch-Mode".to_vec(), b"navigate".to_vec()),
        (b"Sec-Fetch-Dest".to_vec(), b"empty".to_vec()),
    ];
    let expected = http1::client::PreparedRequest::new(&request).unwrap();
    let fields = RequestFields::from_info(request, Some(&context));
    let payload = fields.factory_payload(target, &context, super::DocumentTransfer::DownloadRecovery).expect("the resume request uses the native factory");
    if let Some(path) = std::env::var_os("MANGANESE_RESUME_REQUEST_REFERENCE") {
        let reference = std::fs::read(path).unwrap();
        let annotation = 96 + u64::from_le_bytes(payload[96..104].try_into().unwrap()) as usize;
        assert_eq!(&payload[104..annotation], reference);
    }
    let projected = super::document_get_http_fields(&payload, &context).unwrap();
    let wire = http1::client::PreparedRequest::new(&projected).unwrap();
    assert_eq!(wire.wire_bytes(), expected.wire_bytes());

    assert!(fields.factory_payload(target, &context, super::DocumentTransfer::Navigation).is_none());
    let mut missing_validator = fields.clone();
    missing_validator.caller_headers.retain(|(name, _)| !name.eq_ignore_ascii_case(b"If-Range"));
    assert!(missing_validator.factory_payload(target, &context, super::DocumentTransfer::DownloadRecovery).is_none());
    let mut spoofed_metadata = fields.clone();
    spoofed_metadata.caller_headers.push((b"Sec-Fetch-User".to_vec(), b"?1".to_vec()));
    assert!(spoofed_metadata.factory_payload(target, &context, super::DocumentTransfer::DownloadRecovery).is_none());
}

#[test]
fn full_download_redirect_rebuilds_empty_destination_without_range_or_credentials() {
    let target = "https://verified.https.test/asset";
    let context = super::NetworkContextHeaders::default();
    let mut request = crate::navigation_info_with_defaults(target, context.user_agent.as_bytes(), context.accept_language.as_bytes());
    request.caller_headers.push((b"Authorization".to_vec(), b"secret".to_vec()));
    crate::download::DownloadRequest::full().apply(&mut request);
    let prepared = http1::client::PreparedRequest::new(&request).unwrap();
    let head = prepared.wire_bytes();
    assert!(head.windows(b"Sec-Fetch-Dest: empty\r\n".len()).any(|value| value == b"Sec-Fetch-Dest: empty\r\n"));
    assert!(head.windows(b"Accept-Encoding: identity\r\n".len()).any(|value| value == b"Accept-Encoding: identity\r\n"));
    for forbidden in [b"Range:".as_slice(), b"If-Range:", b"Authorization:"] {
        assert!(!head.windows(forbidden.len()).any(|value| value.eq_ignore_ascii_case(forbidden)));
    }
    let fields = super::RequestFields::from_info(request, Some(&context));
    assert!(fields.factory_payload(target, &context, super::DocumentTransfer::DownloadRecovery).is_none());
}

#[test]
fn network_owned_cookie_manager_observes_redirect_and_final_write() {
    use super::{InboundParcel, browser_binding::{BrowserNative, NativeNotice}};
    use super::mojo::{field, notification, wide, word};
    use crate::test_support::RelayMode;

    let mut relay = spawn_relay(RelayMode::Concurrent(vec![
        RelayMode::Capture { response: b"HTTP/1.1 302 Found\r\nLocation: /next\r\nSet-Cookie: hop=1; Path=/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() },
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: final=2; Path=/next\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
    ]));
    let role = launch(relay.address());
    smol::block_on(smol::future::or(async {
        let socket = &role.socket;
        let manager = socket.bind_cookie_manager().await.unwrap();
        let target = "http://forms.test/start";
        let payload = socket.context_headers.get().unwrap().document_get_message(-55, target).unwrap();
        let (loader, client) = socket.start_document_payload(&payload).await.unwrap();
        let (notice, events) = smol::channel::bounded(2);
        let (result, completed) = smol::channel::bounded(1);
        let mut request = BrowserNative::new(loader, client, target.into(), notice, result, false);
        let link = socket.node_link.as_ref().unwrap();
        loop {
            let parcel = socket.receive_service_payload(link).await.unwrap().unwrap();
            if request.accept(socket, parcel).await.unwrap() { break; }
            if let Ok(notice) = events.try_recv() {
                match notice {
                    NativeNotice::Redirect(_, _, _) => request.follow(socket).await.unwrap(),
                    NativeNotice::Head(_, _) => {
                        let observed = relay.observations().request_bytes.lock().unwrap();
                        assert!(observed.windows(b"Cookie: hop=1\r\n".len()).any(|bytes| bytes == b"Cookie: hop=1\r\n"));
                    }
                }
            }
        }
        request.finish(socket).await.unwrap();
        assert_eq!(completed.recv().await.unwrap().unwrap().1, b"ok");
        let mut get = notification(0x7e86_ea8a, 64);
        get[16..20].copy_from_slice(&1u32.to_le_bytes());
        field(&mut get, 24, 1);
        field(&mut get, 56, 8);
        {
            let mut sending = socket.sending.lock().await;
            socket.write_native_parcel(manager, 0, &mut sending.node, &get).await.unwrap();
        }
        let InboundParcel::ClientNotification(parcel, bytes) = socket.receive_service_payload(link).await.unwrap().unwrap() else { panic!("missing CookieManager response") };
        assert_eq!((parcel.sublink, word(&bytes, 12), word(&bytes, 16)), (manager, 0x7e86_ea8a, 2));
        assert_eq!(wide(&bytes, 56), 16);
        let array = 64 + wide(&bytes, 64) as usize;
        assert_eq!(word(&bytes, array + 4), 2);
        let mut names = Vec::new();
        for index in 0..2 {
            let pointer = array + 8 + index * 8;
            let cookie = pointer + wide(&bytes, pointer) as usize;
            let name = cookie + 8 + wide(&bytes, cookie + 8) as usize;
            let length = word(&bytes, name + 4) as usize;
            names.push(std::str::from_utf8(&bytes[name + 8..name + 8 + length]).unwrap().to_owned());
        }
        assert_eq!(names, ["final", "hop"]);
    }, async { smol::Timer::after(Duration::from_secs(20)).await; panic!("network cookie owner timed out"); }));
    assert!(role.close().unwrap().success());
    relay.stop_and_join();
}

#[test]
fn network_owned_cookie_survives_cancellation_after_head() {
    use super::{InboundParcel, browser_binding::{BrowserNative, NativeNotice}};
    use super::mojo::{field, notification, wide, word};

    let mut relay = spawn_relay(RelayMode::Replay {
        response: b"HTTP/1.1 200 OK\r\nSet-Cookie: held=1; Path=/\r\nContent-Length: 100\r\nConnection: close\r\n\r\n".to_vec(),
        hold_open: true,
    });
    let role = launch(relay.address());
    smol::block_on(smol::future::or(async {
        let socket = &role.socket;
        let manager = socket.bind_cookie_manager().await.unwrap();
        let target = "http://forms.test/held";
        let payload = socket.context_headers.get().unwrap().document_get_message(-55, target).unwrap();
        let (loader, client) = socket.start_document_payload(&payload).await.unwrap();
        let (notice, events) = smol::channel::bounded(2);
        let (result, _completed) = smol::channel::bounded(1);
        let mut request = BrowserNative::new(loader, client, target.into(), notice, result, false);
        let link = socket.node_link.as_ref().unwrap();
        let mut canceled = false;
        loop {
            let parcel = socket.receive_service_payload(link).await.unwrap().unwrap();
            if request.accept(socket, parcel).await.unwrap() { break; }
            if let Ok(NativeNotice::Head(_, _)) = events.try_recv() {
                request.cancel(socket).await.unwrap();
                canceled = true;
            }
        }
        assert!(canceled, "the held response must expose its head before cancellation");
        request.finish(socket).await.unwrap();
        let mut get = notification(0x7e86_ea8a, 64);
        get[16..20].copy_from_slice(&1u32.to_le_bytes());
        field(&mut get, 24, 1);
        field(&mut get, 56, 8);
        {
            let mut sending = socket.sending.lock().await;
            socket.write_native_parcel(manager, 0, &mut sending.node, &get).await.unwrap();
        }
        let InboundParcel::ClientNotification(_, bytes) = socket.receive_service_payload(link).await.unwrap().unwrap() else { panic!("missing CookieManager response") };
        let array = 64 + wide(&bytes, 64) as usize;
        assert_eq!(word(&bytes, array + 4), 1);
        assert!(bytes.windows(4).any(|value| value == b"held"));
    }, async { smol::Timer::after(Duration::from_secs(20)).await; panic!("cookie cancellation test timed out"); }));
    assert!(role.close().unwrap().success());
    relay.stop_and_join();
}

#[test]
fn staged_network_cookie_persists_and_reopens_in_a_new_worker() {
    use super::{InboundParcel, ServerMessage, browser_binding::{BrowserNative, NativeNotice}, cookie_persistence::BrowserStore};
    use profile_cookies::{CookieStore, SessionCookies, StoreConfig};
    let root = std::env::var_os("TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir)
        .join(format!("worker-cookie-reopen-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("Cookies");
    let config = StoreConfig::new(SessionCookies::Restore, None);
    // More than 4 MiB of valid cookie rows on other sites, across many chunks.
    let mut seed_store = CookieStore::open(&path, config.clone()).unwrap();
    let mut seed = cookies::StagedCookieJar::from_stored(Vec::new());
    let pending = seed.set_from_navigation("http://other.test/", "seed=1; Path=/; Max-Age=3600").unwrap();
    let cookies::CookieChange::Add(template) = &pending.changes()[0] else { panic!("expected persistent cookie") };
    let mut seeded = Vec::with_capacity(1_100);
    for index in 0..1_100 {
        let mut cookie = template.clone();
        cookie.name = format!("seed{index}");
        cookie.value = "x".repeat(4_000);
        cookie.domain = format!("site{}.test", index / 160);
        seeded.push(cookie);
    }
    drop(pending);
    for chunk in seeded.chunks(100) {
        let changes: Vec<_> = chunk.iter().map(profile_cookies::CookieMutation::Add).collect();
        seed_store.apply_atomic(&changes).unwrap();
    }
    seed_store.close().unwrap();
    assert!(std::fs::metadata(&path).unwrap().len() > 4 * 1024 * 1024);
    let mut relay = spawn_relay(RelayMode::Concurrent(vec![
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: saved=one; Path=/; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
    ]));
    for iteration in 0..2 {
        let role = launch(relay.address());
        let mut cleanup = super::cookie_persistence::BrowserStoreCleanup::default();
        let mut starting = BrowserStore::start(path.clone(), config.clone(), &mut cleanup).unwrap();
        let mut store = smol::block_on(starting.ready()).unwrap();
        drop(starting);
        smol::block_on(smol::future::or(async {
            let socket = &role.socket;
            store.initialize(socket).await.unwrap();
            let target = "http://forms.test/path";
            let payload = socket.context_headers.get().unwrap().document_get_message(-55, target).unwrap();
            let (loader, client) = socket.start_document_payload(&payload).await.unwrap();
            let (notice, events) = smol::channel::bounded(2);
            let (result, completed) = smol::channel::bounded(1);
            let mut request = BrowserNative::new(loader, client, target.into(), notice, result, false);
            let link = socket.node_link.as_ref().unwrap();
            let mut commits = 0;
            loop {
                let parcel = socket.receive_service_payload(link).await.unwrap().unwrap();
                if let InboundParcel::Assembly(bytes) = parcel {
                    let ServerMessage::CookiePersist { sequence, changes } = serde_json_lenient::from_slice(&bytes).unwrap() else { panic!("unexpected cookie message") };
                    store.apply(socket, sequence, changes).await.unwrap();
                    commits += 1;
                    continue;
                }
                if request.accept(socket, parcel).await.unwrap() { break; }
                if let Ok(notice) = events.try_recv() {
                    match notice {
                        NativeNotice::Redirect(_, _, _) => panic!("unexpected redirect"),
                        NativeNotice::Head(_, _) => assert_eq!(commits, usize::from(iteration == 0), "the durable cookie precedes the public head"),
                    }
                }
            }
            request.finish(socket).await.unwrap();
            assert_eq!(completed.recv().await.unwrap().unwrap().1, b"ok");
            assert_eq!(commits, usize::from(iteration == 0));
        }, async { smol::Timer::after(COOKIE_PERSISTENCE_TEST_TIMEOUT).await; panic!("staged cookie worker timed out"); }));
        assert!(role.close().unwrap().success());
        smol::block_on(store.close()).unwrap();
        drop(store);
        smol::block_on(cleanup.finish()).unwrap();
    }
    let wire = relay.observations().request_bytes.lock().unwrap();
    assert!(wire.windows(b"Cookie: saved=one\r\n".len()).any(|line| line == b"Cookie: saved=one\r\n"));
    drop(wire);
    let role = launch(relay.address());
    let cleanup = super::cookie_persistence::BrowserStoreCleanup::default();
    let mut starting = BrowserStore::start(path, config, &cleanup).unwrap();
    let store = smol::block_on(starting.ready()).unwrap();
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(smol::future::or(async {
        let (documents, worker) = ProcessDocuments::start_with_cookie_store(&executor, role, Arc::default(), store);
        let reply = documents.manage_cookies(debugger_cookies::Operation::All).await.unwrap();
        let debugger_cookies::Reply::All(rows) = reply else { panic!("expected the full cookie list") };
        assert_eq!(rows.len(), 1_101);
        documents.close();
        worker.await.unwrap();
    }, async {
        smol::Timer::after(Duration::from_secs(30)).await;
        panic!("large cookie list timed out");
    })));
    relay.stop_and_join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn staged_native_cookie_list_waits_for_durable_access_update() {
    use super::{InboundParcel, ServerMessage, cookie_persistence::BrowserStore};
    use super::native_service::cookie_list::{CookieListOptions, SameSiteContext, request};
    use super::mojo::{wide, word};
    use profile_cookies::{CookieStore, SessionCookies, StoreConfig, ChromeTime};
    let root = std::env::var_os("TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir)
        .join(format!("worker-cookie-list-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("Cookies");
    let config = StoreConfig::new(SessionCookies::Restore, None);
    let mut seed = cookies::StagedCookieJar::from_stored(Vec::new());
    let pending = seed.set_from_navigation("http://forms.test/", "saved=one; Path=/; Max-Age=3600").unwrap();
    let cookies::CookieChange::Add(cookie) = &pending.changes()[0] else { panic!("expected persistent cookie") };
    let mut cookie = cookie.clone();
    cookie.last_access = ChromeTime::from_windows_epoch_micros(cookie.last_access.windows_epoch_micros() - 120_000_000);
    let old_access = cookie.last_access;
    let mut database = CookieStore::open(&path, config.clone()).unwrap();
    database.apply_atomic(&[profile_cookies::CookieMutation::Add(&cookie)]).unwrap();
    database.close().unwrap();
    drop(pending);
    let mut relay = spawn_relay(RelayMode::Concurrent(Vec::new()));
    let role = launch(relay.address());
    let mut cleanup = super::cookie_persistence::BrowserStoreCleanup::default();
    let mut starting = BrowserStore::start(path.clone(), config.clone(), &mut cleanup).unwrap();
    let mut store = smol::block_on(starting.ready()).unwrap();
    drop(starting);
    smol::block_on(smol::future::or(async {
        let socket = &role.socket;
        store.initialize(socket).await.unwrap();
        let manager = socket.bind_cookie_manager().await.unwrap();
        let options = CookieListOptions { exclude_http_only: false, update_access_time: true, return_excluded: true,
            context: SameSiteContext::Strict, schemeful_context: SameSiteContext::Strict };
        let payload = request("http://forms.test/path", &options, None, 17).unwrap();
        let second = request("http://forms.test/path", &options, None, 18).unwrap();
        {
            let mut sending = socket.sending.lock().await;
            socket.write_native_parcel(manager, 0, &mut sending.node, &payload).await.unwrap();
            socket.write_native_parcel(manager, 1, &mut sending.node, &second).await.unwrap();
        }
        let link = socket.node_link.as_ref().unwrap();
        let InboundParcel::Assembly(bytes) = socket.receive_service_payload(link).await.unwrap().unwrap() else { panic!("cookie reply arrived before persistence") };
        let ServerMessage::CookiePersist { sequence, changes } = serde_json_lenient::from_slice(&bytes).unwrap() else { panic!("expected access update") };
        store.apply(socket, sequence, changes).await.unwrap();
        let InboundParcel::ClientNotification(parcel, reply) = socket.receive_service_payload(link).await.unwrap().unwrap() else { panic!("expected cookie list") };
        assert_eq!((parcel.sublink, word(&reply, 16), wide(&reply, 24)), (manager, 2, 17));
        let included = 64 + wide(&reply, 64) as usize;
        let excluded = 72 + wide(&reply, 72) as usize;
        assert_eq!((word(&reply, included + 4), word(&reply, excluded + 4)), (1, 0));
        assert!(reply.windows(b"saved".len()).any(|value| value == b"saved"));
        let InboundParcel::ClientNotification(parcel, reply) = socket.receive_service_payload(link).await.unwrap().unwrap() else { panic!("expected second cookie list") };
        assert_eq!((parcel.sublink, parcel.parcel_sequence, wide(&reply, 24)), (manager, 1, 18));
    }, async { smol::Timer::after(COOKIE_PERSISTENCE_TEST_TIMEOUT).await; panic!("cookie list timed out"); }));
    assert!(role.close().unwrap().success());
    smol::block_on(store.close()).unwrap();
    drop(store);
    smol::block_on(cleanup.finish()).unwrap();
    let mut database = CookieStore::open(&path, config).unwrap();
    assert!(database.load().unwrap().cookies[0].last_access > old_access);
    database.close().unwrap();
    relay.stop_and_join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn staged_network_cookie_failed_persistence_never_publishes_head() {
    use super::{ClientMessage, InboundParcel, ServerMessage, cookie_persistence::BrowserStore};
    use profile_cookies::{CookieStore, SessionCookies, StoreConfig};
    let root = std::env::var_os("TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir)
        .join(format!("worker-cookie-failed-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("Cookies");
    let config = StoreConfig::new(SessionCookies::Restore, None);
    let mut cleanup = super::cookie_persistence::BrowserStoreCleanup::default();
    let mut starting = BrowserStore::start(path.clone(), config.clone(), &mut cleanup).unwrap();
    let mut store = smol::block_on(starting.ready()).unwrap();
    drop(starting);
    let mut relay = spawn_relay(RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: saved=one; Path=/; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() });
    let role = launch(relay.address());
    smol::block_on(smol::future::or(async {
        let socket = &role.socket;
        store.initialize(socket).await.unwrap();
        let target = "http://forms.test/path";
        let payload = socket.context_headers.get().unwrap().document_get_message(-55, target).unwrap();
        let (_loader, _client) = socket.start_document_payload(&payload).await.unwrap();
        let link = socket.node_link.as_ref().unwrap();
        let InboundParcel::Assembly(bytes) = socket.receive_service_payload(link).await.unwrap().unwrap() else { panic!("head arrived before persistence") };
        let ServerMessage::CookiePersist { sequence, .. } = serde_json_lenient::from_slice(&bytes).unwrap() else { panic!("expected persistence request") };
        socket.send(&ClientMessage::CookieOwnerAck { sequence, committed: false }).await.unwrap();
        assert!(matches!(socket.receive_service_payload(link).await, Ok(None) | Err(_)), "a failed commit must not publish a head");
    }, async { smol::Timer::after(Duration::from_secs(30)).await; panic!("cookie failure did not close worker"); }));
    assert!(!role.close().unwrap().success());
    smol::block_on(store.close()).unwrap();
    drop(store);
    smol::block_on(cleanup.finish()).unwrap();
    let mut reopened = CookieStore::open(&path, config).unwrap();
    assert!(reopened.load().unwrap().cookies.is_empty());
    reopened.close().unwrap();
    relay.stop_and_join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn staged_cookie_worker_rejects_a_partially_sealed_bootstrap() {
    use super::ClientMessage;
    let mut relay = spawn_relay(RelayMode::Capture { response: Vec::new() });
    let role = launch(relay.address());
    smol::block_on(smol::future::or(async {
        let socket = &role.socket;
        socket.send(&ClientMessage::CookieOwnerStart { rows: 1, bytes: 256 }).await.unwrap();
        socket.send(&ClientMessage::CookieOwnerReady).await.unwrap();
        let link = socket.node_link.as_ref().unwrap();
        assert!(matches!(socket.receive_service_payload(link).await, Ok(None) | Err(_)), "an incomplete bootstrap must close the worker");
    }, async { smol::Timer::after(Duration::from_secs(30)).await; panic!("incomplete bootstrap did not close worker"); }));
    assert!(!role.close().unwrap().success());
    relay.stop_and_join();
}

#[test]
fn staged_owner_shares_cookies_between_document_and_resource_requests() {
    use super::{ClientMessage, InboundParcel, RequestFields, RequestParameters, ServerMessage,
        browser_binding::{BrowserNative, NativeNotice}, cookie_persistence::{BrowserStore, ResourceContext, ResourceCookies}};
    use crate::resource_fetch::HeadAction;
    use profile_cookies::{SessionCookies, StoreConfig};
    async fn document(socket: &super::Socket, store: &BrowserStore, target: &str) {
        let payload = socket.context_headers.get().unwrap().document_get_message(-55, target).unwrap();
        let (loader, client) = socket.start_document_payload(&payload).await.unwrap();
        let (notice, events) = smol::channel::bounded(2);
        let (result, completed) = smol::channel::bounded(1);
        let mut request = BrowserNative::new(loader, client, target.into(), notice, result, false);
        let link = socket.node_link.as_ref().unwrap();
        loop {
            let parcel = socket.receive_service_payload(link).await.unwrap().unwrap();
            if let InboundParcel::Assembly(bytes) = parcel {
                let ServerMessage::CookiePersist { sequence, changes } = serde_json_lenient::from_slice(&bytes).unwrap() else { panic!("unexpected cookie message") };
                store.apply(socket, sequence, changes).await.unwrap();
                continue;
            }
            if request.accept(socket, parcel).await.unwrap() { break; }
            if let Ok(NativeNotice::Redirect(_, _, _)) = events.try_recv() { panic!("unexpected redirect"); }
        }
        request.finish(socket).await.unwrap();
        assert_eq!(completed.recv().await.unwrap().unwrap().1, b"ok");
    }
    let root = std::env::var_os("TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir)
        .join(format!("worker-cookie-routes-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let config = StoreConfig::new(SessionCookies::Restore, None);
    let mut cleanup = super::cookie_persistence::BrowserStoreCleanup::default();
    let mut starting = BrowserStore::start(root.join("Cookies"), config, &mut cleanup).unwrap();
    let mut store = smol::block_on(starting.ready()).unwrap();
    drop(starting);
    let mut relay = spawn_relay(RelayMode::Concurrent(vec![
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: doc=one; Path=/; SameSite=Strict; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: resource=two; Path=/; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: cross=bad; Path=/; SameSite=Strict; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: omitted=bad; Path=/; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
    ]));
    let role = launch(relay.address());
    smol::block_on(smol::future::or(async {
        let socket = &role.socket;
        store.initialize(socket).await.unwrap();
        document(socket, &store, "http://forms.test/document").await;
        let url = "http://forms.test/resource";
        let fields = RequestFields::from_info(crate::navigation_request_info(url), socket.context_headers.get());
        socket.send(&ClientMessage::Fetch { id: 1, url: url.into(), parameters: RequestParameters::Resource { fields, pool_key: None,
            capture_cache_body: false,
            cookie_policy: Some(ResourceCookies::Include(ResourceContext { same_site: true, partition: None, partitioned_only: false })) }, trace: false }).await.unwrap();
        let mut committed = false;
        loop {
            match socket.receive::<ServerMessage>().await.unwrap().unwrap() {
                ServerMessage::CookiePersist { sequence, changes } => { store.apply(socket, sequence, changes).await.unwrap(); committed = true; }
                ServerMessage::Head { id: 1, .. } => {
                    assert!(committed, "resource cookie must commit before its head");
                    socket.send(&ClientMessage::Decide { id: 1, action: HeadAction::Read }).await.unwrap();
                }
                ServerMessage::Data { id: 1, .. } => {},
                ServerMessage::Finished { id: 1, .. } => break,
                _ => panic!("unexpected staged resource reply"),
            }
        }
        {
            let wire = relay.observations().request_bytes.lock().unwrap();
            assert!(wire.windows(b"Cookie: doc=one\r\n".len()).any(|part| part == b"Cookie: doc=one\r\n"));
        }
        let cross = "http://forms.test/cross";
        let fields = RequestFields::from_info(crate::navigation_request_info(cross), socket.context_headers.get());
        socket.send(&ClientMessage::Fetch { id: 2, url: cross.into(), parameters: RequestParameters::Resource { fields, pool_key: None,
            capture_cache_body: false,
            cookie_policy: Some(ResourceCookies::Include(ResourceContext { same_site: false, partition: None, partitioned_only: false })) }, trace: false }).await.unwrap();
        loop {
            match socket.receive::<ServerMessage>().await.unwrap().unwrap() {
                ServerMessage::Head { id: 2, .. } => socket.send(&ClientMessage::Decide { id: 2, action: HeadAction::Read }).await.unwrap(),
                ServerMessage::Data { id: 2, .. } => {},
                ServerMessage::Finished { id: 2, .. } => break,
                _ => panic!("unexpected cross-site reply"),
            }
        }
        {
            let wire = relay.observations().request_bytes.lock().unwrap();
            assert!(!wire.windows(b"Cookie:".len()).any(|part| part == b"Cookie:"));
        }
        let omitted = "http://forms.test/omitted";
        let fields = RequestFields::from_info(crate::navigation_request_info(omitted), socket.context_headers.get());
        socket.send(&ClientMessage::Fetch { id: 3, url: omitted.into(), parameters: RequestParameters::Resource { fields, pool_key: None,
            capture_cache_body: false,
            cookie_policy: Some(ResourceCookies::Omit) }, trace: false }).await.unwrap();
        loop {
            match socket.receive::<ServerMessage>().await.unwrap().unwrap() {
                ServerMessage::Head { id: 3, .. } => socket.send(&ClientMessage::Decide { id: 3, action: HeadAction::Read }).await.unwrap(),
                ServerMessage::Data { id: 3, .. } => {},
                ServerMessage::Finished { id: 3, .. } => break,
                _ => panic!("unexpected omitted-credentials reply"),
            }
        }
        {
            let wire = relay.observations().request_bytes.lock().unwrap();
            assert!(!wire.windows(b"Cookie:".len()).any(|part| part == b"Cookie:"));
        }
        document(socket, &store, "http://forms.test/after").await;
    }, async { smol::Timer::after(COOKIE_PERSISTENCE_TEST_TIMEOUT).await; panic!("cross-route cookie witness timed out"); }));
    assert!(role.close().unwrap().success());
    smol::block_on(store.close()).unwrap();
    drop(store);
    smol::block_on(cleanup.finish()).unwrap();
    let wire = relay.observations().request_bytes.lock().unwrap();
    let lines: Vec<_> = wire.split(|byte| *byte == b'\n').filter(|line| line.starts_with(b"Cookie: ")).collect();
    assert_eq!(lines.len(), 1);
    assert!(lines[0].windows(b"doc=one".len()).any(|part| part == b"doc=one"));
    assert!(lines[0].windows(b"resource=two".len()).any(|part| part == b"resource=two"));
    assert!(!lines[0].windows(b"omitted=bad".len()).any(|part| part == b"omitted=bad"));
    assert!(!lines[0].windows(b"cross=bad".len()).any(|part| part == b"cross=bad"));
    drop(wire);
    relay.stop_and_join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn staged_owner_applies_ordinary_factory_redirect_before_the_next_hop() {
    use super::{ClientMessage, DocumentCompanion, DocumentTransfer, InboundParcel, ServerMessage,
        browser_binding::{BrowserNative, NativeNotice}, cookie_persistence::{BrowserStore, BrowserStoreCleanup}};
    use crate::resource_fetch::HeadAction;
    use profile_cookies::{SessionCookies, StoreConfig};
    let root = std::env::var_os("TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir)
        .join(format!("worker-cookie-factory-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut cleanup = BrowserStoreCleanup::default();
    let mut starting = BrowserStore::start(root.join("Cookies"), StoreConfig::new(SessionCookies::Restore, None), &mut cleanup).unwrap();
    let mut store = smol::block_on(starting.ready()).unwrap();
    drop(starting);
    let mut relay = spawn_relay(RelayMode::Concurrent(vec![
        RelayMode::Capture { response: b"HTTP/1.1 302 Found\r\nLocation: /next\r\nSet-Cookie: hop=one; Path=/; Max-Age=3600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() },
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: final=two; Path=/; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
    ]));
    let role = launch(relay.address());
    smol::block_on(smol::future::or(async {
        let socket = &role.socket;
        store.initialize(socket).await.unwrap();
        let target = "http://forms.test/start";
        let payload = socket.context_headers.get().unwrap().document_get_message(-1, target).unwrap();
        let companion = DocumentCompanion { id: 1, transfer: DocumentTransfer::Navigation, capture_cache_body: false,
            cookie_line: Vec::new(), cookie_owner: true, cookie_expectation: None, trace: false };
        let (loader, client) = socket.start_document_with_companion(&payload, Some(companion)).await.unwrap();
        let link = socket.node_link.as_ref().unwrap();
        let Some(InboundParcel::Assembly(bytes)) = socket.receive_service_payload(link).await.unwrap() else { panic!("missing persistence request") };
        let ServerMessage::CookiePersist { sequence, changes } = serde_json_lenient::from_slice(&bytes).unwrap() else { panic!("redirect published before persistence") };
        store.apply(socket, sequence, changes).await.unwrap();
        let Some(InboundParcel::Assembly(bytes)) = socket.receive_service_payload(link).await.unwrap() else { panic!("missing redirect companion") };
        let ServerMessage::NativeResponseInfo { filtered_headers, .. } = serde_json_lenient::from_slice(&bytes).unwrap() else { panic!("invalid redirect companion") };
        assert!(filtered_headers.iter().any(|(_, name, _)| name.eq_ignore_ascii_case(b"set-cookie")));
        let Some(InboundParcel::ClientNotification(_, bytes)) = socket.receive_service_payload(link).await.unwrap() else { panic!("missing native redirect") };
        let redirect = super::DocumentRedirect::decode(&bytes, target, fetch::referrer::REDUCE_ON_CROSS_ORIGIN).unwrap();
        assert_eq!(redirect.destination, "http://forms.test/next");
        socket.send(&ClientMessage::Decide { id: 1, action: HeadAction::Read }).await.unwrap();
        let Some(InboundParcel::ClientNotification(_, bytes)) = socket.receive_service_payload(link).await.unwrap() else { panic!("missing native completion") };
        assert_eq!(super::decode_document_completion(&bytes, 0, false).unwrap().error, 0);
        for expected in [(client, 2), (loader, 0)] {
            let Some(InboundParcel::Closed(close)) = socket.receive_service_payload(link).await.unwrap() else { panic!("missing route closure") };
            assert_eq!((close.sublink, close.sequence_length), expected);
        }
        socket.close_document_route(client, 0).await.unwrap();
        socket.close_document_route(loader, 0).await.unwrap();
        let target = "http://forms.test/next";
        let payload = socket.context_headers.get().unwrap().document_get_message(-2, target).unwrap();
        let companion = DocumentCompanion { id: 2, transfer: DocumentTransfer::Navigation, capture_cache_body: false,
            cookie_line: Vec::new(), cookie_owner: true, cookie_expectation: None, trace: false };
        let (loader, client) = socket.start_document_with_companion(&payload, Some(companion)).await.unwrap();
        let (notice, events) = smol::channel::bounded(1);
        let (result, completed) = smol::channel::bounded(1);
        let mut request = BrowserNative::new(loader, client, target.into(), notice, result, false);
        let mut committed = false;
        loop {
            let parcel = socket.receive_service_payload(link).await.unwrap().unwrap();
            if let InboundParcel::Assembly(bytes) = parcel {
                match serde_json_lenient::from_slice(&bytes).unwrap() {
                    ServerMessage::CookiePersist { sequence, changes } => { store.apply(socket, sequence, changes).await.unwrap(); committed = true; }
                    ServerMessage::NativeResponseInfo { id: 2, .. } => assert!(committed),
                    _ => panic!("unexpected final companion"),
                }
                continue;
            }
            if request.accept(socket, parcel).await.unwrap() { break; }
            if let Ok(NativeNotice::Head(_, _)) = events.try_recv() {
                assert!(committed, "final cookie precedes public head");
                socket.send(&ClientMessage::Decide { id: 2, action: HeadAction::Read }).await.unwrap();
            }
        }
        request.finish(socket).await.unwrap();
        assert_eq!(completed.recv().await.unwrap().unwrap().1, b"ok");
    }, async { smol::Timer::after(COOKIE_PERSISTENCE_TEST_TIMEOUT).await; panic!("factory cookie witness timed out"); }));
    assert!(role.close().unwrap().success());
    smol::block_on(store.close()).unwrap();
    drop(store);
    smol::block_on(cleanup.finish()).unwrap();
    let wire = relay.observations().request_bytes.lock().unwrap();
    assert!(wire.windows(b"Cookie: hop=one\r\n".len()).any(|part| part == b"Cookie: hop=one\r\n"));
    drop(wire);
    relay.stop_and_join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn process_documents_uses_staged_owner_for_ordinary_redirects() {
    use super::{DocumentTransfer, RequestFields, RequestParameters, cookie_persistence::{BrowserStore, BrowserStoreCleanup}};
    use crate::resource_fetch::HeadAction;
    use profile_cookies::{SessionCookies, StoreConfig};
    let root = std::env::var_os("TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir)
        .join(format!("process-cookie-owner-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut cleanup = BrowserStoreCleanup::default();
    let mut starting = BrowserStore::start(root.join("Cookies"), StoreConfig::new(SessionCookies::Restore, None), &mut cleanup).unwrap();
    let store = smol::block_on(starting.ready()).unwrap();
    drop(starting);
    let mut relay = spawn_relay(RelayMode::Concurrent(vec![
        RelayMode::Capture { response: b"HTTP/1.1 302 Found\r\nLocation: /next\r\nSet-Cookie: hop=one; Path=/; Max-Age=3600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec() },
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: final=two; Path=/; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: fallback=three; Path=/; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: resource=four; Path=/; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: forbidden=bad; Path=/; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
        RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() },
    ]));
    let role = launch(relay.address());
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(smol::future::or(async {
        let (documents, worker) = ProcessDocuments::start_with_cookie_store(&executor, role, Arc::default(), store);
        for (target, status) in [("http://forms.test/start", 302), ("http://forms.test/next", 200)] {
            let fields = RequestFields::from_info(crate::navigation_request_info(target), documents.headers.as_ref());
            let parameters = RequestParameters::Document { fields, transfer: DocumentTransfer::Navigation, capture_cache_body: false };
            let response = documents.request(target, parameters, |head| {
                assert_eq!(head.head.status, status);
                assert!(head.head.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(b"set-cookie")));
                Ok(HeadAction::Read)
            }).await.unwrap();
            assert_eq!(response.response.status, status);
            let header = documents.navigation_cookie_header("http://forms.test/next").await.unwrap();
            assert!(header.contains("hop=one"));
            assert_eq!(header.contains("final=two"), status == 200);
        }
        let target = "http://forms.test/fallback";
        let mut info = crate::navigation_request_info(target);
        info.method = b"POST".to_vec();
        let fields = RequestFields::from_info(info, documents.headers.as_ref());
        assert!(fields.factory_payload(target, documents.headers.as_ref().unwrap(), DocumentTransfer::Navigation).is_none());
        let parameters = RequestParameters::Document { fields, transfer: DocumentTransfer::Navigation, capture_cache_body: false };
        let response = documents.request(target, parameters, |_| Ok(HeadAction::Read)).await.unwrap();
        assert_eq!(response.response.status, 200);
        let target = "http://forms.test/resource";
        let fields = RequestFields::from_info(crate::navigation_request_info(target), documents.headers.as_ref());
        let unsupported = RequestParameters::Resource { fields, pool_key: None, cookie_policy: None, capture_cache_body: false };
        let error = documents.request(target, unsupported, |_| Ok(HeadAction::Read)).await.err().expect("missing policy must be rejected");
        assert!(matches!(error, RequestError::Control(ref error) if error.kind() == std::io::ErrorKind::PermissionDenied));
        let context = super::cookie_persistence::ResourceContext { same_site: true, partition: None, partitioned_only: false };
        let header = documents.resource_cookie_header(target, &context).await.unwrap();
        assert!(header.contains("hop=one") && header.contains("fallback=three"), "{header}");
        let blocked = super::cookie_persistence::ResourceContext { partitioned_only: true, ..context.clone() };
        assert_eq!(documents.resource_cookie_header(target, &blocked).await.unwrap(), "");
        let mut fields = RequestFields::from_info(crate::navigation_request_info(target), documents.headers.as_ref());
        fields.expect_current_cookie_line();
        fields.use_cookie_owner();
        let stale = RequestParameters::Resource { fields, pool_key: None, capture_cache_body: true,
            cookie_policy: Some(super::cookie_persistence::ResourceCookies::Include(context)) };
        let outcome = documents.request(target, stale, |_| panic!("a stale cookie snapshot must fail before the response head")).await;
        assert!(matches!(outcome, Err(RequestError::Network(super::ERR_COOKIE_SNAPSHOT_CHANGED))));
        use crate::resource_fetch::{CorsRequest, HopOrigin, ResourceCookieAccess, ResourceHopPolicy, ResourceMode, ResourceResponse, ResourceTransport};
        use cookies::{CookieJar, ResourceCookieContext, ResourceSameSite};
        use net_policy::cors::CredentialsMode;
        let jar = std::cell::RefCell::new(CookieJar::in_memory());
        let context = ResourceCookieContext { same_site: ResourceSameSite::SameSite, partition: None, partitioned_only: false };
        jar.borrow_mut().set_from_resource(target, "shadow=browser; Path=/", &context).unwrap();
        let headers = http::HeaderMap::new();
        let transport = ResourceTransport::Process(&documents);
        let policy = || ResourceHopPolicy { mode: ResourceMode::SameOrigin, redirect: None, origin: HopOrigin::Unchanged,
            referrer: "http://forms.test/", referrer_policy: fetch::referrer::REDUCE_ON_CROSS_ORIGIN,
            preflights: None, transport_security: None, top_level_site: None, cache: None };
        let request = |credentials| CorsRequest { document_url: "http://forms.test/", url: target, method: http::Method::GET, headers: &headers,
            body: Vec::new(), credentials, cookies: Some(ResourceCookieAccess { jar: &jar, context: context.clone() }) };
        let response = transport.fetch(request(CredentialsMode::Include), policy(), None, None).await.unwrap();
        assert!(matches!(response.response, ResourceResponse::Readable(_)));
        let header = documents.navigation_cookie_header("http://forms.test/after").await.unwrap();
        assert!(header.contains("resource=four"));
        assert!(!header.contains("shadow=browser"));
        assert_eq!(jar.borrow_mut().resource_header(target, &context), "shadow=browser", "network owner must not mutate the browser jar");
        {
            let wire = relay.observations().request_bytes.lock().unwrap();
            assert!(!wire.windows(b"shadow=browser".len()).any(|part| part == b"shadow=browser"));
        }
        let response = transport.fetch(request(CredentialsMode::Omit), policy(), None, None).await.unwrap();
        assert!(matches!(response.response, ResourceResponse::Readable(_)));
        {
            let wire = relay.observations().request_bytes.lock().unwrap();
            assert!(!wire.windows(b"Cookie:".len()).any(|part| part == b"Cookie:"));
        }
        let target = "http://forms.test/after";
        let fields = RequestFields::from_info(crate::navigation_request_info(target), documents.headers.as_ref());
        let parameters = RequestParameters::Document { fields, transfer: DocumentTransfer::Navigation, capture_cache_body: false };
        assert_eq!(documents.request(target, parameters, |_| Ok(HeadAction::Read)).await.unwrap().response.status, 200);
        documents.close();
        worker.await.unwrap();
    }, async { smol::Timer::after(COOKIE_PERSISTENCE_TEST_TIMEOUT).await; panic!("process cookie owner timed out"); })));
    drop(executor);
    smol::block_on(cleanup.finish()).unwrap();
    let wire = relay.observations().request_bytes.lock().unwrap();
    for value in [b"hop=one".as_slice(), b"final=two", b"fallback=three", b"resource=four"] {
        assert!(wire.windows(value.len()).any(|part| part == value));
    }
    assert!(!wire.windows(b"forbidden=bad".len()).any(|part| part == b"forbidden=bad"));
    drop(wire);
    relay.stop_and_join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn process_cookie_store_stalls_do_not_prevent_worker_shutdown() {
    use super::{DocumentTransfer, RequestFields, RequestParameters, cookie_persistence::{BrowserStore, BrowserStoreCleanup}};
    use crate::resource_fetch::HeadAction;
    use profile_cookies::{SessionCookies, StoreConfig};
    for during_startup in [true, false] {
        let root = std::env::var_os("TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir)
            .join(format!("process-cookie-stall-{}-{during_startup}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut cleanup = BrowserStoreCleanup::default();
        let mut starting = BrowserStore::start(root.join("Cookies"), StoreConfig::new(SessionCookies::Restore, None), &mut cleanup).unwrap();
        let store = smol::block_on(starting.ready()).unwrap();
        drop(starting);
        let pause = store.pause_handle();
        let (release, blocked) = std::sync::mpsc::sync_channel(1);
        let mut blocked = Some(blocked);
        if during_startup { smol::block_on(pause.pause(blocked.take().unwrap())).unwrap().recv_blocking().unwrap(); }
        let mut relay = spawn_relay(RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() });
        let role = launch(relay.address());
        let executor = smol::LocalExecutor::new();
        smol::block_on(executor.run(smol::future::or(async {
            let (documents, worker) = ProcessDocuments::start_with_cookie_store(&executor, role, Arc::default(), store);
            if !during_startup {
                let target = "http://forms.test/ready";
                let fields = RequestFields::from_info(crate::navigation_request_info(target), documents.headers.as_ref());
                let parameters = RequestParameters::Document { fields, transfer: DocumentTransfer::Navigation, capture_cache_body: false };
                assert_eq!(documents.request(target, parameters, |_| Ok(HeadAction::Read)).await.unwrap().response.status, 200);
                pause.pause(blocked.take().unwrap()).await.unwrap().recv().await.unwrap();
            }
            documents.close();
            let error = worker.await.unwrap_err();
            assert_eq!(error.kind(), if during_startup { std::io::ErrorKind::Interrupted } else { std::io::ErrorKind::TimedOut });
        }, async { smol::Timer::after(Duration::from_secs(15)).await; panic!("stalled profile prevented worker shutdown"); })));
        drop(executor);
        release.send(()).unwrap();
        smol::block_on(cleanup.finish()).unwrap();
        relay.stop_and_join();
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn staged_cookie_worker_rejects_malformed_oversized_and_misordered_owner_traffic() {
    use super::{ClientMessage, RequestFields, RequestParameters, cookie_persistence::{CookieRow, ResourceCookies}};
    use serde_json_lenient::{Value, json, to_value};
    let mut owner = cookies::StagedCookieJar::from_stored(Vec::new());
    let pending = owner.set_from_navigation("http://forms.test/", "saved=one; Path=/; Max-Age=3600").unwrap();
    let cookies::CookieChange::Add(cookie) = &pending.changes()[0] else { panic!("expected persistent cookie") };
    let row = to_value(CookieRow::from(cookie)).unwrap();
    let start = |rows: usize, bytes: usize| to_value(ClientMessage::CookieOwnerStart { rows, bytes }).unwrap();
    let chunk = |rows: Vec<Value>| json!({ "CookieOwnerChunk": { "rows": rows } });
    let ready = || to_value(ClientMessage::CookieOwnerReady).unwrap();
    let document = |line: &[u8]| {
        let mut fields = RequestFields::from_info(crate::navigation_request_info("http://forms.test/"), None);
        fields.use_cookie_owner();
        fields.cookie_line = line.to_vec();
        to_value(ClientMessage::Fetch { id: 1, url: "http://forms.test/".into(),
            parameters: RequestParameters::Document { fields, transfer: super::DocumentTransfer::Navigation, capture_cache_body: false }, trace: false }).unwrap()
    };
    let resource = || {
        let fields = RequestFields::from_info(crate::navigation_request_info("http://forms.test/resource"), None);
        to_value(ClientMessage::Fetch { id: 1, url: "http://forms.test/resource".into(),
            parameters: RequestParameters::Resource { fields, pool_key: None, cookie_policy: Some(ResourceCookies::Omit), capture_cache_body: false }, trace: false }).unwrap()
    };
    let mut invalid_enum = row.clone();
    invalid_enum["priority"] = json!(42);
    let cases: Vec<(&str, Vec<Value>)> = vec![
        ("a chunk before the declaration", vec![chunk(vec![row.clone()])]),
        ("a seal before the declaration", vec![ready()]),
        ("a row count above the profile limit", vec![start(65_537, 0)]),
        ("a byte count above the profile limit", vec![start(1, 64 * 1024 * 1024 + 1)]),
        ("a declaration repeated", vec![start(0, 0), start(0, 0)]),
        ("rows beyond the declaration", vec![start(1, 1_000_000), chunk(vec![row.clone(), row.clone()])]),
        ("bytes beyond the declaration", vec![start(1, 1), chunk(vec![row.clone()])]),
        ("an empty chunk", vec![start(1, 1_000_000), chunk(Vec::new())]),
        ("a chunk above the message row limit", vec![start(200, 10_000_000), chunk(vec![row.clone(); 129])]),
        ("a row with an unknown enum", vec![start(1, 1_000_000), chunk(vec![invalid_enum])]),
        ("an owner declaration after a browser-owned subscription", vec![to_value(ClientMessage::SubscribeNativeCookies).unwrap(), start(0, 0)]),
        ("a document owner before any bootstrap", vec![document(b"")]),
        ("a document owner during a pending bootstrap", vec![start(1, 1_000_000), document(b"")]),
        ("a document owner carrying a browser cookie line", vec![start(0, 0), ready(), document(b"saved=one")]),
        ("a resource owner before any bootstrap", vec![resource()]),
        ("an acknowledgement nobody requested", vec![to_value(ClientMessage::CookieOwnerAck { sequence: 1, committed: true }).unwrap()]),
    ];
    let mut relay = spawn_relay(RelayMode::Capture { response: Vec::new() });
    for (label, messages) in cases {
        let role = launch(relay.address());
        smol::block_on(smol::future::or(async {
            let socket = &role.socket;
            for message in &messages { socket.send(message).await.unwrap(); }
            let link = socket.node_link.as_ref().unwrap();
            assert!(matches!(socket.receive_service_payload(link).await, Ok(None) | Err(_)), "{label} must close the worker");
        }, async { smol::Timer::after(Duration::from_secs(30)).await; panic!("{label} did not close the worker"); }));
        assert!(!role.close().unwrap().success(), "{label}");
    }
    relay.stop_and_join();
}

#[test]
fn a_navigation_with_a_repeated_range_header_stays_off_the_native_factory() {
    use super::{DocumentTransfer, NetworkContextHeaders, RequestFields};
    let target = "http://forms.test/entity";
    let context = NetworkContextHeaders::default();
    let mut request = crate::navigation_info_with_defaults(target, context.user_agent.as_bytes(), context.accept_language.as_bytes());
    request.caller_headers = vec![
        (b"Range".to_vec(), b"bytes=32768-163839".to_vec()),
        (b"Range".to_vec(), b"bytes=65536-131071".to_vec()),
        (b"If-Range".to_vec(), b"\"sparse-entity\"".to_vec()),
    ];
    let repeated = RequestFields::from_info(request.clone(), Some(&context));
    assert!(repeated.factory_payload(target, &context, DocumentTransfer::Navigation).is_none(), "the worker rejects a payload that does not round trip");
    request.caller_headers.remove(0);
    let single = RequestFields::from_info(request, Some(&context));
    assert!(single.factory_payload(target, &context, DocumentTransfer::Navigation).is_some());
}
