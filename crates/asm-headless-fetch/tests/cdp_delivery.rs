use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;
use std::process::{Child, Command, Stdio};

use asm_headless_fetch::{Cdp, FetchError, NavigationProfile, NavigationService, NetLog, https_navigate_through_traced};
use asm_headless_fetch::test_support::{Closing, Credential, FIXTURE_VERIFICATION_TIME, HttpsOrigin, OriginScript, Presented, ROOT, RelayMode, Versions, endpoint, fixture_tls, http_get, rsa_fixture_tls, spawn_relay};
use asm_headless_fetch::network_role::NetworkRole;
use devtools_endpoint::handler::Session;
use devtools_endpoint::launch;

const CAPTURE: &str = include_str!("../data/cdp/browser-https.json");
const PAGE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 20\r\nConnection: close\r\n\r\n<!doctype html>ok!!!";
const CLIENT_KEY: [u8; 4] = [0x11, 0x22, 0x33, 0x44];
const WITNESS_URL: &str = "https://verified.https.test/witness";
const GZIP_DOCUMENT: &[u8] = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03\xb3\x51\x4c\xc9\x4f\x2e\xa9\x2c\x48\x55\xc8\x28\xc9\xcd\xb1\xb3\x29\xc9\x2c\xc9\x49\xb5\x4b\x49\x4d\xce\x4f\x49\x4d\xb1\xd1\x87\x70\x6d\x0a\xec\x92\xf2\x53\x2a\x15\x72\x13\x8b\xb2\x53\x8b\x6c\xf4\x0b\xec\x00\xca\x7c\xa1\xec\x37\x00\x00\x00";

