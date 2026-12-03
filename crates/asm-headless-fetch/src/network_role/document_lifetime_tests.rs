use std::io;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use super::{NetworkRole, RequestError};
use crate::process_documents::ProcessDocuments;
use crate::test_support::{RelayMode, spawn_relay};

#[test]
#[ignore = "runs only as the bootstrapped network role"]
fn native_child() {
    let relay = std::env::var("MANGANESE_RESOURCE_TEST_RELAY").unwrap().parse().unwrap();
    crate::network_role::serve_with_inherited_trust_anchor(relay).unwrap();
}

#[test]
fn ordinary_document_uses_factory_and_preserves_delivery() {
    use crate::network_role::{DocumentTransfer, RequestFields, RequestParameters};
    use crate::resource_fetch::HeadAction;
    use crate::test_support::ROOT;
    use diagnostics::Collector;
    use std::sync::OnceLock;

    let reply = || RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: session=ok\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() };
    let mut relay = spawn_relay(RelayMode::Concurrent(vec![reply(), reply()]));
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--ignored", "--exact", "network_role::document_lifetime_tests::native_child", "--nocapture"])
        .env("MANGANESE_RESOURCE_TEST_RELAY", relay.address().to_string());
    let role = NetworkRole::spawn_with_trust_anchor(command, ROOT).unwrap();
    let link = role.socket.node_link.as_ref().unwrap();
    let mut reservations = Vec::new();
    loop {
        match link.allocate_router_state() {
            Ok(state) => reservations.push(state),
            Err(error) if error.kind() == io::ErrorKind::OutOfMemory => break,
            Err(error) => panic!("cannot reserve router states: {error}"),
        }
    }
    reservations.truncate(reservations.len().checked_sub(6).unwrap());
    let collector = Collector::new(64, 4096);
    let diagnostics = Arc::new(OnceLock::new());
    diagnostics.set(collector.clone()).unwrap();
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(smol::future::or(async {
        let (documents, worker) = ProcessDocuments::start(&executor, role, diagnostics);
        let url = "http://forms.test/document";
        for _ in 0..2 {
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
        assert_eq!(collector.take().records.iter().filter(|record| record.name == "network.factory_started").count(), 2);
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
    use crate::test_support::ROOT;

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
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--ignored", "--exact", "network_role::document_lifetime_tests::native_child", "--nocapture"])
        .env("MANGANESE_RESOURCE_TEST_RELAY", relay.address().to_string());
    let role = NetworkRole::spawn_with_trust_anchor(command, ROOT).unwrap();
    let link = role.socket.node_link.as_ref().unwrap();
    let mut reservations = Vec::new();
    loop {
        match link.allocate_router_state() {
            Ok(state) => reservations.push(state),
            Err(error) if error.kind() == io::ErrorKind::OutOfMemory => break,
            Err(error) => panic!("cannot reserve router states: {error}"),
        }
    }
    reservations.truncate(reservations.len().checked_sub(6).unwrap());
    let executor = smol::LocalExecutor::new();
    smol::block_on(executor.run(smol::future::or(async {
        let (documents, worker) = ProcessDocuments::start(&executor, role, Arc::default());
        let url = "http://forms.test/native";
        let payload = documents.headers.as_ref().unwrap().document_get_message(-1, url).unwrap();
        let fetch = || documents.native_document(url, payload.clone(), |_| ControlFlow::Continue(()),
            |head| assert_eq!(head.headers.status_line(), b"HTTP/1.1 200 OK"));
        let mut stalled = Box::pin(fetch());
        smol::future::or(async { request_seen.recv().await.unwrap(); }, async {
            panic!("stalled request completed: {:?}", stalled.as_mut().await);
        }).await;
        let sibling_url = "https://verified.https.test/sibling";
        let sibling_payload = documents.headers.as_ref().unwrap().document_get_message(-2, sibling_url).unwrap();
        let (head, received) = smol::channel::bounded(1);
        let sibling = documents.native_document(sibling_url, sibling_payload, |_| ControlFlow::Continue(()), |_| head.try_send(()).unwrap());
        let cancel = async {
            received.recv().await.unwrap();
            drop(stalled);
            release.send(()).unwrap();
            closed.recv().await.unwrap();
            body_release.send(()).unwrap();
        };
        let (result, ()) = smol::future::zip(sibling, cancel).await;
        assert_eq!(result.unwrap().1, b"ok");
        let rejected = documents.native_document(url, payload.clone(), |_| ControlFlow::Break(()), |_| panic!("redirect was followed")).await;
        assert!(matches!(rejected, Err(RequestError::Cancelled)));
        assert!(matches!(fetch().await, Err(RequestError::Network(_))));
        assert_eq!(fetch().await.unwrap().1, b"ok");
        documents.close();
        worker.await.unwrap();
    }, async { smol::Timer::after(Duration::from_secs(15)).await; panic!("native factory failed to drain"); })));
    relay.stop_and_join();
}