#[test]
fn network_get_cookies_reads_the_navigation_cookie_authority() {
    for process in [false, true] {
        let mut relay = spawn_relay(RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nSet-Cookie: contract_profile=persisted; Max-Age=86400; Path=/; HttpOnly; SameSite=Lax\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec() });
        let address = SocketAddr::from(([127, 0, 0, 1], 0));
        let service = if process {
            let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
            command.arg("--network-role").arg(relay.address().to_string());
            NavigationService::start_with_network_role(address, NetworkRole::spawn(command).unwrap()).unwrap()
        } else { NavigationService::start(address, relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap() };
        let target = format!("/devtools/page/{}", launch::PAGE_ID);
        let mut page = Client::open(service.endpoint().local_addr(), &target);
        page.send_text(br#"{"id":1,"method":"Page.navigate","params":{"url":"http://forms.test/profile"}}"#);
        assert!(page.read_text().contains(r#""id":1,"result""#));
        assert_eq!(completion(&service).outcome.unwrap().status, 200);
        let reference: serde_json_lenient::Value = serde_json_lenient::from_str(include_str!("../../../oracle/harness/cookie-manager/fixtures/get-cookies.json")).unwrap();
        for (label, command) in [
            ("explicit", br#"{"id":2,"method":"Network.getCookies","params":{"urls":["http://forms.test/"]}}"#.as_slice()),
            ("default", br#"{"id":3,"method":"Network.getCookies"}"#.as_slice()),
            ("empty", br#"{"id":4,"method":"Network.getCookies","params":{"urls":[]}}"#.as_slice()),
            ("other", br#"{"id":5,"method":"Network.getCookies","params":{"urls":["http://other.test/"]}}"#.as_slice()),
        ] {
            page.send_text(command);
            let reply: serde_json_lenient::Value = serde_json_lenient::from_str(&page.read_text()).unwrap();
            let mut observed = reply["result"].clone();
            for cookie in observed["cookies"].as_array_mut().unwrap() {
                let expiry = cookie["expires"].as_f64().unwrap();
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
                assert!((expiry - now - 86400.0).abs() < 60.0);
                cookie["expires"] = "<clock>".into();
            }
            assert_eq!(observed, reference[label], "{label}, process={process}");
        }
        page.send_text(br#"{"id":6,"method":"Network.getCookies","params":{"urls":["http://forms.test/","http://forms.test/"]}}"#);
        let duplicate: serde_json_lenient::Value = serde_json_lenient::from_str(&page.read_text()).unwrap();
        assert_eq!(duplicate["result"]["cookies"].as_array().unwrap().len(), 1);
        page.send_text(br#"{"id":7,"method":"Network.getCookies","params":{"urls":[4]}}"#);
        let invalid: serde_json_lenient::Value = serde_json_lenient::from_str(&page.read_text()).unwrap();
        assert_eq!(invalid["error"]["code"], -32602);
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn fetch_pause_requires_the_owning_session_before_socks_egress() {
    for process in [false, true] {
        let mut relay = spawn_relay(RelayMode::Capture { response: PAGE.to_vec() });
        let address = SocketAddr::from(([127, 0, 0, 1], 0));
        let service = if process {
            let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
            command.arg("--network-role").arg(relay.address().to_string());
            NavigationService::start_with_network_role(address, NetworkRole::spawn(command).unwrap()).unwrap()
        } else {
            NavigationService::start(address, relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap()
        };
        let target = format!("/devtools/page/{}", launch::PAGE_ID);
        let mut owner = Client::open(service.endpoint().local_addr(), &target);
        let mut other = Client::open(service.endpoint().local_addr(), &target);
        owner.send_text(br#"{"id":1,"method":"Network.enable"}"#);
        assert_eq!(owner.read_text(), r#"{"id":1,"result":{}}"#);
        owner.send_text(br#"{"id":2,"method":"Fetch.enable"}"#);
        assert_eq!(owner.read_text(), r#"{"id":2,"result":{}}"#);

        other.send_text(br#"{"id":3,"method":"Page.navigate","params":{"url":"http://forms.test/continued"}}"#);
        let network: serde_json_lenient::Value = serde_json_lenient::from_str(&owner.read_text()).unwrap();
        assert_eq!(network["method"], "Network.requestWillBeSent");
        let paused: serde_json_lenient::Value = serde_json_lenient::from_str(&owner.read_text()).unwrap();
        assert_eq!(paused["method"], "Fetch.requestPaused");
        assert_eq!(paused["params"]["networkId"], network["params"]["requestId"]);
        assert_eq!(paused["params"]["request"]["url"], "http://forms.test/continued");
        assert_eq!(paused["params"]["resourceType"], "Document");
        assert!(!relay.observations().handshake.load(std::sync::atomic::Ordering::SeqCst));

        let id = paused["params"]["requestId"].as_str().unwrap();
        let resume = format!(r#"{{"id":4,"method":"Fetch.continueRequest","params":{{"requestId":"{id}"}}}}"#);
        other.send_text(resume.as_bytes());
        assert!(other.read_text().contains("Invalid InterceptionId"));
        assert!(!relay.observations().handshake.load(std::sync::atomic::Ordering::SeqCst));
        owner.send_text(resume.as_bytes());
        assert!(other.read_text().contains(r#""id":3,"result""#));
        assert_eq!(completion(&service).outcome.unwrap().status, 200);
        assert!(relay.observations().request_bytes.lock().unwrap().starts_with(b"GET /continued "));

        other.send_text(br#"{"id":5,"method":"Page.navigate","params":{"url":"http://forms.test/detached"}}"#);
        loop {
            let event: serde_json_lenient::Value = serde_json_lenient::from_str(&owner.read_text()).unwrap();
            if event["method"] == "Fetch.requestPaused" {
                assert_eq!(event["params"]["request"]["url"], "http://forms.test/detached");
                break;
            }
        }
        assert!(relay.observations().request_bytes.lock().unwrap().starts_with(b"GET /continued "));
        owner.close_and_expect_shutdown();
        assert!(other.read_text().contains(r#""id":5,"result""#));
        assert_eq!(completion(&service).outcome.unwrap().status, 200);
        assert!(relay.observations().request_bytes.lock().unwrap().starts_with(b"GET /detached "));
        other.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn basic_authentication_retries_without_consuming_the_challenge_body() {
    const CHALLENGE: &[u8] = b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: bAsIc realm=\"witness realm\"\r\nContent-Type: text/plain\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    for process in [false, true] {
        let (release, held) = std::sync::mpsc::sync_channel(1);
        let (request_seen, _seen) = smol::channel::bounded(1);
        let (observed, closed) = smol::channel::bounded(1);
        let held_challenge = HttpsOrigin::new(OriginScript::StallBody {
            partial: b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: bAsIc realm=\"witness realm\"\r\nSet-Cookie: auth-stage=one; Secure; Path=/\r\nContent-Type: text/plain\r\nContent-Length: 1024\r\nConnection: close\r\n\r\n".to_vec(),
            request_seen, release: held, observed,
        });
        let respond = |response: &[u8]| HttpsOrigin::new(OriginScript::Respond { response: response.to_vec(), closing: Closing::CloseNotify });
        let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![held_challenge, respond(PAGE), respond(CHALLENGE), respond(CHALLENGE)]));
        let address = SocketAddr::from(([127, 0, 0, 1], 0));
        let service = if process {
            let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
            command.arg("--network-role").arg(relay.address().to_string());
            NavigationService::start_with_network_role(address, NetworkRole::spawn(command).unwrap()).unwrap()
        } else {
            NavigationService::start(address, relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap()
        };
        let target = format!("/devtools/page/{}", launch::PAGE_ID);
        let mut debugger = Client::open(service.endpoint().local_addr(), &target);
        debugger.send_text(br#"{"id":1,"method":"Network.enable"}"#);
        assert_eq!(debugger.read_text(), r#"{"id":1,"result":{}}"#);
        debugger.send_text(br#"{"id":2,"method":"Fetch.enable","params":{"handleAuthRequests":true}}"#);
        assert_eq!(debugger.read_text(), r#"{"id":2,"result":{}}"#);
        for (port, credentials, expected_status, refused) in [
            (443, serde_json_lenient::json!({"response":"ProvideCredentials","username":"user","password":"pass"}), 200, false),
            (444, serde_json_lenient::json!({"response":"CancelAuth"}), 401, false),
            (445, serde_json_lenient::json!({"response":"Default"}), 401, true),
        ] {
            let origin = if port == 443 { "https://verified.https.test".to_owned() } else { format!("https://verified.https.test:{port}") };
            let url = format!("{origin}/protected");
            let navigate = serde_json_lenient::json!({"id":3,"method":"Page.navigate","params":{"url":url}});
            debugger.send_text(navigate.to_string().as_bytes());
            let read = |debugger: &mut Client| serde_json_lenient::from_str::<serde_json_lenient::Value>(&debugger.read_text()).unwrap();
            let network = read(&mut debugger);
            assert_eq!(network["method"], "Network.requestWillBeSent");
            let paused = read(&mut debugger);
            assert_eq!(paused["method"], "Fetch.requestPaused");
            assert_eq!(paused["params"]["networkId"], network["params"]["requestId"]);
            let request_id = paused["params"]["requestId"].as_str().unwrap();
            if expected_status == 200 {
                let premature = serde_json_lenient::json!({"id":6,"method":"Fetch.continueWithAuth","params":{
                    "requestId":request_id,"authChallengeResponse":{"response":"Default"},
                }});
                debugger.send_text(premature.to_string().as_bytes());
                assert_eq!(read(&mut debugger)["error"]["message"], "authChallengeResponse not expected.");
            }
            let resume = serde_json_lenient::json!({"id":4,"method":"Fetch.continueRequest","params":{"requestId":request_id}});
            debugger.send_text(resume.to_string().as_bytes());
            assert_eq!(read(&mut debugger)["id"], 4);
            let challenge = read(&mut debugger);
            assert_eq!(challenge["method"], "Fetch.authRequired");
            assert_eq!(challenge["params"]["requestId"], request_id);
            assert_eq!(challenge["params"]["frameId"], paused["params"]["frameId"]);
            assert_eq!(challenge["params"]["request"], paused["params"]["request"]);
            assert!(challenge["params"].get("networkId").is_none());
            assert_eq!(challenge["params"]["authChallenge"], serde_json_lenient::json!({
                "source":"Server","scheme":"basic","realm":"witness realm","origin":origin,
            }));
            assert!(!relay.observations().request.lock().unwrap().to_ascii_lowercase().contains("\r\nauthorization:"));
            if expected_status == 200 {
                debugger.send_text(resume.to_string().as_bytes());
                assert_eq!(read(&mut debugger)["error"]["message"], "authChallengeResponse required.");
            }
            let answer = serde_json_lenient::json!({"id":5,"method":"Fetch.continueWithAuth","params":{
                "requestId":request_id,"authChallengeResponse":credentials,
            }});
            debugger.send_text(answer.to_string().as_bytes());
            let mut completed = false;
            let mut continued = false;
            let mut responded = false;
            let mut statuses = Vec::new();
            // Chromium refuses an empty error response, then reports the load of its error page.
            let empty_error = expected_status == 401 && !refused;
            let mut refused_empty = false;
            while !(completed && continued && responded) {
                let response = read(&mut debugger);
                assert!(!response.to_string().contains("dXNlcjpwYXNz"));
                if response["id"] == 3 {
                    responded = response.get("result").is_some();
                    assert_eq!(response["result"]["errorText"].as_str(), if refused { Some("net::ERR_INVALID_AUTH_CREDENTIALS") }
                        else { empty_error.then_some("net::ERR_HTTP_RESPONSE_CODE_FAILURE") });
                }
                if response["id"] == 5 { continued = response.get("result").is_some(); }
                match response["method"].as_str() {
                    Some("Network.responseReceived") => statuses.push(response["params"]["response"]["status"].as_i64().unwrap()),
                    Some("Network.loadingFinished") => {
                        assert!(!refused);
                        assert_eq!(refused_empty, empty_error);
                        completed = true;
                    }
                    Some("Network.loadingFailed") if refused => {
                        assert_eq!(response["params"]["errorText"], "net::ERR_INVALID_AUTH_CREDENTIALS");
                        completed = true;
                    }
                    Some("Network.loadingFailed") => {
                        assert!(empty_error);
                        assert_eq!(response["params"]["errorText"], "net::ERR_HTTP_RESPONSE_CODE_FAILURE");
                        refused_empty = true;
                    }
                    Some("Network.requestWillBeSent" | "Fetch.requestPaused" | "Fetch.authRequired") => panic!("the retry created another interception"),
                    _ => {}
                }
            }
            assert_eq!(statuses, [expected_status]);
            match completion(&service).outcome {
                Ok(response) => assert_eq!((i64::from(response.status), refused), (expected_status, false)),
                Err(error) => assert_eq!((error.net_error(), refused), (Some(-338), true)),
            }
            let request = relay.observations().request.lock().unwrap().clone();
            assert_eq!(request.contains("\r\nAuthorization: Basic dXNlcjpwYXNz\r\n"), expected_status == 200);
            if expected_status == 200 {
                assert!(request.contains("\r\nCookie: auth-stage=one\r\n"));
                release.send(()).unwrap();
                assert!(smol::block_on(smol::future::or(async { closed.recv().await.is_ok() }, async {
                    smol::Timer::after(Duration::from_secs(5)).await;
                    false
                })));
            }
        }
        debugger.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
    }
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let value = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(ALPHABET[((value >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((value >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { ALPHABET[((value >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { ALPHABET[(value & 63) as usize] as char } else { '=' });
    }
    out
}

#[test]
fn certificate_lookup_uses_the_verified_committed_page_chain() {
    let origin = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let address = service.endpoint().local_addr();
    let mut page = Client::open(address, &format!("/devtools/page/{}", launch::PAGE_ID));
    let mut browser = Client::open(address, &format!("/devtools/browser/{}", launch::BROWSER_ID));
    let other = create_page(&mut browser);
    let mut other_page = Client::open(address, &format!("/devtools/page/{other}"));
    let query = br#"{"id":1,"method":"Network.getCertificate","params":{"origin":"https://verified.https.test/path"}}"#;
    page.send_text(query);
    assert_eq!(page.read_text(), r#"{"id":1,"result":{"tableNames":[]}}"#);
    page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    assert!(page.read_text().contains("\"isDownload\":false"));
    completion(&service).outcome.expect("the document verifies");
    page.send_text(query);
    let leaf = base64(include_bytes!("../data/leaf.der"));
    let root = base64(include_bytes!("../data/root.der"));
    let expected = format!(r#"{{"id":1,"result":{{"tableNames":["{leaf}","{root}"]}}}}"#);
    assert_eq!(page.read_text(), expected);
    other_page.send_text(query);
    assert_eq!(other_page.read_text(), r#"{"id":1,"result":{"tableNames":[]}}"#);
    page.send_text(br#"{"id":3,"method":"Network.getCertificate","params":{"origin":"http://verified.https.test"}}"#);
    assert_eq!(page.read_text(), r#"{"id":3,"result":{"tableNames":[]}}"#);
    page.send_text(br#"{"id":3,"method":"Network.getCertificate","params":{"origin":"https://different.test"}}"#);
    assert_eq!(page.read_text(), r#"{"id":3,"result":{"tableNames":[]}}"#);
    browser.send_text(format!(r#"{{"id":4,"method":"Target.attachToTarget","params":{{"targetId":"{}","flatten":true}}}}"#, launch::PAGE_ID).as_bytes());
    let event = browser.read_text();
    let session = event.split_once("\"sessionId\":\"").and_then(|(_, rest)| rest.split_once('"')).unwrap().0.to_owned();
    assert!(browser.read_text().contains(&session));
    browser.send_text(format!(r#"{{"id":1,"method":"Network.getCertificate","params":{{"origin":"https://verified.https.test"}},"sessionId":"{session}"}}"#).as_bytes());
    assert_eq!(browser.read_text(), format!(r#"{{"id":1,"result":{{"tableNames":["{leaf}","{root}"]}},"sessionId":"{session}"}}"#));
    other_page.close_and_expect_shutdown();
    page.close_and_expect_shutdown();
    browser.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn document_security_details_match_the_negotiated_suite() {
    let cases = [
        (0x1301, Credential::Rsa, "TLS 1.3", "AES_128_GCM", ""),
        (0x1302, Credential::Rsa, "TLS 1.3", "AES_256_GCM", ""),
        (0x1303, Credential::Rsa, "TLS 1.3", "CHACHA20_POLY1305", ""),
        (0xc02b, Credential::Ec, "TLS 1.2", "AES_128_GCM", "ECDHE_ECDSA"),
        (0xc02f, Credential::Rsa, "TLS 1.2", "AES_128_GCM", "ECDHE_RSA"),
        (0xc02c, Credential::Ec, "TLS 1.2", "AES_256_GCM", "ECDHE_ECDSA"),
        (0xc030, Credential::Rsa, "TLS 1.2", "AES_256_GCM", "ECDHE_RSA"),
        (0xcca9, Credential::Ec, "TLS 1.2", "CHACHA20_POLY1305", "ECDHE_ECDSA"),
        (0xcca8, Credential::Rsa, "TLS 1.2", "CHACHA20_POLY1305", "ECDHE_RSA"),
    ];
    for (suite, credential, protocol, cipher, exchange) in cases {
        let mut origin = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
        origin.forced_suite = Some(suite);
        origin.credential = credential;
        if protocol == "TLS 1.2" { origin.versions = Versions::Tls12Only; }
        let mut relay = spawn_relay(RelayMode::Https(origin));
        let tls = if credential == Credential::Ec { fixture_tls } else { rsa_fixture_tls };
        let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), tls).unwrap();
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
        assert_eq!(page.read_text(), r#"{"id":1,"result":{}}"#);
        page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
        let messages: Vec<_> = (0..4).map(|_| page.read_control_text()).collect();
        let response = messages.iter().find(|message| message.contains("Network.responseReceived")).expect("a document response");
        assert!(response.contains(&format!("\"protocol\":\"{protocol}\",\"cipher\":\"{cipher}\",\"keyExchange\":\"{exchange}\"")), "suite {suite:04x}: {response}");
        assert!(response.contains("\"certificateTransparencyCompliance\":\"not-compliant\""));
        assert!(completion(&service).outcome.is_ok());
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn stale_ct_log_list_reports_unknown_compliance_over_cdp() {
    let origin = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let stale_tls = || {
        let trust = vec![tls_client::TrustEntry { kind: tls_client::TrustKind::Anchor, der: ROOT.to_vec(), dns_names: Vec::new(), cidrs: Vec::new() }];
        tls_client::BrowserTls::new(tls_client::CertificatePolicy::new(trust).with_verification_time(1_797_255_587))
    };
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), stale_tls).unwrap();
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
    assert_eq!(page.read_text(), r#"{"id":1,"result":{}}"#);
    page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let messages: Vec<_> = (0..4).map(|_| page.read_control_text()).collect();
    let response = messages.iter().find(|message| message.contains("Network.responseReceived")).expect("a document response");
    assert!(response.contains(r#""certificateTransparencyCompliance":"unknown""#), "{response}");
    assert!(completion(&service).outcome.is_ok());
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn hsts_static_preload_timeliness_flips_at_the_70_day_boundary() {
    use std::path::Path;
    use std::time::UNIX_EPOCH;
    use net_policy::hsts::HstsPreloads;

    let build = UNIX_EPOCH + Duration::from_secs(1_793_218_802);
    let expiration = build + Duration::from_secs(70 * 86_400);
    let table = br#"{"entries":[{"name":"preloaded.example.com","mode":"force-https","include_subdomains":true}]}"#;
    for (pinned, expect_hsts) in [(expiration - Duration::from_secs(1), true), (expiration, false)] {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
            .join(format!("hsts-preload-boundary-{}-{expect_hsts}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let preloads = HstsPreloads::from_chromium_json(table, build).unwrap().with_pinned_time(pinned);
        let profile = NavigationProfile { directory: root.join("profile"), disk_cache_root: None, adblock_seed: None, hsts_preloads: Some(preloads) };
        let mut relay = spawn_relay(RelayMode::RejectConnect);
        let service = NavigationService::start_with_profile_storage(
            SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls, profile,
        ).unwrap();
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
        assert_eq!(page.read_text(), r#"{"id":1,"result":{}}"#);
        page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"http://preloaded.example.com/probe"}}"#);
        let mut requests = Vec::new();
        loop {
            let text = page.read_text();
            if text.contains(r#""method":"Network.requestWillBeSent""#) {
                requests.push(text);
            } else if text.contains(r#""id":2,"#) {
                assert!(text.contains("net::ERR_SOCKS_CONNECTION_FAILED"), "{text}");
                break;
            }
        }
        if expect_hsts {
            assert_eq!(requests.len(), 2, "{requests:?}");
            assert!(requests[1].contains(r#""Non-Authoritative-Reason":"HSTS""#), "{requests:?}");
        } else {
            assert_eq!(requests.len(), 3, "{requests:?}");
            assert!(requests[1].contains(r#""Non-Authoritative-Reason":"HttpsUpgrades""#), "{requests:?}");
            assert!(requests[2].contains(r#""Non-Authoritative-Reason":"HttpsUpgrades""#), "{requests:?}");
        }
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
        std::fs::remove_dir_all(root).unwrap();
    }
}

struct ResumptionPeer(Child);

impl Drop for ResumptionPeer {
    fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); }
}

#[test]
fn resumed_document_uses_the_authenticated_session_identity() {
    for (version, version_label) in [("1.2", "TLS 1.2"), ("1.3", "TLS 1.3")] {
        check_document_resumption(version, version_label, |endpoint, relay| {
            NavigationService::start(endpoint, relay.address(), Arc::clone(relay.counter()), rsa_fixture_tls).unwrap()
        });
        check_document_resumption(version, version_label, |endpoint, relay| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
            command.args(["--network-role-rsa", &relay.address().to_string()]);
            NavigationService::start_with_network_role(endpoint, NetworkRole::spawn(command).unwrap()).unwrap()
        });
    }
}

fn check_document_resumption(version: &str, version_label: &str, start: impl FnOnce(SocketAddr, &asm_headless_fetch::test_support::Relay) -> NavigationService) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let data = manifest.join("data");
    let python = std::env::var("TLS_INTEROP_PYTHON").unwrap_or_else(|_| "python3.15".to_owned());
    let child = Command::new(python)
        .args(["-I", manifest.join("tests/support/rustls_peer.py").to_str().unwrap(), "--port", &address.port().to_string()])
        .args(["--cert", data.join("rsa-leaf.der").to_str().unwrap(), "--key", data.join("rsa-leaf.key.der").to_str().unwrap(), "--tls-version", version])
        .stdin(Stdio::null()).stdout(Stdio::null()).spawn().expect("the owned Rustls Python starts");
    let _peer = ResumptionPeer(child);
    let started = std::time::Instant::now();
    while TcpStream::connect(address).is_err() {
        assert!(started.elapsed() < Duration::from_secs(5), "the TLS peer listens");
        std::thread::yield_now();
    }
    let mut relay = spawn_relay(RelayMode::Forward(address));
    let service = start(SocketAddr::from(([127, 0, 0, 1], 0)), &relay);
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":9,"method":"Network.enable"}"#);
    assert_eq!(page.read_text(), r#"{"id":9,"result":{}}"#);
    let leaf = base64(include_bytes!("../data/rsa-leaf.der"));
    let root = base64(include_bytes!("../data/rsa-root.der"));
    for (id, expected) in [(1, "New,"), (2, "Reused,")] {
        page.send_text(format!(r#"{{"id":{id},"method":"Page.navigate","params":{{"url":"https://verified.https.test/{id}"}}}}"#).as_bytes());
        let messages: Vec<_> = (0..4).map(|_| page.read_control_text()).collect();
        let reply = messages.iter().find(|message| message.contains(&format!("\"id\":{id},"))).expect("the navigation reply");
        let response = messages.iter().find(|message| message.contains("Network.responseReceived")).expect("the network response");
        assert!(response.contains(r#""certificateTransparencyCompliance":"not-compliant""#), "{response}");
        assert!(response.contains(&format!(r#""protocol":"{version_label}""#)), "{response}");
        assert!(reply.contains("\"isDownload\":false"), "{reply}");
        let document = completion_for_loader(&service, &reply).outcome.expect("the TLS document loads");
        let body = String::from_utf8_lossy(&document.body);
        assert!(body.contains(expected), "the TLS server must report {expected}: {body}");
        page.send_text(br#"{"id":3,"method":"Network.getCertificate","params":{"origin":"https://verified.https.test"}}"#);
        assert_eq!(page.read_text(), format!(r#"{{"id":3,"result":{{"tableNames":["{leaf}","{root}"]}}}}"#));
    }
    page.send_text(br#"{"id":4,"method":"Page.navigate","params":{"url":"https://different.test/"}}"#);
    let messages: Vec<_> = (0..3).map(|_| page.read_text()).collect();
    let failed = messages.iter().find(|message| message.contains("\"id\":4,")).expect("the failed navigation reply");
    assert!(failed.contains("net::ERR_CERT_COMMON_NAME_INVALID"), "{failed}");
    assert!(completion_for_loader(&service, &failed).outcome.is_err());
    page.send_text(br#"{"id":5,"method":"Network.getCertificate","params":{"origin":"https://different.test"}}"#);
    assert_eq!(page.read_text(), r#"{"id":5,"result":{"tableNames":[]}}"#);
    page.close_and_expect_shutdown();
    drop(service);
    let untrusted = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let mut other = Client::open(untrusted.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    other.send_text(br#"{"id":6,"method":"Page.navigate","params":{"url":"https://verified.https.test/"}}"#);
    let failed = other.read_text();
    assert!(failed.contains("net::ERR_CERT_AUTHORITY_INVALID"), "{failed}");
    assert!(completion_for_loader(&untrusted, &failed).outcome.is_err());
    other.send_text(br#"{"id":7,"method":"Network.getCertificate","params":{"origin":"https://verified.https.test"}}"#);
    assert_eq!(other.read_text(), r#"{"id":7,"result":{"tableNames":[]}}"#);
    other.close_and_expect_shutdown();
    drop(untrusted);
    relay.stop_and_join();
}

fn capture() -> Vec<String> {
    CAPTURE.lines().filter(|line| !line.is_empty() && !line.starts_with('#')).map(str::to_owned).collect()
}

fn completion(service: &NavigationService) -> asm_headless_fetch::NavigationCompletion {
    completion_for(service, launch::PAGE_ID)
}

fn completion_for(service: &NavigationService, frame_id: &str) -> asm_headless_fetch::NavigationCompletion {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(result) = service.take_completion(frame_id) {
            return result;
        }
        assert!(std::time::Instant::now() < deadline, "the navigation did not terminate");
        std::thread::yield_now();
    }
}

fn completion_for_loader(service: &NavigationService, reply: &str) -> asm_headless_fetch::NavigationCompletion {
    let loader = reply.split_once("\"loaderId\":\"").and_then(|(_, value)| value.split_once('"'))
        .map(|(value, _)| value).expect("a loader ID in the reply");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(result) = service.take_completion(launch::PAGE_ID) {
            if result.loader_id == loader { return result; }
        }
        assert!(std::time::Instant::now() < deadline, "the replacement did not terminate");
        std::thread::yield_now();
    }
}

fn wait_signal(receiver: &smol::channel::Receiver<()>) -> bool {
    smol::block_on(smol::future::or(async { receiver.recv().await.is_ok() }, async {
        smol::Timer::after(Duration::from_secs(5)).await;
        false
    }))
}

fn assert_same_request(messages: &[&String]) {
    let id = messages[0].split_once("\"requestId\":\"").and_then(|(_, rest)| rest.split_once('"'))
        .map(|(id, _)| id).expect("the first event has a request ID");
    assert!(messages.iter().all(|message| message.contains(&format!("\"requestId\":\"{id}\""))), "{messages:?}");
}

fn create_page(browser: &mut Client) -> String {
    browser.send_text(br#"{"id":50,"method":"Target.createTarget","params":{"url":"about:blank"}}"#);
    let reply = browser.read_text();
    reply.strip_prefix(r#"{"id":50,"result":{"targetId":""#)
        .and_then(|rest| rest.strip_suffix(r#""}}"#)).expect("the created target ID").to_owned()
}

fn close_target(browser: &mut Client, target: &str) {
    browser.send_text(format!(r#"{{"id":51,"method":"Target.closeTarget","params":{{"targetId":"{target}"}}}}"#).as_bytes());
    assert_eq!(browser.read_text(), r#"{"id":51,"result":{"success":true}}"#);
}

fn assert_discovered_url(service: &NavigationService, browser: &mut Client, target: &str, url: &str) {
    browser.send_text(format!(r#"{{"id":52,"method":"Target.getTargetInfo","params":{{"targetId":"{target}"}}}}"#).as_bytes());
    let reply = browser.read_text();
    assert!(reply.contains(&format!("\"url\":\"{url}\"")), "{reply}");
    browser.send_text(br#"{"id":53,"method":"Target.getTargets"}"#);
    let targets = browser.read_text();
    let entry = targets.split('{').find(|entry| entry.starts_with(&format!("\"targetId\":\"{target}\""))).expect("the target is listed");
    assert!(entry.contains(&format!("\"url\":\"{url}\"")), "{targets}");
    let listing = String::from_utf8(http_get(service.endpoint().local_addr(), "/json/list")).expect("UTF-8 discovery");
    let entry = listing.split('{').find(|entry| entry.contains(&format!("\"id\": \"{target}\""))).expect("the target is listed");
    assert!(entry.contains(&format!("\"url\": \"{url}\"")), "{listing}");
}

struct Client {
    stream: TcpStream,
}

impl Client {
    fn open(address: SocketAddr, path: &str) -> Self {
        let stream = TcpStream::connect(address).expect("the endpoint accepts the session");
        stream.set_read_timeout(Some(Duration::from_secs(5))).expect("a bounded session read");
        let mut client = Self { stream };
        client.handshake(path);
        client
    }

    fn handshake(&mut self, path: &str) {
        write!(
            self.stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )
        .expect("the handshake is sent");
        let mut response = Vec::new();
        while !response.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8; 1];
            self.stream.read_exact(&mut byte).expect("the handshake answer");
            response.push(byte[0]);
        }
        let response = String::from_utf8(response).expect("a UTF-8 handshake");
        assert!(response.starts_with("HTTP/1.1 101 WebSocket Protocol Handshake\r\n"), "{response}");
        assert!(response.contains("\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"), "{response}");
    }

    fn send_text(&mut self, payload: &[u8]) {
        let mut frame = vec![0x81];
        if payload.len() <= 125 { frame.push(0x80 | payload.len() as u8); }
        else { frame.push(0x80 | 126); frame.extend_from_slice(&u16::try_from(payload.len()).expect("a bounded test message").to_be_bytes()); }
        frame.extend_from_slice(&CLIENT_KEY);
        frame.extend(payload.iter().enumerate().map(|(index, byte)| byte ^ CLIENT_KEY[index % 4]));
        self.stream.write_all(&frame).expect("the message is sent");
    }

    fn read_frame(&mut self) -> (u8, Vec<u8>) {
        let mut head = [0u8; 2];
        self.stream.read_exact(&mut head).expect("a server frame");
        assert_eq!(head[1] & 0x80, 0, "the endpoint writes unmasked frames");
        let length = match head[1] & 0x7f {
            126 => {
                let mut bytes = [0u8; 2];
                self.stream.read_exact(&mut bytes).expect("an extended length");
                usize::from(u16::from_be_bytes(bytes))
            }
            127 => {
                let mut bytes = [0u8; 8];
                self.stream.read_exact(&mut bytes).expect("an extended length");
                usize::try_from(u64::from_be_bytes(bytes)).expect("a frame length")
            }
            length => usize::from(length),
        };
        let mut payload = vec![0u8; length];
        self.stream.read_exact(&mut payload).expect("a frame payload");
        (head[0], payload)
    }

    fn read_text(&mut self) -> String {
        let (opcode, payload) = self.read_frame();
        assert_eq!(opcode, 0x81, "the endpoint writes text frames");
        String::from_utf8(payload).expect("a UTF-8 CDP message")
    }

    fn read_control_text(&mut self) -> String {
        loop {
            let message = self.read_text();
            if !message.contains(r#""method":"Network.dataReceived""#) { return message; }
        }
    }

    fn assert_idle(&mut self) {
        let previous = self.stream.read_timeout().unwrap();
        self.stream.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        let mut byte = [0u8; 1];
        match self.stream.read(&mut byte) {
            Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Ok(0) => panic!("the endpoint closed the session"),
            Ok(_) => panic!("the session received a frame it must not receive"),
            Err(error) => panic!("the session read failed: {error}"),
        }
        self.stream.set_read_timeout(previous).unwrap();
    }

    fn close_and_expect_shutdown(&mut self) {
        let mut frame = vec![0x88, 0x80];
        frame.extend_from_slice(&CLIENT_KEY);
        self.stream.write_all(&frame).expect("the close frame is sent");
        assert_eq!(self.read_frame(), (0x88, vec![0x03, 0xe8]), "the endpoint answers the close");
        let mut rest = Vec::new();
        self.stream.read_to_end(&mut rest).expect("the endpoint closes the session");
        assert!(rest.is_empty(), "no frame follows the close");
    }
}

#[test]
fn the_assembly_publishes_the_captured_network_events_to_an_enabled_page_session() {
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify })));
    let cdp = Cdp::enabled();
    let fetched = https_navigate_through_traced(
        relay.address(),
        Arc::clone(relay.counter()),
        "https://verified.https.test/",
        &fixture_tls(),
        &NetLog::disabled(),
        &cdp,
    );
    relay.stop_and_join();
    assert_eq!(fetched.outcome.expect("the verified HTTPS fetch completes"), b"<!doctype html>ok!!!".to_vec());
    let events = cdp.render();
    assert_eq!(events, capture(), "the fetch produced the frozen browser's three lines");

    let service = endpoint();
    let page = Session::Page(launch::PAGE_ID.to_owned());
    let mut client = Client::open(service.local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));

    for event in &events {
        assert_eq!(service.publish(&page, event), 0, "Chromium reports no event before Network.enable");
    }
    client.assert_idle();

    client.send_text(br#"{"id":1,"method":"Network.enable"}"#);
    assert_eq!(client.read_text(), r#"{"id":1,"result":{}}"#);

    for event in &events {
        assert_eq!(service.publish(&page, event), 1, "the enabled page session receives the event");
    }
    let received: Vec<String> = (0..events.len()).map(|_| client.read_text()).collect();
    assert_eq!(received, capture(), "the three events arrive in publication order with the capture's payloads");

    client.close_and_expect_shutdown();
    assert!(http_get(service.local_addr(), "/json/version").starts_with(b"HTTP/1.1 200 OK\r\n"), "the endpoint keeps serving");
}

#[test]
fn auto_attached_session_navigates_through_the_real_service() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nauto";
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
        response: response.to_vec(), closing: Closing::CloseNotify,
    })));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
    browser.send_text(br#"{"id":1,"method":"Target.setAutoAttach","params":{"autoAttach":true,"waitForDebuggerOnStart":false,"flatten":true}}"#);
    let events: Vec<_> = (0..3).map(|_| browser.read_text()).collect();
    let page = events.iter().find(|event| event.contains(&format!("\"targetId\":\"{}\"", launch::PAGE_ID))).unwrap();
    let session = page.split_once("\"sessionId\":\"").unwrap().1.split('"').next().unwrap();
    assert!(browser.read_text().contains("\"id\":1"));
    browser.send_text(format!(r#"{{"id":2,"method":"Page.navigate","params":{{"url":"https://verified.https.test/witness"}},"sessionId":"{session}"}}"#).as_bytes());
    let reply = browser.read_text();
    assert!(reply.contains("\"id\":2") && reply.contains(session), "{reply}");
    assert_eq!(completion(&service).outcome.unwrap().body, b"auto");
    browser.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn page_navigate_uses_the_verified_https_response_and_correlates_its_reply() {
    let response = b"HTTP/1.1 201 Created\r\nContent-Type: text/plain\r\nContent-Length: 6\r\n\r\nactual";
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
        response: response.to_vec(), closing: Closing::CloseNotify,
    })));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
    page.send_text(br#"{"id":17,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let reply = page.read_text();
    let completion = completion(&service);
    assert_eq!(reply, format!(r#"{{"id":17,"result":{{"frameId":"{}","loaderId":"{}","isDownload":false}}}}"#, launch::PAGE_ID, completion.loader_id));
    assert_eq!(completion.frame_id, launch::PAGE_ID);
    let received = completion.outcome.expect("the peer response was verified");
    assert_eq!(received.status, 201);
    assert_eq!(received.body, b"actual");
    assert!(received.headers.iter().any(|(name, value)| name.eq_ignore_ascii_case(b"content-type") && value == b"text/plain"));
    assert!(relay.observations().request.lock().expect("request lock").starts_with("GET /witness HTTP/1.1\r\n"));
    assert_discovered_url(&service, &mut browser, launch::PAGE_ID, WITNESS_URL);
    browser.close_and_expect_shutdown();
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn page_navigate_reports_a_real_certificate_failure() {
    let mut origin = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    origin.presented = Presented::Untrusted;
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
    page.send_text(br#"{"id":18,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let reply = page.read_text();
    let completion = completion(&service);
    assert!(matches!(completion.outcome, Err(FetchError::Http1(_))));
    assert_eq!(reply, format!(r#"{{"id":18,"result":{{"frameId":"{}","loaderId":"{}","errorText":"net::ERR_CERT_AUTHORITY_INVALID","isDownload":false}}}}"#, launch::PAGE_ID, completion.loader_id));
    page.send_text(br#"{"id":19,"method":"Network.getCertificate","params":{"origin":"https://verified.https.test"}}"#);
    assert_eq!(page.read_text(), r#"{"id":19,"result":{"tableNames":[]}}"#);
    assert_discovered_url(&service, &mut browser, launch::PAGE_ID, "about:blank");
    browser.close_and_expect_shutdown();
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn a_pre_header_failure_does_not_replace_an_earlier_committed_url() {
    let first = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let mut second = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    second.presented = Presented::Untrusted;
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![first, second]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
    page.send_text(br#"{"id":28,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let first = page.read_text();
    assert!(first.contains("\"isDownload\":false") && !first.contains("errorText"));
    page.send_text(br#"{"id":29,"method":"Page.navigate","params":{"url":"https://verified.https.test/failure"}}"#);
    let second = page.read_text();
    assert!(second.contains("net::ERR_CERT_AUTHORITY_INVALID"), "{second}");
    assert_discovered_url(&service, &mut browser, launch::PAGE_ID, WITNESS_URL);
    browser.close_and_expect_shutdown();
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn no_content_and_attachment_responses_do_not_commit_the_target_url() {
    for (response, download) in [
        (b"HTTP/1.1 204 No Content\r\n\r\n".as_slice(), false),
        (b"HTTP/1.1 205 Reset Content\r\nContent-Length: 0\r\n\r\n".as_slice(), false),
        (b"HTTP/1.1 200 OK\r\nContent-Disposition: Attachment; filename=sample.bin\r\nContent-Length: 0\r\n\r\n".as_slice(), true),
    ] {
        let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: response.to_vec(), closing: Closing::CloseNotify,
        })));
        let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
            .expect("the navigation service starts");
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
        page.send_text(br#"{"id":25,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
        let reply = page.read_text();
        assert!(reply.contains("\"errorText\":\"net::ERR_ABORTED\""), "{reply}");
        assert!(reply.contains(&format!("\"isDownload\":{download}")), "{reply}");
        assert_discovered_url(&service, &mut browser, launch::PAGE_ID, "about:blank");
        browser.close_and_expect_shutdown();
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn document_no_content_and_attachment_publish_one_aborted_network_terminal() {
    for (response, download, publishes_head) in [
        (b"HTTP/1.1 204 No Content\r\n\r\n".as_slice(), false, true),
        (b"HTTP/1.1 205 Reset Content\r\nContent-Length: 0\r\n\r\n".as_slice(), false, true),
        (b"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=sample.bin\r\nContent-Length: 0\r\n\r\n".as_slice(), true, true),
        (b"HTTP/1.1 304 Not Modified\r\n\r\n".as_slice(), false, false),
    ] {
        let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::Respond {
            response: response.to_vec(), closing: Closing::CloseNotify,
        })));
        let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
            .expect("the navigation service starts");
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":24,"method":"Network.enable"}"#);
        assert_eq!(page.read_text(), r#"{"id":24,"result":{}}"#);
        page.send_text(br#"{"id":25,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
        let event_count = if publishes_head { 3 } else { 2 };
        let messages: Vec<_> = (0..=event_count).map(|_| page.read_text()).collect();
        let network: Vec<_> = messages.iter().filter(|message| message.contains("\"method\":\"Network.")).collect();
        assert_eq!(network.len(), event_count, "{messages:?}");
        assert!(network[0].contains("Network.requestWillBeSent"), "{messages:?}");
        if publishes_head { assert!(network[1].contains("Network.responseReceived"), "{messages:?}"); }
        let terminal = network.last().unwrap();
        assert!(terminal.contains("Network.loadingFailed") && terminal.contains("\"errorText\":\"net::ERR_ABORTED\"")
            && terminal.contains("\"canceled\":true"), "{messages:?}");
        assert_same_request(&network);
        assert!(messages.iter().any(|message| message.contains("\"id\":25") && message.contains(&format!("\"isDownload\":{download}"))));
        assert!(completion(&service).outcome.is_ok(), "the underlying transport still returns its response");
        page.assert_idle();
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn a_stalled_attachment_fails_the_document_before_its_body_completes() {
    for prefix in [b"".as_slice(), b"cut"] {
        let (head_sent, head) = smol::channel::bounded(1);
        let (observed, closed) = smol::channel::bounded(1);
        let (release, released) = std::sync::mpsc::sync_channel(1);
        let mut partial = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Disposition: attachment\r\nContent-Length: 6\r\n\r\n".to_vec();
        partial.extend_from_slice(prefix);
        let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::StallBody {
            partial, request_seen: head_sent, release: released, observed,
        })));
        let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
            .expect("the navigation service starts");
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":24,"method":"Network.enable"}"#);
        assert_eq!(page.read_text(), r#"{"id":24,"result":{}}"#);
        page.send_text(br#"{"id":25,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
        assert!(wait_signal(&head), "the origin sent the response head");
        let messages: Vec<_> = (0..4).map(|_| page.read_text()).collect();
        let network: Vec<_> = messages.iter().filter(|message| message.contains("\"method\":\"Network.")).collect();
        assert_eq!(network.len(), 3, "{messages:?}");
        assert!(network[0].contains("Network.requestWillBeSent"));
        assert!(network[1].contains("Network.responseReceived"));
        assert!(network[2].contains("Network.loadingFailed") && network[2].contains("\"canceled\":true"), "{messages:?}");
        assert_same_request(&network);
        let outcome = completion(&service).outcome.expect_err("the refused response was canceled before body completion");
        assert_eq!(outcome.net_error(), Some(http1::net_error::NetError::ConnectionAborted.code() as i32));
        release.send(()).expect("the origin waits for body release");
        assert!(wait_signal(&closed), "the origin observed the closed connection");
        assert!(relay.observations().peer_closed.load(std::sync::atomic::Ordering::SeqCst));
        page.assert_idle();
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
        assert!(network[1].contains("\"certificateTransparencyCompliance\":\"not-compliant\""), "{}", network[1]);
    }
}

#[test]
fn bounded_refused_attachment_closes_a_continuously_writing_origin() {
    const BODY_LIMIT: usize = 4 * 1024 * 1024;
    const OFFERED: usize = 4 * BODY_LIMIT;
    for process in [false, true] {
        let (completed, closed) = smol::channel::bounded(1);
        let mut relay = spawn_relay(RelayMode::HttpOrigin { completed, run: |stream| {
            let request = read_origin_request(stream);
            assert!(request.starts_with("get /attachment "));
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Disposition: attachment\r\nContent-Type: application/zip\r\nContent-Length: {OFFERED}\r\n\r\n").unwrap();
            let block = [b'x'; 64 * 1024];
            let mut sent = 0;
            while sent < OFFERED {
                match stream.write(&block[..block.len().min(OFFERED - sent)]) {
                    Ok(count) => { assert_ne!(count, 0); sent += count; }
                    Err(error) if matches!(error.kind(), std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset) => break,
                    Err(error) => panic!("unexpected origin write error: {error}"),
                }
            }
            assert_eq!(stream.read(&mut [0]).unwrap(), 0, "the origin observes the peer close");
            assert!(sent < OFFERED, "the origin sent the entire response");
        } });
        let service = start_body_limit_service(&relay, process, None);
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":1,"method":"Page.navigate","params":{"url":"http://forms.test/attachment"}}"#);
        assert!(page.read_text().contains(r#""isDownload":true"#));
        let outcome = completion(&service).outcome.expect_err("the refused body is abandoned");
        assert_eq!(outcome.net_error(), Some(http1::net_error::NetError::ConnectionAborted.code() as i32));
        assert!(wait_signal(&closed), "the streaming origin observed abandonment");
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn bounded_cache_repair_abandons_an_overlong_tail_and_retries() {
    for process in [false, true] {
        let (completed, requests) = smol::channel::bounded(4);
        let origin = |run| RelayMode::HttpOrigin { completed: completed.clone(), run };
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![origin(|initial| {
            let request = read_origin_request(initial);
            assert!(!request.contains("\r\nrange:"));
            initial.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 6\r\nAccept-Ranges: bytes\r\nETag: \"one\"\r\nCache-Control: max-age=3600\r\nConnection: close\r\n\r\nabc").unwrap();
        }), origin(|stream| {
            let probe = read_origin_request(stream);
            assert!(probe.contains("\r\nrange: bytes=3-3\r\n"), "{probe}");
            stream.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 3-3/6\r\nContent-Length: 1\r\nETag: \"one\"\r\nConnection: close\r\n\r\nd").unwrap();
        }), origin(|stream| {
            let tail = read_origin_request(stream);
            assert!(tail.contains("\r\nrange: bytes=3-5\r\n"), "{tail}");
            stream.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 65536\r\nETag: \"one\"\r\nConnection: close\r\n\r\ndefextra").unwrap();
            assert_eq!(stream.read(&mut [0]).unwrap(), 0, "the overlong tail is abandoned before EOF");
        }), origin(|stream| {
            let retry = read_origin_request(stream);
            assert!(!retry.contains("\r\nrange:"), "{retry}");
            stream.write_all(PAGE).unwrap();
        })]));
        let profile = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
            .join(format!("repair-tail-{}-{process}", std::process::id()));
        std::fs::create_dir(&profile).unwrap();
        let service = start_body_limit_service(&relay, process, Some(profile.clone()));
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        for id in [1, 2] {
            page.send_text(format!(r#"{{"id":{id},"method":"Page.navigate","params":{{"url":"http://forms.test/document"}}}}"#).as_bytes());
            assert!(page.read_text().contains(&format!(r#""id":{id}"#)));
            let outcome = completion(&service).outcome;
            if id == 1 {
                let error = outcome.expect_err("the first load leaves a truncated cache entry");
                assert_eq!(error.net_error(), Some(http1::net_error::NetError::ContentLengthMismatch.code() as i32));
            } else {
                assert_eq!(outcome.unwrap().body, b"<!doctype html>ok!!!");
            }
        }
        for _ in 0..4 { assert!(wait_signal(&requests), "the origin completed the expected request"); }
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
        std::fs::remove_dir_all(profile).unwrap();
    }
}

fn read_origin_request(stream: &TcpStream) -> String {
    let mut reader = BufReader::new(stream);
    let mut request = String::new();
    while !request.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut request).unwrap(), 0);
    }
    request.to_ascii_lowercase()
}

fn start_body_limit_service(relay: &asm_headless_fetch::test_support::Relay, process: bool,
    profile: Option<std::path::PathBuf>) -> NavigationService {
    let address = SocketAddr::from(([127, 0, 0, 1], 0));
    if process {
        let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
        command.arg("--network-role").arg(relay.address().to_string()).arg("--bootstrap-anchor");
        let role = NetworkRole::spawn_with_trust_anchor(command, ROOT).unwrap();
        if let Some(directory) = profile {
            let profile = NavigationProfile { directory, disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
            NavigationService::start_with_profile_and_network_role(address, profile, role).unwrap()
        } else {
            NavigationService::start_with_network_role(address, role).unwrap()
        }
    } else if let Some(profile) = profile {
        NavigationService::start_with_profile(address, relay.address(), Arc::clone(relay.counter()), fixture_tls, profile).unwrap()
    } else {
        NavigationService::start(address, relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap()
    }
}

#[test]
fn a_plain_http_no_content_navigation_publishes_an_aborted_terminal() {
    let mut relay = spawn_relay(RelayMode::Capture { response: b"HTTP/1.1 204 No Content\r\n\r\n".to_vec() });
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":24,"method":"Network.enable"}"#);
    assert_eq!(page.read_text(), r#"{"id":24,"result":{}}"#);
    page.send_text(br#"{"id":25,"method":"Page.navigate","params":{"url":"http://forms.test/workload"}}"#);
    let messages: Vec<_> = (0..4).map(|_| page.read_text()).collect();
    let network: Vec<_> = messages.iter().filter(|message| message.contains("\"method\":\"Network.")).collect();
    assert_eq!(network.len(), 3, "{messages:?}");
    assert!(network[1].contains("Network.responseReceived"));
    assert!(network[2].contains("Network.loadingFailed") && network[2].contains("\"errorText\":\"net::ERR_ABORTED\"")
        && network[2].contains("\"canceled\":true"), "{messages:?}");
    assert_same_request(&network);
    assert_eq!(completion(&service).outcome.expect("the response completes").status, 204);
    page.assert_idle();
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn enabling_network_after_an_aborted_document_does_not_publish_a_late_finish() {
    let (head_sent, head) = smol::channel::bounded(1);
    let (observed, closed) = smol::channel::bounded(1);
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::StallBody {
        partial: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Disposition: attachment\r\nContent-Length: 6\r\n\r\n".to_vec(),
        request_seen: head_sent, release: released, observed,
    })));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":25,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    assert!(wait_signal(&head), "the origin sent the response head");
    assert!(page.read_text().contains("\"isDownload\":true"));
    page.send_text(br#"{"id":24,"method":"Network.enable"}"#);
    assert_eq!(page.read_text(), r#"{"id":24,"result":{}}"#);
    let outcome = completion(&service).outcome.expect_err("the refused response was canceled before body completion");
    assert_eq!(outcome.net_error(), Some(http1::net_error::NetError::ConnectionAborted.code() as i32));
    release.send(()).expect("the origin waits for body release");
    assert!(wait_signal(&closed), "the origin observed the closed connection");
    assert!(relay.observations().peer_closed.load(std::sync::atomic::Ordering::SeqCst));
    page.assert_idle();
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn final_html_documents_commit_the_target_url() {
    for status in [300, 302, 404, 500] {
        let body = vec![b'x'; 600];
        let mut response = format!("HTTP/1.1 {status} Error\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
        response.extend_from_slice(&body);
        let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::Respond { response, closing: Closing::CloseNotify })));
        let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
            .expect("the navigation service starts");
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
        page.send_text(br#"{"id":26,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
        let reply = page.read_text();
        assert!(reply.contains("\"isDownload\":false") && !reply.contains("errorText"), "{reply}");
        assert_discovered_url(&service, &mut browser, launch::PAGE_ID, WITNESS_URL);
        assert_eq!(completion(&service).outcome.expect("the error document completes").status, status);
        browser.close_and_expect_shutdown();
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn a_refused_h2_attachment_reports_the_same_body_error_as_http1() {
    // A HEADERS frame with :status 200, attachment disposition, and a declared MIME type.
    let mut frames = vec![0, 0, 32, 1, 4, 0, 0, 0, 1, 0x88, 0x0f, 10, 10];
    frames.extend_from_slice(b"attachment");
    frames.extend_from_slice(b"\x0f\x10\x0fapplication/zip");
    let mut origin = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":27,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let reply = page.read_text();
    assert!(reply.contains("\"errorText\":\"net::ERR_ABORTED\"") && reply.contains("\"isDownload\":true"), "{reply}");
    let outcome = completion(&service).outcome.expect_err("the stalled attachment body is abandoned");
    assert_eq!(outcome.net_error(), Some(http1::net_error::NetError::ConnectionAborted.code() as i32));
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
    assert_eq!(*relay.observations().h2.reset.lock().unwrap(), Some((1, 8)));
}

#[test]
fn an_h2_attachment_does_not_commit_the_target_url() {
    let mut frames = vec![0, 0, 14, 1, 4, 0, 0, 0, 1, 0x88, 0x0f, 10, 10];
    frames.extend_from_slice(b"attachment");
    frames.extend_from_slice(&[0, 0, 0, 0, 1, 0, 0, 0, 1]);
    let mut origin = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
    page.send_text(br#"{"id":24,"method":"Network.enable"}"#);
    assert_eq!(page.read_text(), r#"{"id":24,"result":{}}"#);
    page.send_text(br#"{"id":27,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let messages: Vec<_> = (0..4).map(|_| page.read_text()).collect();
    let network: Vec<_> = messages.iter().filter(|message| message.contains("\"method\":\"Network.")).collect();
    assert_eq!(network.len(), 3, "{messages:?}");
    assert!(network[0].contains("Network.requestWillBeSent"));
    assert!(network[1].contains("Network.responseReceived") && network[1].contains("\"protocol\":\"h2\""));
    assert!(network[2].contains("Network.loadingFailed") && network[2].contains("\"canceled\":true"));
    assert_same_request(&network);
    let reply = messages.iter().find(|message| message.contains("\"id\":27")).expect("the navigation reply");
    assert!(reply.contains("\"errorText\":\"net::ERR_ABORTED\"") && reply.contains("\"isDownload\":true"), "{reply}");
    assert_discovered_url(&service, &mut browser, launch::PAGE_ID, "about:blank");
    assert!(completion(&service).outcome.is_ok());
    page.assert_idle();
    browser.close_and_expect_shutdown();
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn page_navigate_replies_at_the_response_head_and_keeps_reading_the_body() {
    for truncated in [false, true] {
        let (head_sent, head) = smol::channel::bounded(1);
        let (release, released) = std::sync::mpsc::sync_channel(1);
        let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::DeferredBody {
            partial: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 6\r\n\r\n".to_vec(),
            rest: if truncated { b"cut".to_vec() } else { b"actual".to_vec() },
            head_sent, release: released,
        })));
        let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
            .expect("the navigation service starts");
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
        page.send_text(br#"{"id":19,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
        let sent = smol::block_on(smol::future::or(async { head.recv().await.is_ok() }, async {
            smol::Timer::after(Duration::from_secs(5)).await;
            false
        }));
        assert!(sent, "the origin sent the response head");
        let reply = page.read_text();
        assert!(reply.starts_with(&format!(r#"{{"id":19,"result":{{"frameId":"{}","loaderId":""#, launch::PAGE_ID)), "{reply}");
        assert!(reply.ends_with(r#"","isDownload":false}}"#), "{reply}");
        assert!(service.take_completion(launch::PAGE_ID).is_none(), "the deferred body has not completed");
        assert_discovered_url(&service, &mut browser, launch::PAGE_ID, WITNESS_URL);
        release.send(()).expect("the origin waits for body release");
        let completion = completion(&service);
        if truncated {
            assert!(matches!(completion.outcome, Err(FetchError::Http1(_))), "the later body failure is retained");
        } else {
            let response = completion.outcome.expect("the deferred response completes");
            assert_eq!(response.status, 200);
            assert_eq!(response.body, b"actual");
        }
        page.assert_idle();
        browser.close_and_expect_shutdown();
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
        assert_eq!(relay.counter().active(), 0);
    }
}

#[test]
fn page_navigate_keeps_the_response_after_an_h2_post_header_reset() {
    let row = include_str!("../data/cdp/browser-h2-body-errors.txt").lines()
        .find(|line| line.starts_with("reset-cancel|")).expect("the captured reset response");
    let wire = row.split('|').nth(4).expect("the captured response frames");
    let frames = wire.as_bytes().chunks(2).map(|pair| {
        u8::from_str_radix(std::str::from_utf8(pair).expect("ASCII hex"), 16).expect("a frame byte")
    }).collect();
    let mut origin = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
    page.send_text(br#"{"id":20,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let reply = page.read_text();
    let completion = completion(&service);
    assert_eq!(reply, format!(r#"{{"id":20,"result":{{"frameId":"{}","loaderId":"{}","isDownload":false}}}}"#, launch::PAGE_ID, completion.loader_id));
    let error = completion.outcome.expect_err("the response body was reset");
    assert_eq!(error.net_error(), Some(-337));
    assert_discovered_url(&service, &mut browser, launch::PAGE_ID, WITNESS_URL);
    browser.close_and_expect_shutdown();
    page.assert_idle();
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn dropping_navigation_service_cancels_a_stalled_request() {
    let (request_sent, request) = smol::channel::bounded(1);
    let (closed_sent, closed) = smol::channel::bounded(1);
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::StallResponse {
        request_seen: request_sent, observed: closed_sent,
    })));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":21,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let arrived = smol::block_on(smol::future::or(async { request.recv().await.is_ok() }, async {
        smol::Timer::after(Duration::from_secs(5)).await;
        false
    }));
    assert!(arrived, "the origin saw the request");
    drop(service);
    let observed = smol::block_on(smol::future::or(async { closed.recv().await.is_ok() }, async {
        smol::Timer::after(Duration::from_secs(5)).await;
        false
    }));
    relay.stop_and_join();
    assert!(observed && relay.observations().peer_closed.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn successive_navigations_use_distinct_loaders_and_current_responses() {
    let first = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let second = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 201 Created\r\nContent-Length: 6\r\n\r\nsecond".to_vec(), closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![first, second]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":22,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let first_reply = page.read_text();
    let first = completion(&service);
    assert!(first_reply.contains(&first.loader_id));
    assert_eq!(first.outcome.expect("the first response completes").status, 200);
    page.send_text(br#"{"id":23,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let second_reply = page.read_text();
    let second = completion(&service);
    assert!(second_reply.contains(&second.loader_id));
    assert_ne!(first.loader_id, second.loader_id);
    assert_eq!(second.outcome.expect("the second response completes").status, 201);
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn completed_documents_are_retained_for_each_live_target() {
    let first = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let second = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![first, second]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
    let other = create_page(&mut browser);
    let mut first_page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    let mut second_page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{other}"));
    for page in [&mut first_page, &mut second_page] {
        page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
        assert!(page.read_text().contains(r#""result":{}"#));
        page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
        let mut reply = false;
        let mut finished = false;
        while !reply || !finished {
            let message = page.read_text();
            reply |= message.contains(r#""id":2,"result""#);
            finished |= message.contains(r#""method":"Network.loadingFinished""#);
        }
    }
    let second = completion_for(&service, &other);
    assert_eq!(second.outcome.expect("the second document completes").body, b"<!doctype html>ok!!!");
    let first = completion_for(&service, launch::PAGE_ID);
    assert_eq!(first.outcome.expect("the first document remains available").body, b"<!doctype html>ok!!!");
    first_page.close_and_expect_shutdown();
    second_page.close_and_expect_shutdown();
    browser.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn discovery_reports_committed_document_url() {
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify })));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
    browser.send_text(br#"{"id":1,"method":"Target.setDiscoverTargets","params":{"discover":true}}"#);
    for _ in 0..3 { assert!(browser.read_text().contains(r#""method":"Target.targetCreated""#)); }
    assert!(browser.read_text().contains(r#""id":1,"result""#));
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    assert!(page.read_text().contains(r#""id":2,"result""#));
    let event = browser.read_text();
    assert!(event.contains(r#""method":"Target.targetInfoChanged""#) && event.contains(r#""url":"https://verified.https.test/witness""#), "{event}");
    assert_eq!(completion(&service).outcome.unwrap().status, 200);
    page.close_and_expect_shutdown();
    browser.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn compressed_document_terminal_uses_wire_bytes_and_reports_decoder_errors() {
    for (body, succeeds) in [(GZIP_DOCUMENT, true), (b"not gzip".as_slice(), false)] {
        let mut wire = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
        wire.extend_from_slice(body);
        let wire_len = wire.len();
        let mut relay = spawn_relay(RelayMode::Capture { response: wire });
        let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
        assert!(page.read_text().contains(r#""result":{}"#));
        page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"http://forms.test/compressed"}}"#);
        let mut reply = false;
        let mut terminal = None;
        while !reply || terminal.is_none() {
            let message = page.read_text();
            reply |= message.contains(r#""id":2,"result""#);
            if message.contains("Network.loadingFinished") || message.contains("Network.loadingFailed") { terminal = Some(message); }
        }
        let terminal = terminal.unwrap();
        let result = completion(&service).outcome;
        if succeeds {
            assert_eq!(result.unwrap().body, b"<!doctype html><title>decoded</title><p>body marker</p>");
            assert!(terminal.contains("Network.loadingFinished") && terminal.contains(&format!("\"encodedDataLength\":{wire_len}")), "{terminal}");
        } else {
            assert_eq!(result.unwrap_err().net_error(), Some(-330));
            assert!(terminal.contains("Network.loadingFailed") && terminal.contains("net::ERR_CONTENT_DECODING_FAILED"), "{terminal}");
        }
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn response_bodies_belong_to_the_network_session_that_observed_the_document() {
    let bytes = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=windows-1252\r\nContent-Length: 6\r\nConnection: close\r\n\r\ncaf\xe9 \x80";
    let origin = HttpsOrigin::new(OriginScript::Respond { response: bytes.to_vec(), closing: Closing::CloseNotify });
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let address = service.endpoint().local_addr();
    let path = format!("/devtools/page/{}", launch::PAGE_ID);
    let mut page = Client::open(address, &path);
    let mut limited = Client::open(address, &path);
    page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
    assert_eq!(page.read_text(), r#"{"id":1,"result":{}}"#);
    limited.send_text(br#"{"id":1,"method":"Network.enable","params":{"maxResourceBufferSize":3}}"#);
    assert_eq!(limited.read_text(), r#"{"id":1,"result":{}}"#);
    page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let mut reply_seen = false;
    let loader = loop {
        let message = page.read_text();
        reply_seen |= message.contains(r#""id":2,"result""#);
        if message.contains("Network.loadingFinished") {
            break message.split_once(r#""requestId":""#).unwrap().1.split_once('"').unwrap().0.to_owned();
        }
    };
    if !reply_seen { assert!(page.read_text().contains(r#""id":2,"result""#)); }
    let get = format!(r#"{{"id":3,"method":"Network.getResponseBody","params":{{"requestId":"{loader}"}}}}"#);
    page.send_text(get.as_bytes());
    assert_eq!(page.read_text(), r#"{"id":3,"result":{"body":"caf\u00e9 \u20ac","base64Encoded":false}}"#);
    page.send_text(br#"{"id":4,"method":"Network.enable","params":{"maxTotalBufferSize":3}}"#);
    assert_eq!(page.read_text(), r#"{"id":4,"result":{}}"#);
    page.send_text(get.as_bytes());
    assert!(page.read_text().contains("Request content was evicted from inspector cache"));
    while !limited.read_text().contains("Network.loadingFinished") {}
    limited.send_text(get.as_bytes());
    assert!(limited.read_text().contains("Request content was evicted from inspector cache"));
    let mut late = Client::open(address, &path);
    late.send_text(br#"{"id":4,"method":"Network.enable"}"#);
    late.read_text();
    late.send_text(get.as_bytes());
    assert!(late.read_text().contains("No resource with given identifier found"));
    page.send_text(br#"{"id":5,"method":"Network.disable"}"#);
    page.read_text();
    page.send_text(get.as_bytes());
    assert!(page.read_text().contains("No resource with given identifier found"));
    page.close_and_expect_shutdown();
    late.close_and_expect_shutdown();
    limited.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn page_subscriptions_observe_one_navigation_start_across_redirects() {
    let redirect = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        closing: Closing::CloseNotify,
    });
    let ok = || HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![redirect, ok(), ok()]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let address = service.endpoint().local_addr();
    let frame = launch::PAGE_ID;
    let mut page = Client::open(address, &format!("/devtools/page/{frame}"));
    let mut observer = Client::open(address, &format!("/devtools/page/{frame}"));
    observer.send_text(br#"{"id":1,"method":"Page.enable"}"#);
    assert_eq!(observer.read_text(), r#"{"id":1,"result":{}}"#);
    page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
    assert_eq!(page.read_text(), r#"{"id":1,"result":{}}"#);
    page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/start"}}"#);
    let request = page.read_text();
    assert!(request.contains("Network.requestWillBeSent"));
    let loader = request.split_once(r#""loaderId":""#).unwrap().1.split_once('"').unwrap().0;
    assert_eq!(observer.read_text(), format!(r#"{{"method":"Page.frameStartedNavigating","params":{{"frameId":"{frame}","url":"https://verified.https.test/start","loaderId":"{loader}","navigationType":"differentDocument"}}}}"#));
    assert_eq!(observer.read_text(), format!(r#"{{"method":"Page.frameStartedLoading","params":{{"frameId":"{frame}"}}}}"#));
    assert_eq!(completion(&service).outcome.unwrap().status, 200);
    observer.send_text(br#"{"id":3,"method":"Page.disable"}"#);
    assert_eq!(observer.read_text(), r#"{"id":3,"result":{}}"#);
    page.send_text(br#"{"id":4,"method":"Network.disable"}"#);
    loop {
        let message = page.read_text();
        if message.contains(r#""id":4,"#) { break; }
        assert!(!message.contains(r#""method":"Page."#));
    }
    let mut lifecycle = Client::open(address, &format!("/devtools/page/{frame}"));
    let subscribe = br#"{"id":7,"method":"Page.setLifecycleEventsEnabled","params":{"enabled":true}}"#;
    lifecycle.send_text(subscribe);
    let snapshot = lifecycle.read_text();
    assert!(snapshot.contains("Page.lifecycleEvent") && snapshot.contains(r#""name":"commit""#) && snapshot.contains(loader), "{snapshot}");
    assert_eq!(lifecycle.read_text(), r#"{"id":7,"result":{}}"#);
    lifecycle.send_text(subscribe);
    assert_eq!(lifecycle.read_text(), snapshot);
    assert_eq!(lifecycle.read_text(), r#"{"id":7,"result":{}}"#);
    lifecycle.send_text(br#"{"id":8,"method":"Page.enable"}"#);
    assert_eq!(lifecycle.read_text(), r#"{"id":8,"result":{}}"#);
    page.send_text(br#"{"id":5,"method":"Page.navigate","params":{"url":"https://verified.https.test/again"}}"#);
    assert!(page.read_text().contains(r#""id":5,"result""#));
    assert_eq!(completion(&service).outcome.unwrap().status, 200);
    assert!(lifecycle.read_text().contains("Page.frameStartedNavigating"));
    assert!(lifecycle.read_text().contains("Page.frameStartedLoading"));
    let init = lifecycle.read_text();
    assert!(init.contains(r#""name":"init""#) && init.contains(frame) && !init.contains(loader), "{init}");
    lifecycle.close_and_expect_shutdown();
    observer.send_text(br#"{"id":6,"method":"Target.getTargetInfo"}"#);
    assert!(observer.read_text().contains(r#""id":6,"result""#));
    page.close_and_expect_shutdown();
    observer.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn navigation_follows_redirects_and_reports_one_document() {
    let origins = [
        b"HTTP/1.1 302 Found\r\nLocation: /second\r\nContent-Length: 999\r\nConnection: close\r\n\r\n".as_slice(),
        b"HTTP/1.1 307 Temporary Redirect\r\nLocation: https://verified.https.test:444/final\r\nContent-Length: 999\r\nConnection: close\r\n\r\n".as_slice(),
        PAGE,
    ].into_iter().map(|response| HttpsOrigin::new(OriginScript::Respond { response: response.to_vec(), closing: Closing::CloseNotify })).collect();
    let mut relay = spawn_relay(RelayMode::HttpsSequence(origins));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
    assert!(page.read_text().contains(r#""result":{}"#));
    page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/start"}}"#);
    let mut messages = Vec::new();
    while !messages.iter().any(|message: &String| message.contains(r#""method":"Network.loadingFinished""#)) {
        messages.push(page.read_text());
    }
    let requests: Vec<_> = messages.iter().filter(|message| message.contains(r#""method":"Network.requestWillBeSent""#)).collect();
    assert_eq!(requests.len(), 3, "{messages:?}");
    let request_id = |message: &str| message.split_once(r#""requestId":""#).unwrap().1.split_once('"').unwrap().0.to_owned();
    let loader = request_id(requests[0]);
    assert!(requests.iter().all(|message| request_id(message) == loader && message.contains(&format!(r#""loaderId":"{loader}""#)) && message.contains(&format!(r#""frameId":"{}""#, launch::PAGE_ID))));
    assert!(requests[1].contains(r#""redirectResponse":{"url":"https://verified.https.test/start","status":302"#));
    assert!(requests[2].contains(r#""redirectResponse":{"url":"https://verified.https.test/second","status":307"#));
    assert_eq!(messages.iter().filter(|message| message.contains(r#""method":"Network.responseReceived""#)).count(), 1);
    let done = completion(&service);
    assert_eq!(done.outcome.unwrap().body, b"<!doctype html>ok!!!");
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn navigation_follows_an_h2_redirect_to_http1() {
    let mut frames = vec![0, 0, 14, 1, 4, 0, 0, 0, 1, 0x08, 3, b'3', b'0', b'2', 0x0f, 31, 6];
    frames.extend_from_slice(b"/final");
    let goaway_after_stream_one = [0, 0, 8, 7, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    frames.extend_from_slice(&goaway_after_stream_one);
    let mut first = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
    first.alpn = vec![b"h2".to_vec()];
    let second = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![first, second]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
    page.read_text();
    page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/start"}}"#);
    let mut messages = Vec::new();
    while !messages.iter().any(|message: &String| message.contains(r#""method":"Network.loadingFinished""#)) { messages.push(page.read_text()); }
    assert!(messages.iter().any(|message| message.contains(r#""redirectResponse":{"url":"https://verified.https.test/start","status":302"#) && message.contains(r#""protocol":"h2""#)), "{messages:?}");
    assert!(messages.iter().any(|message| message.contains(r#""method":"Network.responseReceived""#) && message.contains(r#""protocol":"http/1.1""#)), "{messages:?}");
    assert_eq!(completion(&service).outcome.unwrap().body, b"<!doctype html>ok!!!");
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn redirect_does_not_wait_for_the_previous_body() {
    let (sent, head) = smol::channel::bounded(1);
    let (closed_sent, closed) = smol::channel::bounded(1);
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let first = HttpsOrigin::new(OriginScript::StallBody {
        partial: b"HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 64\r\n\r\npartial".to_vec(),
        request_seen: sent, release: released, observed: closed_sent,
    });
    let second = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![first, second]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":1,"method":"Page.navigate","params":{"url":"https://verified.https.test/start"}}"#);
    assert!(wait_signal(&head));
    assert!(page.read_text().contains(r#""id":1,"result""#));
    assert_eq!(completion(&service).outcome.unwrap().body, b"<!doctype html>ok!!!");
    release.send(()).unwrap();
    assert!(wait_signal(&closed));
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn replacement_cancels_a_redirected_request() {
    let (sent, request) = smol::channel::bounded(1);
    let (closed_sent, closed) = smol::channel::bounded(1);
    let first = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 302 Found\r\nLocation: /second\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(), closing: Closing::CloseNotify,
    });
    let second = HttpsOrigin::new(OriginScript::StallResponse { request_seen: sent, observed: closed_sent });
    let third = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![first, second, third]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":1,"method":"Page.navigate","params":{"url":"https://verified.https.test/start"}}"#);
    assert!(wait_signal(&request));
    page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/final"}}"#);
    assert!(page.read_text().contains("ERR_ABORTED"));
    let reply = page.read_text();
    assert!(reply.contains(r#""id":2,"result""#));
    assert!(wait_signal(&closed));
    assert_eq!(completion_for_loader(&service, &reply).outcome.unwrap().body, b"<!doctype html>ok!!!");
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn navigation_rejects_invalid_unsafe_and_excess_redirects() {
    for (location, count, error) in [("http://[", 1, "ERR_INVALID_REDIRECT"), ("file:///document", 1, "ERR_UNSAFE_REDIRECT"), ("/again", 20, "ERR_TOO_MANY_REDIRECTS")] {
        let response = format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 999\r\nConnection: close\r\n\r\n");
        let origins = (0..count).map(|_| HttpsOrigin::new(OriginScript::Respond { response: response.as_bytes().to_vec(), closing: Closing::CloseNotify })).collect();
        let mut relay = spawn_relay(RelayMode::HttpsSequence(origins));
        let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
        page.read_text();
        page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/start"}}"#);
        let mut messages = Vec::new();
        while !messages.iter().any(|message: &String| message.contains(r#""id":2,"result""#)) { messages.push(page.read_text()); }
        assert_eq!(messages.iter().filter(|message| message.contains(r#""method":"Network.requestWillBeSent""#)).count(), count, "{messages:?}");
        assert!(messages.iter().any(|message| message.contains(error) && message.contains(r#""canceled":false"#)), "{messages:?}");
        assert!(messages.iter().any(|message| message.contains(error) && message.contains(r#""id":2"#)), "{messages:?}");
        assert!(!messages.iter().any(|message| message.contains(r#""method":"Network.responseReceived""#)));
        assert!(completion(&service).outcome.is_err());
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn a_stalled_page_does_not_block_a_different_page_and_closed_targets_cancel() {
    let (sent, head) = smol::channel::bounded(1);
    let (closed_sent, closed) = smol::channel::bounded(1);
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let first = HttpsOrigin::new(OriginScript::StallBody {
        partial: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 64\r\n\r\npartial".to_vec(),
        request_seen: sent, release: released, observed: closed_sent,
    });
    let second = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![first, second]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
    let other = create_page(&mut browser);
    let mut first_page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    let mut second_page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{other}"));
    first_page.send_text(br#"{"id":1,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    assert!(wait_signal(&head), "the first page received a partial response");
    let first_reply = first_page.read_text();
    assert!(first_reply.contains("\"isDownload\":false"));
    second_page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let second_reply = second_page.read_text();
    assert!(second_reply.contains(&format!("\"frameId\":\"{other}\"")));
    let done = completion_for(&service, &other);
    assert_eq!(done.outcome.expect("the second page completes").status, 200);
    close_target(&mut browser, launch::PAGE_ID);
    release.send(()).expect("the first origin waits for release");
    assert!(wait_signal(&closed), "closing the first target closed its tunnel");
    assert!(relay.observations().peer_closed.load(std::sync::atomic::Ordering::SeqCst));
    second_page.close_and_expect_shutdown();
    browser.close_and_expect_shutdown();
    drop(first_page);
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn a_new_navigation_cancels_the_previous_request_for_the_same_frame() {
    let (sent, request) = smol::channel::bounded(1);
    let (closed_sent, closed) = smol::channel::bounded(1);
    let first = HttpsOrigin::new(OriginScript::StallResponse { request_seen: sent, observed: closed_sent });
    let second = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![first, second]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":31,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    assert!(wait_signal(&request), "the first request reached the origin");
    page.send_text(br#"{"id":32,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let first = page.read_text();
    let second = page.read_text();
    assert!(first.starts_with(&format!(r#"{{"id":31,"result":{{"frameId":"{}","loaderId":""#, launch::PAGE_ID)), "{first}");
    assert!(first.contains(r#""errorText":"net::ERR_ABORTED""#), "{first}");
    assert!(first.ends_with(r#""errorText":"net::ERR_ABORTED","isDownload":false}}"#), "{first}");
    assert!(second.starts_with(&format!(r#"{{"id":32,"result":{{"frameId":"{}","loaderId":""#, launch::PAGE_ID)), "{second}");
    assert!(!second.contains("errorText"));
    let first_loader = first.split_once("\"loaderId\":\"").and_then(|(_, rest)| rest.split_once('"')).expect("the first loader").0;
    let second_loader = second.split_once("\"loaderId\":\"").and_then(|(_, rest)| rest.split_once('"')).expect("the second loader").0;
    assert!(!first_loader.is_empty() && !second_loader.is_empty() && first_loader != second_loader);
    assert!(wait_signal(&closed), "the replaced request closed its tunnel");
    let done = completion_for_loader(&service, &second);
    assert_eq!(done.outcome.expect("the replacement completes").status, 200);
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn a_new_navigation_cancels_the_previous_body_after_its_reply() {
    let (sent, head) = smol::channel::bounded(1);
    let (closed_sent, closed) = smol::channel::bounded(1);
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let first = HttpsOrigin::new(OriginScript::StallBody {
        partial: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 64\r\n\r\npartial".to_vec(),
        request_seen: sent, release: released, observed: closed_sent,
    });
    let second = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![first, second]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":34,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    assert!(wait_signal(&head), "the first origin sent a partial response");
    let first = page.read_text();
    assert!(first.starts_with(r#"{"id":34,"result":{"frameId":"#), "{first}");
    page.send_text(br#"{"id":35,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let second = page.read_text();
    assert!(second.starts_with(r#"{"id":35,"result":{"frameId":"#), "{second}");
    release.send(()).expect("the first origin waits for release");
    assert!(wait_signal(&closed), "the replaced body closed its tunnel");
    assert_eq!(completion_for_loader(&service, &second).outcome.expect("the replacement completes").status, 200);
    page.assert_idle();
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn detaching_the_debugger_does_not_cancel_the_document() {
    let (sent, request) = smol::channel::bounded(1);
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let mut relay = spawn_relay(RelayMode::Https(HttpsOrigin::new(OriginScript::DeferredResponse {
        response: PAGE.to_vec(), request_seen: sent, release: released,
    })));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":33,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    assert!(wait_signal(&request), "the origin saw the navigation");
    page.close_and_expect_shutdown();
    release.send(()).expect("the origin waits for release");
    let done = completion(&service);
    assert_eq!(done.outcome.expect("the document completes after debugger detachment").body, b"<!doctype html>ok!!!");
    let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
    assert_discovered_url(&service, &mut browser, launch::PAGE_ID, WITNESS_URL);
    browser.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn closing_a_target_discards_its_completed_and_active_navigation() {
    let (sent, request) = smol::channel::bounded(1);
    let (closed_sent, closed) = smol::channel::bounded(1);
    let first = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let second = HttpsOrigin::new(OriginScript::StallResponse { request_seen: sent, observed: closed_sent });
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![first, second]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls)
        .expect("the navigation service starts");
    let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
    let target = create_page(&mut browser);
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{target}"));
    page.send_text(br#"{"id":36,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    let reply = page.read_text();
    assert!(reply.contains("\"isDownload\":false"));
    page.send_text(br#"{"id":37,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    assert!(wait_signal(&request), "the replacement reached the origin after the first request terminated");
    assert!(service.take_completion(&target).is_none(), "a replacement releases the earlier completion");
    close_target(&mut browser, &target);
    assert!(wait_signal(&closed), "closing the target canceled its active navigation");
    assert!(service.take_completion(&target).is_none(), "the closed target has no retained completion");
    browser.close_and_expect_shutdown();
    drop(page);
    drop(service);
    relay.stop_and_join();
    assert_eq!(relay.counter().active(), 0);
}

#[test]
fn cache_disabled_controls_http1_and_h2_document_request_headers() {
    for h2 in [false, true] {
        let origins = (0..4).map(|_| {
            let mut origin = HttpsOrigin::new(if h2 {
                OriginScript::H2Respond { body: b"page".to_vec(), closing: Closing::CloseNotify }
            } else {
                OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify }
            });
            if h2 { origin.alpn = vec![b"h2".to_vec()]; }
            origin
        }).collect();
        let mut relay = spawn_relay(RelayMode::HttpsSequence(origins));
        let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        for (index, bypass) in [false, true, false, true].into_iter().enumerate() {
            page.send_text(format!(r#"{{"id":{},"method":"Network.setCacheDisabled","params":{{"cacheDisabled":{bypass}}}}}"#, index * 2 + 1).as_bytes());
            assert_eq!(page.read_text(), format!(r#"{{"id":{},"result":{{}}}}"#, index * 2 + 1));
            page.send_text(format!(r#"{{"id":{},"method":"Page.navigate","params":{{"url":"https://verified.https.test/{index}"}}}}"#, index * 2 + 2).as_bytes());
            assert!(page.read_text().contains("\"result\""));
            completion(&service).outcome.unwrap();
            if h2 {
                let observations = relay.observations().h2.headers.lock().unwrap();
                let head = observations.as_ref().unwrap();
                let fields = h2::decode_headers(&head.payload, head.flags).unwrap();
                let pragma = fields.iter().find(|(name, _)| name == "pragma").map(|(_, value)| value.as_str());
                let cache = fields.iter().find(|(name, _)| name == "cache-control").map(|(_, value)| value.as_str());
                assert_eq!(pragma, bypass.then_some("no-cache"), "h2 case {index}");
                assert_eq!(cache, bypass.then_some("no-cache"), "h2 case {index}");
                if bypass {
                    let names: Vec<_> = fields.iter().map(|(name, _)| name.as_str()).collect();
                    assert_eq!(names, [":method", ":authority", ":scheme", ":path", "pragma", "cache-control",
                        "sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform", "upgrade-insecure-requests", "user-agent",
                        "accept", "sec-fetch-site", "sec-fetch-mode", "sec-fetch-user", "sec-fetch-dest",
                        "accept-encoding", "accept-language", "priority"]);
                }
            } else {
                let request = relay.observations().request.lock().unwrap().to_ascii_lowercase();
                assert_eq!(request.contains("\r\npragma: no-cache\r\n"), bypass, "h1 case {index}: {request}");
                assert_eq!(request.contains("\r\ncache-control: no-cache\r\n"), bypass, "h1 case {index}: {request}");
            }
        }
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn cache_override_combines_live_sessions_and_clears_on_disable_or_detach() {
    let mut relay = spawn_relay(RelayMode::Capture { response: PAGE.to_vec() });
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let mut browser = Client::open(service.endpoint().local_addr(), &format!("/devtools/browser/{}", launch::BROWSER_ID));
    let other_target = create_page(&mut browser);
    let mut first = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    let mut second = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    let mut other = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{other_target}"));
    let navigate = |page: &mut Client, target: &str, expected: bool| {
        page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"http://cache.test/"}}"#);
        assert!(page.read_text().contains(r#""id":2,"result""#));
        completion_for(&service, target).outcome.unwrap();
        let request = relay.observations().request_bytes.lock().unwrap().to_ascii_lowercase();
        let request = std::str::from_utf8(&request).unwrap();
        assert_eq!(request.contains("\r\npragma: no-cache\r\n"), expected, "{request}");
        assert_eq!(request.contains("\r\ncache-control: no-cache\r\n"), expected, "{request}");
    };
    first.send_text(br#"{"id":1,"method":"Network.setCacheDisabled","params":{"cacheDisabled":true}}"#);
    assert_eq!(first.read_text(), r#"{"id":1,"result":{}}"#);
    second.send_text(br#"{"id":1,"method":"Network.setCacheDisabled","params":{"cacheDisabled":false}}"#);
    assert_eq!(second.read_text(), r#"{"id":1,"result":{}}"#);
    navigate(&mut second, launch::PAGE_ID, true);
    navigate(&mut other, &other_target, false);
    first.send_text(br#"{"id":3,"method":"Network.setCacheDisabled","params":{"cacheDisabled":"false"}}"#);
    assert!(first.read_text().contains(r#""code":-32602"#));
    navigate(&mut second, launch::PAGE_ID, true);
    first.close_and_expect_shutdown();
    navigate(&mut second, launch::PAGE_ID, false);
    second.send_text(br#"{"id":4,"method":"Network.enable"}"#);
    assert_eq!(second.read_text(), r#"{"id":4,"result":{}}"#);
    second.send_text(br#"{"id":5,"method":"Network.setCacheDisabled","params":{"cacheDisabled":true}}"#);
    assert_eq!(second.read_text(), r#"{"id":5,"result":{}}"#);
    second.send_text(br#"{"id":6,"method":"Network.disable"}"#);
    assert_eq!(second.read_text(), r#"{"id":6,"result":{}}"#);
    navigate(&mut second, launch::PAGE_ID, false);
    second.close_and_expect_shutdown();
    other.close_and_expect_shutdown();
    close_target(&mut browser, &other_target);
    browser.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn an_http2_attachment_publishes_the_data_frames_in_the_appliance_share() {
    let origin = h2_download_origin(Some(b"attachment; filename=observation.bin"), [b"part", b" two\x00"]);
    run_https_download_probe("local-h2", origin, "observation.bin", b"part two\x00", |address, relay, downloads| {
        NavigationService::start_with_download_directory(address, relay.address(), Arc::clone(relay.counter()), fixture_tls, downloads).unwrap()
    });
}

#[test]
fn process_backed_downloads_publish_verified_http1_and_http2_responses() {
    let h1 = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=observation.bin\r\nContent-Length: 9\r\nConnection: close\r\n\r\npart two\x00".to_vec(),
        closing: Closing::CloseNotify,
    });
    let h2 = h2_download_origin(Some(b"attachment; filename=observation.bin"), [b"part", b" two\x00"]);
    let sniffed = h2_download_origin(None, [b"%PD", b"F-1.7\n"]);
    for (name, origin, filename, body) in [
        ("process-h1", h1, "observation.bin", b"part two\x00"),
        ("process-h2", h2, "observation.bin", b"part two\x00"),
        ("process-h2-sniff", sniffed, "transfer.pdf", b"%PDF-1.7\n"),
    ] {
        run_https_download_probe(name, origin, filename, body, |address, relay, downloads| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
            command.arg("--network-role").arg(relay.address().to_string());
            let role = NetworkRole::spawn(command).unwrap();
            NavigationService::start_with_network_role_and_download_directory(address, role, downloads).unwrap()
        });
    }
}

fn h2_download_origin(disposition: Option<&[u8]>, body: [&[u8]; 2]) -> HttpsOrigin {
    let mut fields = vec![0x88];
    if let Some(disposition) = disposition {
        fields.extend([0x0f, 10, disposition.len() as u8]);
        fields.extend(disposition);
    }
    let mut frames = vec![0, 0, fields.len() as u8, 1, 4, 0, 0, 0, 1];
    frames.extend(fields);
    for (flags, bytes) in [0, 1].into_iter().zip(body) {
        frames.extend([0, 0, bytes.len() as u8, 0, flags, 0, 0, 0, 1]);
        frames.extend(bytes);
    }
    let mut origin = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
    origin.alpn = vec![b"h2".to_vec()];
    origin
}

fn run_https_download_probe(name: &str, origin: HttpsOrigin, filename: &str, body: &[u8],
    start: impl FnOnce(SocketAddr, &asm_headless_fetch::test_support::Relay, std::path::PathBuf) -> NavigationService) {
    let share = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("https-download-{name}-{}", std::process::id()));
    std::fs::create_dir(&share).unwrap();
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = start(SocketAddr::from(([127, 0, 0, 1], 0)), &relay, share.clone());
    let address = service.endpoint().local_addr();
    let mut browser = Client::open(address, &format!("/devtools/browser/{}", launch::BROWSER_ID));
    browser.send_text(br#"{"id":1,"method":"Browser.setDownloadBehavior","params":{"behavior":"allow","downloadPath":"/home/browser/Downloads","eventsEnabled":true}}"#);
    assert_eq!(browser.read_text(), r#"{"id":1,"result":{}}"#);
    let mut page = Client::open(address, &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/transfer"}}"#);
    assert!(page.read_text().contains(r#""isDownload":true"#));
    assert!(browser.read_text().contains(&format!(r#""suggestedFilename":"{filename}""#)));
    loop {
        let progress = browser.read_text();
        if progress.contains(r#""state":"completed""#) { break; }
        assert!(progress.contains(r#""state":"inProgress""#), "{progress}");
    }
    assert_eq!(std::fs::read(share.join(filename)).unwrap(), body);
    assert_eq!(std::fs::read_dir(&share).unwrap().count(), 1);
    page.close_and_expect_shutdown();
    browser.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
    std::fs::remove_dir_all(share).unwrap();
}

#[test]
fn a_new_browser_reads_persistent_cookies_received_on_h2() {
    let profile = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("document-cookie-profile-{}", std::process::id()));
    std::fs::create_dir(&profile).unwrap();
    let mut block = vec![0x88];
    for value in ["persistent=one; Max-Age=600; Secure; HttpOnly; Path=/", "session=two; Secure; Path=/"] {
        block.extend_from_slice(&[0x0f, 40, value.len() as u8]);
        block.extend_from_slice(value.as_bytes());
    }
    let mut frames = vec![0, 0, block.len() as u8, 1, 5, 0, 0, 0, 1];
    frames.extend(block);
    let mut h2 = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
    h2.alpn = vec![b"h2".to_vec()];
    let h1 = HttpsOrigin::new(OriginScript::Respond { response: PAGE.to_vec(), closing: Closing::CloseNotify });
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![h2, h1]));
    for _ in 0..2 {
        let service = NavigationService::start_with_profile(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls, profile.clone()).unwrap();
        let address = service.endpoint().local_addr();
        let mut page = Client::open(address, &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":1,"method":"Page.navigate","params":{"url":"https://verified.https.test/"}}"#);
        assert!(page.read_text().contains(r#""isDownload":false"#));
        assert_eq!(completion(&service).outcome.unwrap().status, 200);
        page.close_and_expect_shutdown();
        let mut browser = Client::open(address, &format!("/devtools/browser/{}", launch::BROWSER_ID));
        browser.send_text(br#"{"id":2,"method":"Browser.close"}"#);
        assert_eq!(browser.read_text(), r#"{"id":2,"result":{}}"#);
        service.wait_for_shutdown().unwrap();
    }
    assert_eq!(relay.observations().request.lock().unwrap().lines().find(|line| line.starts_with("Cookie:")), Some("Cookie: persistent=one"));
    relay.stop_and_join();
    std::fs::remove_dir_all(profile).unwrap();
}

#[test]
fn document_redirect_applies_each_set_cookie_before_the_next_h2_request() {
    let redirect = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 302 Found\r\nLocation: /app/done\r\nSet-Cookie: first=a; Path=/; Secure; HttpOnly\r\nSet-Cookie: scoped=b; Path=/app; Secure; Partitioned\r\nSet-Cookie: hidden=c; Path=/other\r\nSet-Cookie: invalid=d; Domain=unrelated.test\r\nContent-Length: 100\r\n\r\n".to_vec(),
        closing: Closing::CloseNotify,
    });
    let mut h2 = HttpsOrigin::new(OriginScript::H2Respond { body: b"done".to_vec(), closing: Closing::CloseNotify });
    h2.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![redirect, h2]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    page.send_text(br#"{"id":1,"method":"Page.navigate","params":{"url":"https://verified.https.test/start"}}"#);
    assert!(page.read_text().contains(r#""isDownload":false"#));
    assert_eq!(completion(&service).outcome.unwrap().body, b"done");
    let observed = relay.observations();
    let head = observed.h2.headers.lock().unwrap().clone().unwrap();
    let fields = h2::decode_headers(&head.payload, head.flags).unwrap();
    let cookies: Vec<_> = fields.iter().filter(|(name, _)| name == "cookie").map(|(_, value)| value.as_str()).collect();
    assert_eq!(cookies.join("; "), "scoped=b; first=a");
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn cache_bypass_survives_redirects_and_h2_stream_retries() {
    for retry in [false, true] {
        let mut h2 = HttpsOrigin::new(if retry {
            OriginScript::H2Refuse { count: 2, body: b"page".to_vec() }
        } else {
            OriginScript::H2Respond { body: b"page".to_vec(), closing: Closing::CloseNotify }
        });
        h2.alpn = vec![b"h2".to_vec()];
        let mode = if retry {
            RelayMode::Https(h2)
        } else {
            let redirect = HttpsOrigin::new(OriginScript::Respond {
                response: b"HTTP/1.1 302 Found\r\nLocation: /after\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
                closing: Closing::CloseNotify,
            });
            RelayMode::HttpsSequence(vec![redirect, h2])
        };
        let mut relay = spawn_relay(mode);
        let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":1,"method":"Network.setCacheDisabled","params":{"cacheDisabled":true}}"#);
        assert_eq!(page.read_text(), r#"{"id":1,"result":{}}"#);
        page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/start"}}"#);
        assert!(page.read_text().contains(r#""id":2,"result""#));
        assert_eq!(completion(&service).outcome.unwrap().body, b"page");
        let observed = relay.observations();
        if !retry {
            let initial = observed.request.lock().unwrap().to_ascii_lowercase();
            assert!(initial.starts_with("get /start http/1.1\r\n"));
            assert!(initial.contains("\r\npragma: no-cache\r\n"));
            assert!(initial.contains("\r\ncache-control: no-cache\r\n"));
        } else {
            assert_eq!(*observed.h2.request_streams.lock().unwrap(), [1, 3, 5]);
        }
        let head = observed.h2.headers.lock().unwrap().clone().unwrap();
        let fields = h2::decode_headers(&head.payload, head.flags).unwrap();
        assert!(fields.iter().any(|(name, value)| name == "pragma" && value == "no-cache"));
        assert!(fields.iter().any(|(name, value)| name == "cache-control" && value == "no-cache"));
        assert!(fields.iter().any(|(name, value)| name == ":path" && value == if retry { "/start" } else { "/after" }));
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn browser_close_stops_the_endpoint_and_cancels_an_active_h2_document() {
    let (request_sent, request_seen) = smol::channel::bounded(1);
    let (closed_sent, closed_seen) = smol::channel::bounded(1);
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let mut origin = HttpsOrigin::new(OriginScript::H2Stall {
        body: b"partial".to_vec(), request_seen: request_sent, release: released, observed: closed_sent,
    });
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let address = service.endpoint().local_addr();
    let mut page = Client::open(address, &format!("/devtools/page/{}", launch::PAGE_ID));
    let mut browser = Client::open(address, &format!("/devtools/browser/{}", launch::BROWSER_ID));
    page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    assert!(wait_signal(&request_seen));
    assert!(page.read_text().contains(r#""id":2,"result""#));
    let (finished, observed) = std::sync::mpsc::sync_channel(1);
    let worker = std::thread::spawn(move || finished.send(service.wait_for_shutdown()).unwrap());
    browser.send_text(br#"{"id":1,"method":"Browser.close"}"#);
    assert_eq!(browser.read_text(), r#"{"id":1,"result":{}}"#);
    observed.recv_timeout(Duration::from_secs(5)).expect("the host wait is bounded").unwrap();
    worker.join().unwrap();
    assert!(TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err());
    assert_eq!(relay.counter().active(), 0, "the active H2 tunnel was released");
    release.send(()).unwrap();
    assert!(wait_signal(&closed_seen));
    assert!(relay.observations().peer_closed.load(std::sync::atomic::Ordering::SeqCst));
    relay.stop_and_join();
}

#[test]
fn browser_close_joins_the_service_after_a_completed_h2_navigation() {
    let mut origin = HttpsOrigin::new(OriginScript::H2Idle(b"finished".to_vec()));
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let address = service.endpoint().local_addr();
    let mut page = Client::open(address, &format!("/devtools/page/{}", launch::PAGE_ID));
    let mut browser = Client::open(address, &format!("/devtools/browser/{}", launch::BROWSER_ID));
    page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/witness"}}"#);
    assert!(page.read_text().contains(r#""id":2,"result""#));
    assert_eq!(completion(&service).outcome.unwrap().body, b"finished");
    assert_eq!(relay.counter().active(), 1, "the completed H2 document keeps its session ready until browser shutdown");
    page.send_text(br#"{"id":3,"method":"Page.navigate","params":{"url":"https://verified.https.test/next"}}"#);
    assert!(page.read_text().contains(r#""id":3,"result""#));
    assert_eq!(completion(&service).outcome.unwrap().body, b"finished");
    assert_eq!(*relay.observations().h2.request_streams.lock().unwrap(), [1, 3]);
    browser.send_text(br#"{"id":1,"method":"Browser.close"}"#);
    assert_eq!(browser.read_text(), r#"{"id":1,"result":{}}"#);
    service.wait_for_shutdown().unwrap();
    assert!(TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err());
    assert_eq!(relay.counter().active(), 0);
    relay.stop_and_join();
}

#[test]
fn fresh_document_gets_share_the_verified_response_across_targets() {
    let origins = [("first", "max-age=3600"), ("fresh", "no-store"), ("last!", "no-store")].map(|(body, policy)| {
        let response = format!("HTTP/1.1 200 Fine\r\nContent-Type: text/plain\r\nCache-Control: {policy}\r\nContent-Length: 5\r\nConnection: close\r\n\r\n{body}");
        HttpsOrigin::new(OriginScript::Respond { response: response.into_bytes(), closing: Closing::CloseNotify })
    });
    let mut relay = spawn_relay(RelayMode::HttpsSequence(origins.into()));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let address = service.endpoint().local_addr();
    let mut browser = Client::open(address, &format!("/devtools/browser/{}", launch::BROWSER_ID));
    let leaf = base64(include_bytes!("../data/leaf.der"));
    for (bypass, cached, expected) in [(false, false, "first"), (false, true, "first"), (true, false, "fresh"), (false, false, "last!")] {
        let target = create_page(&mut browser);
        let mut page = Client::open(address, &format!("/devtools/page/{target}"));
        page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
        assert_eq!(page.read_text(), r#"{"id":1,"result":{}}"#);
        if bypass {
            page.send_text(br#"{"id":2,"method":"Network.setCacheDisabled","params":{"cacheDisabled":true}}"#);
            assert_eq!(page.read_text(), r#"{"id":2,"result":{}}"#);
        }
        page.send_text(br#"{"id":3,"method":"Page.navigate","params":{"url":"https://verified.https.test/document"}}"#);
        let mut messages = Vec::new();
        while !messages.iter().any(|s: &String| s.contains("Network.loadingFinished")) || !messages.iter().any(|s| s.contains(r#""id":3"#)) {
            messages.push(page.read_text());
        }
        let response = messages.iter().find(|s| s.contains("Network.responseReceived")).unwrap();
        assert!(response.contains(&format!(r#""fromDiskCache":{cached}"#)), "{response}");
        assert!(response.contains(r#""statusText":"Fine""#));
        assert!(response.contains(r#""certificateTransparencyCompliance":"not-compliant""#));
        if cached {
            assert!(messages.iter().any(|s| s.contains(r#""encodedDataLength":0"#)));
        }
        let document = completion_for(&service, &target);
        assert_eq!(document.outcome.unwrap().body, expected.as_bytes());
        page.send_text(format!(r#"{{"id":4,"method":"Network.getResponseBody","params":{{"requestId":"{}"}}}}"#, document.loader_id).as_bytes());
        assert!(page.read_text().contains(&format!(r#""body":"{expected}""#)));
        page.send_text(br#"{"id":5,"method":"Network.getCertificate","params":{"origin":"https://verified.https.test"}}"#);
        assert!(page.read_text().contains(&leaf));
        page.close_and_expect_shutdown();
        close_target(&mut browser, &target);
    }
    browser.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn a_cookie_vary_miss_replaces_an_h1_document_with_a_reusable_h2_document() {
    let first = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nVary: Cookie\r\nSet-Cookie: variant=b; Secure\r\nCache-Control: max-age=3600\r\nContent-Length: 3\r\n\r\none".to_vec(),
        closing: Closing::CloseNotify,
    });
    let mut block = vec![0x88];
    for (index, value) in [(24u8, "max-age=3600"), (59, "cookie"), (31, "text/plain")] {
        block.extend_from_slice(&[0x0f, index - 15, value.len() as u8]);
        block.extend_from_slice(value.as_bytes());
    }
    let mut frames = vec![0, 0, block.len() as u8, 1, 4, 0, 0, 0, 1];
    frames.extend(block);
    frames.extend_from_slice(&[0, 0, 3, 0, 1, 0, 0, 0, 1]);
    frames.extend_from_slice(b"two");
    let mut second = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
    second.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![first, second]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let address = service.endpoint().local_addr();
    let mut browser = Client::open(address, &format!("/devtools/browser/{}", launch::BROWSER_ID));
    for (cached, protocol, body) in [(false, "http/1.1", b"one"), (false, "h2", b"two"), (true, "h2", b"two")] {
        let target = create_page(&mut browser);
        let mut page = Client::open(address, &format!("/devtools/page/{target}"));
        page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
        assert_eq!(page.read_text(), r#"{"id":1,"result":{}}"#);
        page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/vary"}}"#);
        let messages: Vec<_> = (0..4).map(|_| page.read_control_text()).collect();
        let response = messages.iter().find(|s| s.contains("Network.responseReceived")).unwrap();
        assert!(response.contains(&format!(r#""fromDiskCache":{cached}"#)) && response.contains(&format!(r#""protocol":"{protocol}""#)), "{response}");
        assert_eq!(completion_for(&service, &target).outcome.unwrap().body, body);
        page.close_and_expect_shutdown();
        close_target(&mut browser, &target);
    }
    assert_eq!(*relay.observations().h2.request_streams.lock().unwrap(), [1]);
    browser.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn an_encoded_h2_document_keeps_its_verified_chain_after_restart() {
    let mut block = vec![0x88];
    for (index, value) in [(24u8, "max-age=3600"), (26, "gzip"), (31, "text/html")] {
        block.extend_from_slice(&[0x0f, index - 15, value.len() as u8]);
        block.extend_from_slice(value.as_bytes());
    }
    let mut frames = vec![0, 0, block.len() as u8, 1, 4, 0, 0, 0, 1];
    frames.extend(block);
    frames.extend_from_slice(&[0, 0, GZIP_DOCUMENT.len() as u8, 0, 1, 0, 0, 0, 1]);
    frames.extend_from_slice(GZIP_DOCUMENT);
    for process in [false, true] {
        let profile = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
            .join(format!("h2-disk-profile-{}-{process}", std::process::id()));
        std::fs::create_dir(&profile).unwrap();
        let mut origin = HttpsOrigin::new(OriginScript::H2WireResponse(frames.clone()));
        origin.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Https(origin));
        for (hit, ct) in [(false, "not-compliant"), (true, "unknown")] {
            let address = SocketAddr::from(([127, 0, 0, 1], 0));
            let service = if process {
                let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
                command.arg("--network-role").arg(relay.address().to_string()).arg("--bootstrap-anchor")
                    .arg("--verify-time").arg(FIXTURE_VERIFICATION_TIME.to_string());
                let storage = NavigationProfile { directory: profile.clone(), disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
                NavigationService::start_with_profile_and_network_role(address, storage, NetworkRole::spawn_with_trust_anchor(command, ROOT).unwrap())
            } else {
                NavigationService::start_with_profile(address, relay.address(), Arc::clone(relay.counter()), fixture_tls, profile.clone())
            }.unwrap();
            let address = service.endpoint().local_addr();
            let mut page = Client::open(address, &format!("/devtools/page/{}", launch::PAGE_ID));
            page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
            assert_eq!(page.read_text(), r#"{"id":1,"result":{}}"#);
            page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/cached"}}"#);
            let messages: Vec<_> = (0..4).map(|_| page.read_text()).collect();
            let response = messages.iter().find(|message| message.contains("Network.responseReceived")).unwrap();
            assert!(response.contains(r#""protocol":"h2""#));
            assert!(response.contains(r#""securityState":"secure""#));
            assert!(response.contains(&format!(r#""fromDiskCache":{hit}"#)));
            assert!(response.contains(&format!(r#""certificateTransparencyCompliance":"{ct}""#)));
            let document = completion(&service).outcome.unwrap();
            assert_eq!(document.body, b"<!doctype html><title>decoded</title><p>body marker</p>");
            page.send_text(br#"{"id":3,"method":"Network.getCertificate","params":{"origin":"https://verified.https.test"}}"#);
            assert!(page.read_text().contains(&base64(include_bytes!("../data/leaf.der"))));
            let mut browser = Client::open(address, &format!("/devtools/browser/{}", launch::BROWSER_ID));
            browser.send_text(br#"{"id":4,"method":"Browser.close"}"#);
            assert_eq!(browser.read_text(), r#"{"id":4,"result":{}}"#);
            service.wait_for_shutdown().unwrap();
        }
        assert_eq!(*relay.observations().h2.request_streams.lock().unwrap(), [1]);
        relay.stop_and_join();
        std::fs::remove_dir_all(profile).unwrap();
    }
}

#[test]
fn a_sparse_https_document_fetches_only_the_missing_interval_after_restart() {
    let profile = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("https-sparse-profile-{}", std::process::id()));
    std::fs::create_dir(&profile).unwrap();
    let partial = |range, body: &str| HttpsOrigin::new(OriginScript::Respond {
        response: format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {range}/6\r\nContent-Length: {}\r\nCache-Control: max-age=3600\r\nETag: \"one\"\r\nAccept-Ranges: bytes\r\nContent-Type: text/plain\r\n\r\n{body}", body.len()).into_bytes(),
        closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![partial("0-2", "abc"), partial("3-4", "de")]));
    for (range, body, hit, ct) in [
        ("0-2", "abc", false, "not-compliant"),
        ("1-4", "bcde", true, "unknown"),
        ("1-4", "bcde", true, "unknown"),
    ] {
        let service = NavigationService::start_with_profile(SocketAddr::from(([127, 0, 0, 1], 0)),
            relay.address(), Arc::clone(relay.counter()), fixture_tls, profile.clone()).unwrap();
        let address = service.endpoint().local_addr();
        let mut page = Client::open(address, &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
        assert_eq!(page.read_text(), r#"{"id":1,"result":{}}"#);
        page.send_text(format!(r#"{{"id":2,"method":"Network.setExtraHTTPHeaders","params":{{"headers":{{"Range":"bytes={range}"}}}}}}"#).as_bytes());
        assert_eq!(page.read_text(), r#"{"id":2,"result":{}}"#);
        page.send_text(br#"{"id":3,"method":"Page.navigate","params":{"url":"https://verified.https.test/sparse"}}"#);
        let messages: Vec<_> = (0..4).map(|_| page.read_control_text()).collect();
        let response = messages.iter().find(|message| message.contains("Network.responseReceived")).unwrap();
        assert!(response.contains(r#""protocol":"http/1.1""#));
        assert!(response.contains(r#""securityState":"secure""#));
        assert!(response.contains(&format!(r#""fromDiskCache":{hit}"#)), "{response}");
        assert!(response.contains(&format!(r#""certificateTransparencyCompliance":"{ct}"#)), "{response}");
        let document = completion(&service).outcome.unwrap();
        assert_eq!(document.status, 206);
        assert_eq!(document.body, body.as_bytes());
        page.send_text(br#"{"id":4,"method":"Network.getCertificate","params":{"origin":"https://verified.https.test"}}"#);
        assert!(page.read_text().contains(&base64(include_bytes!("../data/leaf.der"))));
        let mut browser = Client::open(address, &format!("/devtools/browser/{}", launch::BROWSER_ID));
        browser.send_text(br#"{"id":5,"method":"Browser.close"}"#);
        assert_eq!(browser.read_text(), r#"{"id":5,"result":{}}"#);
        service.wait_for_shutdown().unwrap();
    }
    let request = relay.observations().request.lock().unwrap().to_ascii_lowercase();
    assert!(request.contains("\r\nrange: bytes=3-4\r\n"), "{request}");
    assert!(request.contains("\r\nif-range: \"one\"\r\n"), "{request}");
    relay.stop_and_join();
    std::fs::remove_dir_all(profile).unwrap();
}

#[test]
fn a_truncated_https_document_resumes_with_a_verified_connection_after_restart() {
    let profile = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("https-truncated-profile-{}", std::process::id()));
    std::fs::create_dir(&profile).unwrap();
    let partial = |range, body: &str| HttpsOrigin::new(OriginScript::Respond {
        response: format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {range}/6\r\nContent-Length: {}\r\nCache-Control: max-age=3600\r\nETag: \"one\"\r\nContent-Type: text/plain\r\n\r\n{body}", body.len()).into_bytes(),
        closing: Closing::CloseNotify,
    });
    let interrupted = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nAccept-Ranges: bytes\r\nCache-Control: max-age=3600\r\nETag: \"one\"\r\nContent-Type: text/plain\r\n\r\nabc".to_vec(),
        closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![interrupted, partial("3-3", "d"), partial("3-5", "def")]));
    for (truncated, hit, ct) in [(true, false, "not-compliant"), (false, false, "not-compliant"), (false, true, "unknown")] {
        let service = NavigationService::start_with_profile(SocketAddr::from(([127, 0, 0, 1], 0)),
            relay.address(), Arc::clone(relay.counter()), fixture_tls, profile.clone()).unwrap();
        let address = service.endpoint().local_addr();
        let mut page = Client::open(address, &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
        assert_eq!(page.read_text(), r#"{"id":1,"result":{}}"#);
        page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"https://verified.https.test/truncated"}}"#);
        let messages: Vec<_> = (0..4).map(|_| page.read_control_text()).collect();
        let response = messages.iter().find(|message| message.contains("Network.responseReceived")).unwrap();
        assert!(response.contains(r#""securityState":"secure""#));
        assert!(response.contains(&format!(r#""fromDiskCache":{hit}"#)), "{response}");
        assert!(response.contains(&format!(r#""certificateTransparencyCompliance":"{ct}"#)), "{response}");
        let result = completion(&service).outcome;
        if truncated {
            assert!(messages.iter().any(|message| message.contains("Network.loadingFailed") && message.contains("net::ERR_CONTENT_LENGTH_MISMATCH")));
            assert!(result.is_err());
        } else {
            let document = result.unwrap();
            assert_eq!(document.status, 200);
            assert_eq!(document.body, b"abcdef");
            page.send_text(br#"{"id":3,"method":"Network.getCertificate","params":{"origin":"https://verified.https.test"}}"#);
            assert!(page.read_text().contains(&base64(include_bytes!("../data/leaf.der"))));
        }
        let mut browser = Client::open(address, &format!("/devtools/browser/{}", launch::BROWSER_ID));
        browser.send_text(br#"{"id":4,"method":"Browser.close"}"#);
        assert_eq!(browser.read_text(), r#"{"id":4,"result":{}}"#);
        service.wait_for_shutdown().unwrap();
    }
    let request = relay.observations().request.lock().unwrap().to_ascii_lowercase();
    assert!(request.contains("\r\nrange: bytes=3-5\r\n"), "{request}");
    assert!(request.contains("\r\nif-range: \"one\"\r\n"), "{request}");
    relay.stop_and_join();
    std::fs::remove_dir_all(profile).unwrap();
}

#[test]
fn an_h2_range_document_rejects_unadvertised_gzip_before_reporting_headers() {
    let mut headers = vec![0x8a, 0x0f, 26 - 15, 4];
    headers.extend_from_slice(b"gzip");
    let mut frames = vec![0, 0, headers.len() as u8, 1, 4, 0, 0, 0, 1];
    frames.extend(headers);
    frames.extend_from_slice(&[0, 0, GZIP_DOCUMENT.len() as u8, 0, 1, 0, 0, 0, 1]);
    frames.extend_from_slice(GZIP_DOCUMENT);
    for process in [false, true] {
        let mut origin = HttpsOrigin::new(OriginScript::H2WireResponse(frames.clone()));
        origin.alpn = vec![b"h2".to_vec()];
        let mut relay = spawn_relay(RelayMode::Https(origin));
        let address = SocketAddr::from(([127, 0, 0, 1], 0));
        let service = if process {
            let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
            command.arg("--network-role").arg(relay.address().to_string());
            NavigationService::start_with_network_role(address, NetworkRole::spawn(command).unwrap())
        } else {
            NavigationService::start(address, relay.address(), Arc::clone(relay.counter()), fixture_tls)
        }.unwrap();
        let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":1,"method":"Network.enable"}"#);
        assert_eq!(page.read_text(), r#"{"id":1,"result":{}}"#);
        page.send_text(br#"{"id":2,"method":"Network.setExtraHTTPHeaders","params":{"headers":{"Range":"bytes=0-63"}}}"#);
        assert_eq!(page.read_text(), r#"{"id":2,"result":{}}"#);
        page.send_text(br#"{"id":3,"method":"Page.navigate","params":{"url":"https://verified.https.test/encoded-range"}}"#);
        let messages: Vec<_> = (0..3).map(|_| page.read_text()).collect();
        assert!(messages.iter().any(|message| message.contains("Network.loadingFailed") && message.contains("net::ERR_CONTENT_DECODING_FAILED")), "{messages:?}");
        assert!(!messages.iter().any(|message| message.contains("Network.responseReceived")), "{messages:?}");
        assert_eq!(completion(&service).outcome.unwrap_err().net_error(), Some(-330));
        let observed = relay.observations().h2.headers.lock().unwrap();
        let head = observed.as_ref().unwrap();
        let fields = h2::decode_headers(&head.payload, head.flags).unwrap();
        assert!(fields.iter().any(|(name, value)| name == "accept-encoding" && value == "identity"));
        drop(observed);
        page.close_and_expect_shutdown();
        drop(service);
        relay.stop_and_join();
    }
}

#[test]
fn devtools_local_storage_reopens_persistent_values_after_browser_restart() {
    let profile = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("dom-storage-profile-{}", std::process::id()));
    std::fs::create_dir(&profile).unwrap();
    for reopened in [false, true] {
        let mut relay = spawn_relay(RelayMode::Complete(PAGE.to_vec()));
        let service = NavigationService::start_with_profile(SocketAddr::from(([127, 0, 0, 1], 0)),
            relay.address(), Arc::clone(relay.counter()), fixture_tls, profile.clone()).unwrap();
        let address = service.endpoint().local_addr();
        let mut page = Client::open(address, &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":1,"method":"Page.navigate","params":{"url":"http://forms.test/local-storage"}}"#);
        assert!(!page.read_text().contains("errorText"));
        assert!(completion(&service).outcome.is_ok());
        page.send_text(br#"{"id":2,"method":"DOMStorage.getDOMStorageItems","params":{"storageId":{"storageKey":"http://forms.test/","isLocalStorage":true}}}"#);
        let expected = if reopened { r#"{"id":2,"result":{"entries":[["\ud801","\udffe"]]}}"# } else { r#"{"id":2,"result":{"entries":[]}}"# };
        assert_eq!(page.read_text().to_ascii_lowercase(), expected);
        if !reopened {
            page.send_text(br#"{"id":3,"method":"DOMStorage.setDOMStorageItem","params":{"storageId":{"securityOrigin":"http://forms.test","isLocalStorage":true},"key":"\ud801","value":"\udffe"}}"#);
            assert_eq!(page.read_text(), r#"{"id":3,"result":{}}"#);
        }
        let mut browser = Client::open(address, &format!("/devtools/browser/{}", launch::BROWSER_ID));
        browser.send_text(br#"{"id":4,"method":"Browser.close"}"#);
        assert_eq!(browser.read_text(), r#"{"id":4,"result":{}}"#);
        service.wait_for_shutdown().unwrap();
        relay.stop_and_join();
    }
    std::fs::remove_dir_all(profile).unwrap();
}

#[test]
fn an_h2_not_modified_response_revalidates_the_stored_entity() {
    let first = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 Fine\r\nCache-Control: max-age=0\r\nETag: \"original\"\r\nContent-Type: text/plain\r\nContent-Length: 4\r\n\r\nbody".to_vec(),
        closing: Closing::CloseNotify,
    });
    let block = [0x8b, 0x0f, 9, 10, b'm', b'a', b'x', b'-', b'a', b'g', b'e', b'=', b'6', b'0'];
    let mut frames = vec![0, 0, block.len() as u8, 1, 5, 0, 0, 0, 1];
    frames.extend_from_slice(&block);
    let mut second = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
    second.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![first, second]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(),
        Arc::clone(relay.counter()), fixture_tls).unwrap();
    let mut page = Client::open(service.endpoint().local_addr(), &format!("/devtools/page/{}", launch::PAGE_ID));
    for cache_control in ["max-age=0", "max-age=60", "max-age=60"] {
        page.send_text(br#"{"id":1,"method":"Page.navigate","params":{"url":"https://verified.https.test/validate"}}"#);
        assert!(!page.read_text().contains("errorText"));
        let doc = completion(&service).outcome.unwrap();
        assert_eq!(doc.status, 200);
        assert_eq!(doc.body, b"body");
        assert!(doc.headers.iter().any(|(name, value)| name.eq_ignore_ascii_case(b"cache-control") && value == cache_control.as_bytes()));
    }
    let observed = relay.observations();
    let head = observed.h2.headers.lock().unwrap().clone().unwrap();
    let headers = h2::decode_headers(&head.payload, head.flags).unwrap();
    assert!(headers.iter().any(|(name, value)| name == "if-none-match" && value == "\"original\""));
    assert_eq!(*observed.h2.request_streams.lock().unwrap(), [1]);
    page.close_and_expect_shutdown();
    drop(service);
    relay.stop_and_join();
}

#[test]
fn a_cookie_vary_miss_fetches_an_independent_response_while_the_first_body_is_open() {
    let (head_sent, head) = smol::channel::bounded(1);
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let first = HttpsOrigin::new(OriginScript::DeferredBody {
        partial: b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nVary: Cookie\r\nSet-Cookie: version=2; Path=/\r\nCache-Control: max-age=3600\r\nContent-Length: 3\r\n\r\no".to_vec(),
        rest: b"ne".to_vec(), head_sent, release: released,
    });
    let second = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 3\r\n\r\ntwo".to_vec(), closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![first, second]));
    let service = NavigationService::start(SocketAddr::from(([127, 0, 0, 1], 0)), relay.address(), Arc::clone(relay.counter()), fixture_tls).unwrap();
    let address = service.endpoint().local_addr();
    let mut browser = Client::open(address, &format!("/devtools/browser/{}", launch::BROWSER_ID));
    let other = create_page(&mut browser);
    let mut writer = Client::open(address, &format!("/devtools/page/{}", launch::PAGE_ID));
    let mut reader = Client::open(address, &format!("/devtools/page/{other}"));
    let navigate = br#"{"id":1,"method":"Page.navigate","params":{"url":"https://verified.https.test/vary"}}"#;
    writer.send_text(navigate);
    assert!(wait_signal(&head));
    assert!(writer.read_text().contains(r#""id":1,"result""#));
    reader.send_text(navigate);
    assert!(reader.read_text().contains(r#""id":1,"result""#));
    assert_eq!(completion_for(&service, &other).outcome.unwrap().body, b"two");
    release.send(()).unwrap();
    assert_eq!(completion(&service).outcome.unwrap().body, b"one");
    drop(service);
    relay.stop_and_join();
}

#[test]
fn a_profile_backed_process_browser_persists_worker_owned_cookies_across_restart() {
    use asm_headless_fetch::{DocumentResourceRequest, ResourceMode, ResourceRedirectMode, ResourceResponse};
    use net_policy::cors::CredentialsMode;
    use profile_cookies::{CookieCrypto, CookieStore, SessionCookies, StoreConfig};
    let profile = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("worker-cookie-profile-{}", std::process::id()));
    std::fs::create_dir(&profile).unwrap();
    let response = |cookie: &str| format!("HTTP/1.1 200 OK\r\n{cookie}Content-Length: 2\r\nConnection: close\r\n\r\nok").into_bytes();
    let mut relay = spawn_relay(RelayMode::Concurrent(vec![
        RelayMode::Capture { response: response("Set-Cookie: doc=one; Path=/; Max-Age=3600\r\n") },
        RelayMode::Capture { response: response("Set-Cookie: res=two; Path=/; Max-Age=3600\r\n") },
        RelayMode::Capture { response: response("") },
        RelayMode::Capture { response: response("") },
    ]));
    for restarted in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
        command.arg("--network-role").arg(relay.address().to_string()).arg("--bootstrap-anchor");
        let storage = NavigationProfile { directory: profile.clone(), disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
        let address = SocketAddr::from(([127, 0, 0, 1], 0));
        let service = NavigationService::start_with_profile_and_network_role(address, storage, NetworkRole::spawn_with_trust_anchor(command, ROOT).unwrap()).unwrap();
        let address = service.endpoint().local_addr();
        let mut page = Client::open(address, &format!("/devtools/page/{}", launch::PAGE_ID));
        page.send_text(br#"{"id":1,"method":"Page.navigate","params":{"url":"http://forms.test/start"}}"#);
        assert!(page.read_text().contains(r#""id":1,"result""#));
        let document = completion(&service);
        assert_eq!(document.outcome.as_ref().unwrap().status, 200);
        if !restarted {
            let request = DocumentResourceRequest { frame_id: launch::PAGE_ID.into(), loader_id: document.loader_id.clone(),
                url: "http://forms.test/resource".into(), method: http::Method::GET, headers: http::HeaderMap::new(), body: Vec::new(),
                credentials: CredentialsMode::Include, mode: ResourceMode::SameOrigin, redirect: ResourceRedirectMode::Follow };
            let resource = smol::block_on(service.fetch_document_resource(request, runtime::Deadline::after(Duration::from_secs(5)).unwrap())).unwrap();
            assert!(matches!(resource, ResourceResponse::Readable(response) if response.body == b"ok"));
            page.send_text(br#"{"id":2,"method":"Page.navigate","params":{"url":"http://forms.test/next"}}"#);
            assert!(page.read_text().contains(r#""id":2,"result""#));
            assert_eq!(completion(&service).outcome.unwrap().status, 200);
        }
        page.send_text(br#"{"id":3,"method":"Network.getCookies","params":{"urls":["http://forms.test/"]}}"#);
        let reply: serde_json_lenient::Value = serde_json_lenient::from_str(&page.read_text()).unwrap();
        let mut names: Vec<_> = reply["result"]["cookies"].as_array().unwrap().iter().map(|cookie| cookie["name"].as_str().unwrap().to_owned()).collect();
        names.sort();
        assert_eq!(names, ["doc", "res"]);
        page.close_and_expect_shutdown();
        let mut browser = Client::open(address, &format!("/devtools/browser/{}", launch::BROWSER_ID));
        browser.send_text(br#"{"id":4,"method":"Browser.close"}"#);
        assert_eq!(browser.read_text(), r#"{"id":4,"result":{}}"#);
        service.wait_for_shutdown().unwrap();
        let mut database = CookieStore::open(&profile.join("Default/Cookies"), StoreConfig::new(SessionCookies::Restore, Some(CookieCrypto::posix()))).unwrap();
        let mut stored: Vec<_> = database.load().unwrap().cookies.into_iter().map(|cookie| (cookie.name, cookie.value)).collect();
        stored.sort();
        database.close().unwrap();
        assert_eq!(stored, [("doc".to_owned(), "one".to_owned()), ("res".to_owned(), "two".to_owned())]);
        let wire = String::from_utf8(relay.observations().request_bytes.lock().unwrap().clone()).unwrap();
        assert!(wire.lines().any(|line| line == "Cookie: doc=one; res=two"), "{restarted}: {wire}");
    }
    relay.stop_and_join();
    std::fs::remove_dir_all(profile).unwrap();
}

#[test]
fn a_profile_refuses_a_network_process_without_a_native_context() {
    let profile = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("legacy-role-profile-{}", std::process::id()));
    std::fs::create_dir(&profile).unwrap();
    let relay = spawn_relay(RelayMode::Capture { response: PAGE.to_vec() });
    let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
    command.arg("--network-role").arg(relay.address().to_string());
    let storage = NavigationProfile { directory: profile.clone(), disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
    let error = NavigationService::start_with_profile_and_network_role(SocketAddr::from(([127, 0, 0, 1], 0)), storage, NetworkRole::spawn(command).unwrap())
        .err().expect("a profile needs the worker that owns its cookies");
    assert!(error.to_string().contains("native network context"), "{error}");
    drop(relay);
    std::fs::remove_dir_all(profile).unwrap();
}
