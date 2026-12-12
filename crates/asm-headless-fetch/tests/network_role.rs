#[path = "support/cancellation.rs"]
mod cancellation;
use cancellation::{CdpProbe, check_navigation, close_target, held_target, wait_signal};

use std::io::{BufRead, BufReader, Read, Write};
use std::net::SocketAddr;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use asm_headless_fetch::network_role::{NetworkContextHeaders, NetworkRole, RequestError};
use asm_headless_fetch::{NavigationService};
use asm_headless_fetch::test_support::{Closing, HttpsOrigin, OriginScript, ROOT, RelayMode, spawn_relay};
use runtime::Deadline;

fn spawn(relay: SocketAddr) -> NetworkRole {
    spawn_with_anchor(relay, ROOT)
}

fn spawn_with_anchor(relay: SocketAddr, anchor: &[u8]) -> NetworkRole {
    let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
    command.arg("--network-role").arg(relay.to_string()).arg("--bootstrap-anchor");
    let role = NetworkRole::spawn_with_trust_anchor(command, anchor).unwrap();
    assert_ne!(role.pid(), std::process::id());
    role
}

#[test]
fn worker_runtime_reports_stack_overflow_before_aborting() {
    use std::os::unix::process::CommandExt;

    let (mut diagnostic, child_stderr) = UnixStream::pair().unwrap();
    diagnostic.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
    command.arg("--verify-stack-guard").stderr(Stdio::from(OwnedFd::from(child_stderr)));
    // SAFETY: the callback changes only the fork child's dispositions using
    // async-signal-safe calls before the process-host launch callback runs.
    unsafe {
        command.pre_exec(|| {
            for signal in [libc::SIGSEGV, libc::SIGBUS] {
                if libc::signal(signal, libc::SIG_IGN) == libc::SIG_ERR { return Err(std::io::Error::last_os_error()); }
            }
            Ok(())
        });
    }
    let worker = NetworkRole::spawn(command).unwrap();
    let status = worker.close().unwrap();
    let mut stderr = String::new();
    diagnostic.read_to_string(&mut stderr).unwrap();
    assert_eq!(status.signal(), Some(libc::SIGABRT), "{stderr}");
    assert!(stderr.contains("thread 'network-role-stack-probe'") && stderr.contains("has overflowed its stack"), "{stderr}");
}

#[test]
fn cloned_document_factory_dispatches_before_release_and_shutdown_cancels_the_load() {
    let (seen, request) = smol::channel::bounded(1);
    let (release, held) = std::sync::mpsc::sync_channel(1);
    let (observed, closed) = smol::channel::bounded(1);
    let mut relay = spawn_relay(RelayMode::Stall { request_seen: seen, release: held, observed });
    let worker = spawn(relay.address());
    let mut headers = http1::request_headers::HttpRequestHeaders::default();
    headers.set(b"X-Document-Token", b"from-browser").unwrap();
    headers.set(b"Sec-Fetch-User", b"?1").unwrap();
    let document = smol::block_on(worker.start_native_document_with_fields(-4, "http://localhost/native-held",
        headers, asm_headless_fetch::UserActivation::Inactive)).unwrap();
    assert!(wait_signal(request));
    let wire = relay.observations().request.lock().unwrap().clone();
    assert!(wire.starts_with("GET /native-held HTTP/1.1\r\n"));
    assert!(wire.lines().any(|line| line == "X-Document-Token: from-browser"));
    assert!(wire.lines().any(|line| line == "Sec-Fetch-Mode: navigate"));
    assert!(!wire.to_ascii_lowercase().contains("\r\nsec-fetch-user:"));
    assert!(document.close().unwrap().success());
    release.send(()).unwrap();
    assert!(wait_signal(closed));
    assert!(relay.observations().peer_closed.load(std::sync::atomic::Ordering::SeqCst));
    relay.stop_and_join();
}

#[test]
fn cloned_document_factory_announces_the_inline_response_before_the_origin_releases_the_body() {
    let origin = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut relay = spawn_relay(RelayMode::Forward(origin.local_addr().unwrap()));
    let (release, gate) = std::sync::mpsc::sync_channel(1);
    let serve = std::thread::spawn(move || {
        let (mut stream, _) = origin.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        loop {
            line.clear();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" { break; }
        }
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nX-Large: {}\r\n\r\n", "x".repeat(8200)).unwrap();
        gate.recv_timeout(Duration::from_secs(5)).unwrap();
        stream.write_all(b"end").unwrap();
    });
    let role = spawn(relay.address());
    let (_, body) = smol::block_on(async {
        let load = role.start_native_document(-5, "http://forms.test/held-origin").await.unwrap();
        load.receive(|head| {
            assert_eq!(head.headers.enumerate_header(b"x-large").next().unwrap(), vec![b'x'; 8200]);
            release.send(()).unwrap();
        }).await
    }).unwrap();
    assert_eq!(body, b"end");
    serve.join().unwrap();
    relay.stop_and_join();
}

#[test]
fn cloned_document_factory_delivers_filtered_http_head_and_a_body_larger_than_the_pipe() {
    let body: Vec<u8> = (0..2_200_000).map(|offset| (offset % 251) as u8).collect();
    let mut wire = format!("HTTP/1.1 201 Created\r\nContent-Type: Text/Plain; comment=\"one;two\"; charset=\"UTF-8\"\r\nContent-Length: {}\r\nSet-Cookie: hidden=1\r\nX-Native: first\r\nX-Native: second\r\n\r\n", body.len()).into_bytes();
    wire.extend_from_slice(&body);
    let mut relay = spawn_relay(RelayMode::Capture { response: wire });
    let worker = spawn(relay.address());
    let result = smol::block_on(async {
        let load = worker.start_native_document(-9, "http://forms.test/native-response").await.unwrap();
        smol::future::or(load.receive(|head| {
            assert_eq!(head.headers.status_line(), b"HTTP/1.1 201 Created");
            assert_eq!(head.mime_type, "text/plain");
            assert_eq!(head.charset, "utf-8");
            assert_eq!(head.headers.enumerate_header(b"x-native").collect::<Vec<_>>(), [b"first".as_slice(), b"second"]);
            assert!(head.headers.enumerate_header(b"set-cookie").next().is_none());
        }), async {
            smol::Timer::after(Duration::from_secs(15)).await;
            Err(RequestError::Control(std::io::ErrorKind::TimedOut.into()))
        }).await
    }).unwrap();
    assert_eq!(result.0.content_length, Some(body.len() as u64));
    assert_eq!(result.1, body);
    relay.stop_and_join();
}

#[test]
fn cloned_document_factory_streams_verified_https_with_the_negotiated_session() {
    use asm_headless_fetch::network_role::DocumentHandshake;
    use asm_headless_fetch::test_support::Versions;

    let mut h1 = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\none".to_vec(), closing: Closing::CloseNotify,
    });
    h1.versions = Versions::Tls12Only;
    h1.forced_suite = Some(0xc02b);
    let mut h2 = HttpsOrigin::new(OriginScript::H2Respond { body: b"two".to_vec(), closing: Closing::CloseNotify });
    h2.alpn = vec![b"h2".to_vec()];
    h2.forced_suite = Some(0x1301);
    let leaf = include_bytes!("../data/leaf.der").as_slice();
    for (origin, alpn, status_line, connection, expected) in [
        (h1, "http/1.1", b"HTTP/1.1 200 OK".as_slice(), 0x50c02b, b"one"),
        (h2, "h2", b"HTTP/1.1 200".as_slice(), 0x601301, b"two"),
    ] {
        let mut relay = spawn_relay(RelayMode::Https(origin));
        let worker = spawn(relay.address());
        let (_, body) = smol::block_on(async {
            worker.start_native_document(-12, "https://verified.https.test/page").await.unwrap().receive(|head| {
                assert_eq!(head.headers.status_line(), status_line);
                assert_eq!(head.alpn_negotiated_protocol.as_deref(), Some(alpn));
                let tls = head.tls.as_ref().unwrap();
                assert_eq!(tls.peer_chain.as_ref().unwrap().as_slice(), [leaf]);
                assert_eq!(tls.verified_chain.as_ref().unwrap().as_slice(), [leaf, ROOT]);
                let hashes: Vec<String> = tls.public_key_hashes.iter().map(|hash| hash.iter().map(|b| format!("{b:02x}")).collect()).collect();
                assert_eq!(hashes, ["fdea8fde58e873e6644d28d061936685eb166fcaa983c724f26cd09e971fddd2",
                    "a2587b16d3b502481c3d073cb18c52a98c724688a4929bec85784a84ae1cd7b0"]);
                assert_eq!((tls.cert_status, tls.connection_status, tls.peer_signature_algorithm), (0, connection, 0x0403));
                assert_ne!(tls.key_exchange_group, 0);
                assert_eq!(tls.handshake, DocumentHandshake::Full);
            }).await
        }).unwrap();
        assert_eq!(body, expected);
        relay.stop_and_join();
    }
}

#[test]
fn cloned_document_factory_delivers_a_certificate_failure_before_any_response() {
    use asm_headless_fetch::test_support::Presented;

    let mut origin = HttpsOrigin::new(OriginScript::Respond { response: Vec::new(), closing: Closing::CloseNotify });
    origin.presented = Presented::Untrusted;
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let worker = spawn(relay.address());
    let error = smol::block_on(async {
        worker.start_native_document(-13, "https://verified.https.test/page").await.unwrap().failure().await
    }).unwrap();
    assert_eq!(error, -202);
    relay.stop_and_join();
}

#[test]
fn cloned_document_factory_follows_or_cancels_before_redirect_body_release() {
    use std::ops::ControlFlow;

    for decision in [ControlFlow::Continue(()), ControlFlow::Break(())] {
        let mut relay = spawn_relay(RelayMode::Concurrent(vec![
            RelayMode::Replay { response: b"HTTP/1.1 302 Found\r\nLocation: http://localhost/second\r\nContent-Length: 100\r\n\r\n".to_vec(), hold_open: true },
            RelayMode::Replay { response: b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /last\r\nContent-Length: 100\r\n\r\npartial".to_vec(), hold_open: true },
            RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ndone".to_vec() },
        ]));
        let role = spawn(relay.address());
        let mut statuses = Vec::new();
        let result = smol::block_on(async {
            let mut headers = http1::request_headers::HttpRequestHeaders::default();
            headers.set(b"Authorization", b"Basic first-origin").unwrap();
            headers.set(b"Cookie", b"first=1").unwrap();
            let load = role.start_native_document_with_fields(-7, "http://forms.test/first",
                headers, asm_headless_fetch::UserActivation::Active).await.unwrap();
            smol::future::or(load.receive_with_redirects(|redirect| {
                statuses.push(redirect.response.headers.response_code());
                assert_eq!(redirect.response.content_length, None);
                decision
            }, |_| {}), async {
                smol::Timer::after(Duration::from_secs(5)).await;
                Err(RequestError::Control(std::io::ErrorKind::TimedOut.into()))
            }).await
        });
        let wire = relay.observations().request_bytes.lock().unwrap().clone();
        if decision.is_break() {
            assert!(matches!(result, Err(RequestError::Cancelled)), "{result:?}");
            assert_eq!(statuses, [302]);
            assert!(wire.starts_with(b"GET /first HTTP/1.1\r\n"));
            let first = std::str::from_utf8(&wire).unwrap();
            assert!(first.lines().any(|line| line == "Authorization: Basic first-origin"));
            assert!(first.lines().any(|line| line == "Cookie: first=1"));
        } else {
            let (_, body) = result.unwrap();
            assert_eq!(body, b"done");
            assert_eq!(statuses, [302, 307]);
            let wire = std::str::from_utf8(&wire).unwrap();
            assert!(wire.starts_with("GET /last HTTP/1.1\r\n"));
            assert!(!wire.to_ascii_lowercase().contains("\r\nauthorization:"));
            assert!(!wire.to_ascii_lowercase().contains("\r\ncookie:"));
            assert!(wire.lines().any(|line| line.starts_with("sec-ch-ua: ")), "{wire}");
        }
        relay.stop_and_join();
    }
}

#[test]
fn cloned_document_factory_ends_a_redirect_loop_at_the_document_request_limit() {
    let mut relay = spawn_relay(RelayMode::Replay {
        response: b"HTTP/1.1 301 Moved Permanently\r\nLocation: /loop\r\nContent-Length: 0\r\n\r\n".to_vec(),
        hold_open: false,
    });
    let role = spawn(relay.address());
    let mut callbacks = 0;
    let result = smol::block_on(async {
        let load = role.start_native_document(-7, "http://forms.test/loop").await.unwrap();
        load.receive_with_redirects(|_| { callbacks += 1; std::ops::ControlFlow::Continue(()) },
            |_| panic!("redirect loop produced a final response")).await
    });
    assert!(matches!(result, Err(RequestError::Network(-310))), "{result:?}");
    assert_eq!(callbacks, 19);
    relay.stop_and_join();
}

#[test]
fn cloned_document_factory_follows_a_truncated_verified_h2_redirect() {
    let block = b"\x08\x03302\x0f\x1f\x05/next";
    let mut frames = vec![0, 0, block.len() as u8, 1, 4, 0, 0, 0, 1];
    frames.extend_from_slice(block);
    let mut first = HttpsOrigin::new(OriginScript::H2WireResponse(frames));
    let mut next = HttpsOrigin::new(OriginScript::H2Respond { body: b"followed".to_vec(), closing: Closing::CloseNotify });
    for origin in [&mut first, &mut next] { origin.alpn = vec![b"h2".to_vec()]; }
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![first, next]));
    let role = spawn(relay.address());
    let mut followed = false;
    let (_, body) = smol::block_on(async {
        let load = role.start_native_document(-7, "https://verified.https.test/redirect").await.unwrap();
        load.receive_with_redirects(|hop| {
            assert_eq!(hop.destination, "https://verified.https.test/next");
            assert_eq!(hop.response.alpn_negotiated_protocol.as_deref(), Some("h2"));
            assert!(hop.response.tls.is_some());
            followed = true;
            std::ops::ControlFlow::Continue(())
        }, |_| {}).await
    }).unwrap();
    assert!(followed);
    assert_eq!(body, b"followed");
    relay.stop_and_join();
}

#[test]
fn cloned_document_factory_delivers_inflated_documents_larger_than_the_pipe() {
    use zlib_rs::{Deflate, DeflateFlush, Status};

    let body = vec![b'z'; 2_200_000];
    for (encoding, header, window) in [("gzip", true, 31), ("deflate", true, 15), ("deflate", false, 15)] {
        let mut encoded = vec![0; 8192];
        let mut compressor = Deflate::new(6, header, window);
        assert_eq!(compressor.compress(&body, &mut encoded, DeflateFlush::Finish).unwrap(), Status::StreamEnd);
        encoded.truncate(compressor.total_out() as usize);
        let mut wire = format!("HTTP/1.1 200 OK\r\nContent-Encoding: {encoding}\r\nContent-Length: {}\r\n\r\n", encoded.len()).into_bytes();
        wire.extend_from_slice(&encoded);
        let mut relay = spawn_relay(RelayMode::Capture { response: wire });
        let worker = spawn(relay.address());
        let (_, delivered) = smol::block_on(async {
            let load = worker.start_native_document(-9, "http://forms.test/compressed").await.unwrap();
            load.receive(|head| {
                assert_eq!(head.content_length, None);
                assert_eq!(head.headers.content_length(), Some(encoded.len() as i64));
            }).await
        }).unwrap();
        assert_eq!(delivered.len(), body.len());
        assert!(delivered == body);
        relay.stop_and_join();
    }
}

#[test]
fn cloned_document_factory_fails_invalid_compression_while_the_origin_holds_the_body() {
    for encoding in ["gzip", "deflate"] {
        let mut response = format!("HTTP/1.1 200 OK\r\nContent-Encoding: {encoding}\r\nContent-Length: 100\r\n\r\n").into_bytes();
        response.extend_from_slice(&[0xff, 0xff]);
        let mut relay = spawn_relay(RelayMode::Replay { response, hold_open: true });
        let worker = spawn(relay.address());
        let mut observed = false;
        let result = smol::block_on(async {
            let load = worker.start_native_document(-7, "http://forms.test/encoded").await.unwrap();
            smol::future::or(load.receive(|head| {
                assert_eq!(head.content_length, None);
                observed = true;
            }), async {
                smol::Timer::after(Duration::from_secs(5)).await;
                Err(RequestError::Control(std::io::ErrorKind::TimedOut.into()))
            }).await
        });
        assert!(observed);
        assert!(matches!(result, Err(RequestError::Network(-330))), "{result:?}");
        relay.stop_and_join();
    }
}

#[test]
fn cloned_document_factory_rejects_an_unhandled_encoding_before_body_release() {
    let mut relay = spawn_relay(RelayMode::Replay {
        response: b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip, deflate\r\nContent-Length: 100\r\n\r\n".to_vec(),
        hold_open: true,
    });
    let worker = spawn(relay.address());
    let completion = smol::block_on(async {
        let load = worker.start_native_document(-7, "http://forms.test/encoded").await.unwrap();
        smol::future::or(load.failure(), async {
            smol::Timer::after(Duration::from_secs(5)).await;
            Err(std::io::ErrorKind::TimedOut.into())
        }).await
    }).unwrap();
    assert_eq!(completion, -11);
    relay.stop_and_join();
}

#[test]
fn cloned_document_factory_reports_truncation_after_delivering_the_head() {
    let mut relay = spawn_relay(RelayMode::Capture { response: b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\nshort".to_vec() });
    let worker = spawn(relay.address());
    let mut observed = false;
    let result = smol::block_on(async {
        let load = worker.start_native_document(-6, "http://forms.test/truncated").await.unwrap();
        load.receive(|head| {
            assert_eq!(head.content_length, Some(20));
            observed = true;
        }).await
    });
    assert!(observed);
    assert!(matches!(result, Err(RequestError::Network(-354))), "{result:?}");
    relay.stop_and_join();
}

#[test]
fn cloned_document_factory_reports_the_failed_tunnel_on_its_client() {
    let mut relay = spawn_relay(RelayMode::RejectConnect);
    let worker = spawn(relay.address());
    let completion = smol::block_on(async {
        let load = worker.start_native_document(-5, "https://native.https.test/rejected").await.unwrap();
        smol::future::or(load.failure(), async {
            smol::Timer::after(Duration::from_secs(5)).await;
            Err(std::io::ErrorKind::TimedOut.into())
        }).await
    }).unwrap();
    assert_eq!(completion, socks_egress::NetError::SocksConnectionFailed.code());
    assert_eq!(*relay.observations().connect_target.lock().unwrap(), "native.https.test:443");
    relay.stop_and_join();
}

#[test]
fn an_execed_network_role_sends_http_and_verified_tls_through_socks() {
    let origin = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nSet-Cookie: a=1\r\nSet-Cookie: b=2\r\nContent-Length: 6\r\nConnection: close\r\n\r\nsecure".to_vec(),
        closing: Closing::CloseNotify,
    });
    let mut h2 = HttpsOrigin::new(OriginScript::H2Respond { body: b"multiplexed".to_vec(), closing: Closing::CloseNotify });
    h2.alpn = vec![b"h2".to_vec()];
    let large: Vec<u8> = (0..140_000).map(|offset| (offset % 251) as u8).collect();
    for (mode, url, expected, target) in [
        (RelayMode::Complete(large.clone()), "http://forms.test/process", large.as_slice(), "forms.test:80"),
        (RelayMode::Https(origin), "https://verified.https.test/process", b"secure".as_slice(), "verified.https.test:443"),
        (RelayMode::Https(h2), "https://verified.https.test/process-h2", b"multiplexed".as_slice(), "verified.https.test:443"),
    ] {
        let mut relay = spawn_relay(mode);
        let mut worker = spawn(relay.address());
        let response = smol::block_on(worker.fetch(url, Deadline::after(Duration::from_secs(5)).unwrap())).unwrap();
        assert_eq!(response.body, expected);
        assert_eq!(response.status, 200);
        assert_eq!(*relay.observations().connect_target.lock().unwrap(), target);
        if expected == b"secure" {
            let cookies: Vec<_> = response.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"set-cookie"))
                .map(|(_, value)| value.as_slice()).collect();
            assert_eq!(cookies, [b"a=1", b"b=2"]);
        }
        assert!(worker.close().unwrap().success());
        relay.stop_and_join();
        assert_eq!(relay.counter().active(), 0);
    }
}

#[test]
fn document_context_sets_the_headers_seen_by_http1_and_h2_origins() {
    let mut h2 = HttpsOrigin::new(OriginScript::H2Respond { body: b"page".to_vec(), closing: Closing::CloseNotify });
    h2.alpn = vec![b"h2".to_vec()];
    for (mode, url, protocol, language) in [
        (RelayMode::Complete(b"page".to_vec()), "http://forms.test/context", "http/1.1", ""),
        (RelayMode::Https(h2), "https://verified.https.test/context", "h2", "es-AR,es;q=0.8"),
    ] {
        let mut relay = spawn_relay(mode);
        let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
        command.arg("--network-role").arg(relay.address().to_string()).arg("--bootstrap-anchor");
        let headers = NetworkContextHeaders { user_agent: "context-client/1".into(), accept_language: language.into() };
        let role = NetworkRole::spawn_with_context(command, ROOT, "basic,digest", &headers).unwrap();
        let service = NavigationService::start_with_network_role(SocketAddr::from(([127, 0, 0, 1], 0)), role).unwrap();
        check_navigation(&format!("http://{}", service.endpoint().local_addr()), url, protocol);
        drop(service);
        relay.stop_and_join();
        if protocol == "h2" {
            let observed = relay.observations().h2.headers.lock().unwrap();
            let frame = observed.as_ref().unwrap();
            let fields = h2::decode_headers(&frame.payload, frame.flags).unwrap();
            assert!(fields.iter().any(|(key, value)| key == "user-agent" && value == &headers.user_agent));
            assert!(fields.iter().any(|(key, value)| key == "accept-language" && value == language));
        } else {
            let observed = relay.observations().request.lock().unwrap();
            assert!(observed.contains("\r\nUser-Agent: context-client/1\r\n"));
            assert!(!observed.to_ascii_lowercase().contains("\r\naccept-language:"));
        }
    }
}

#[test]
fn the_network_role_reports_relay_refusal_without_contacting_the_origin() {
    use rustix::net::{self, AddressFamily, SocketType, ipproto};

    let origin = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    origin.set_nonblocking(true).unwrap();
    let target = format!("http://{}/never", origin.local_addr().unwrap());
    let socket = net::socket(AddressFamily::INET, SocketType::STREAM, Some(ipproto::TCP)).unwrap();
    net::bind(&socket, &SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
    let refusing_relay = std::net::TcpListener::from(socket);
    let mut worker = spawn(refusing_relay.local_addr().unwrap());

    let result = smol::block_on(worker.fetch(&target, Deadline::after(Duration::from_secs(5)).unwrap()));
    assert!(matches!(result, Err(RequestError::Network(code))
        if code == socks_egress::NetError::ProxyConnectionFailed.code()), "{result:?}");
    assert_eq!(origin.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    assert!(worker.close().unwrap().success());
}

#[test]
fn the_network_role_propagates_certificate_rejection() {
    let origin = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let mut worker = spawn(relay.address());
    let result = smol::block_on(worker.fetch("https://wrong-host.test/certificate", Deadline::after(Duration::from_secs(5)).unwrap()));
    assert!(matches!(result, Err(RequestError::Network(-200))), "{result:?}");
    assert!(worker.close().unwrap().success());
    relay.stop_and_join();
}

#[test]
fn verified_tls_uses_the_brokered_trust_file() {
    for (file, trusted) in [("root.der", true), ("rsa-root.der", false)] {
        let origin = HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nsecure".to_vec(),
            closing: Closing::CloseNotify,
        });
        let mut relay = spawn_relay(RelayMode::Https(origin));
        let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
        command.args(["--network-role", &relay.address().to_string(), "--bootstrap-anchor"]);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("data").join(file);
        let mut worker = NetworkRole::spawn_with_network_files(command, &path, "basic,digest",
            &NetworkContextHeaders::default(), &[]).unwrap();
        let result = smol::block_on(worker.fetch("https://verified.https.test/broker", Deadline::after(Duration::from_secs(5)).unwrap()));
        if trusted { assert_eq!(result.unwrap().body, b"secure"); }
        else { assert!(matches!(result, Err(RequestError::Network(-202))), "{result:?}"); }
        assert!(worker.close().unwrap().success());
        relay.stop_and_join();
    }
}

#[test]
fn the_execed_network_role_uses_the_anchor_sent_by_its_parent() {
    let origin = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let mut worker = spawn_with_anchor(relay.address(), include_bytes!("../data/rsa-root.der"));
    let result = smol::block_on(worker.fetch("https://verified.https.test/bootstrap", Deadline::after(Duration::from_secs(5)).unwrap()));
    assert!(matches!(result, Err(RequestError::Network(-202))), "{result:?}");
    assert!(worker.close().unwrap().success());
    relay.stop_and_join();
}

#[test]
fn the_execed_network_role_receives_managed_ca_certificates() {
    use asm_headless_fetch::test_support::Credential;

    for (credential, managed, expected) in [
        (Credential::Ec, true, true), (Credential::Rsa, true, true), (Credential::Ec, false, false),
    ] {
        let mut origin = HttpsOrigin::new(OriginScript::Respond {
            response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            closing: Closing::CloseNotify,
        });
        origin.credential = credential;
        let mut relay = spawn_relay(RelayMode::Https(origin));
        let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
        command.arg("--network-role").arg(relay.address().to_string()).arg("--bootstrap-anchor");
        let anchors = if managed { vec![ROOT.to_vec(), include_bytes!("../data/rsa-root.der").to_vec()] } else { Vec::new() };
        let mut worker = NetworkRole::spawn_with_managed_ca_certificates(command, include_bytes!("../data/untrusted.der"), &anchors, Some("basic,digest")).unwrap();
        let result = smol::block_on(worker.fetch("https://verified.https.test/managed", Deadline::after(Duration::from_secs(5)).unwrap()));
        if expected { assert_eq!(result.unwrap().body, b"ok"); }
        else { assert!(matches!(result, Err(RequestError::Network(-202))), "{result:?}"); }
        assert!(worker.close().unwrap().success());
        relay.stop_and_join();
    }
}

#[test]
fn network_worker_applies_process_host_policy_before_serving_requests() {
    let field = |status: &str, key: &str| {
        status.lines().find_map(|line| line.strip_prefix(key)).map(str::trim).map(str::to_owned)
    };
    let parent_before = std::fs::read_to_string("/proc/self/status").unwrap();
    let mut relay = spawn_relay(RelayMode::Complete(b"platform witness".to_vec()));
    let mut worker = spawn(relay.address());
    let response = smol::block_on(worker.fetch("http://forms.test/platform", Deadline::after(Duration::from_secs(5)).unwrap())).unwrap();
    assert_eq!(response.body, b"platform witness");
    let child_path = format!("/proc/{}", worker.pid());
    let child = Path::new(&child_path);
    let child_status = std::fs::read_to_string(child.join("status")).unwrap();
    assert_eq!(field(&child_status, "NoNewPrivs:").as_deref(), Some("1"));
    assert_eq!(field(&child_status, "Seccomp:").as_deref(), Some("2"));
    assert_eq!(field(&child_status, "Threads:").as_deref(), Some("1"));
    let ignored = u64::from_str_radix(&field(&child_status, "SigIgn:").unwrap(), 16).unwrap();
    assert_ne!(ignored & (1_u64 << (libc::SIGPIPE - 1)), 0);
    let count = |status: &str| field(status, "Seccomp_filters:").unwrap().parse::<u32>().unwrap();
    assert_eq!(count(&child_status), count(&parent_before) + 1);
    let child_maps = std::fs::read_to_string(child.join("maps")).unwrap();
    let mut links = child_maps.lines().filter(|line| line.ends_with("/memfd:shared-memory-region (deleted)"));
    let fields: Vec<_> = links.next().expect("live network node-link mapping").split_whitespace().collect();
    assert!(links.next().is_none());
    let (start, end) = fields[0].split_once('-').unwrap();
    assert_eq!(usize::from_str_radix(end, 16).unwrap() - usize::from_str_radix(start, 16).unwrap(), 128 * 1024);
    assert_eq!(fields[1], "rw-s");
    let parent_has_link = || std::fs::read_to_string("/proc/self/maps").unwrap().lines().any(|line| {
        line.ends_with("/memfd:shared-memory-region (deleted)") && line.split_whitespace().skip(1).take(4).eq(fields[1..5].iter().copied())
    });
    assert!(parent_has_link());
    let mut epoll_count = 0;
    for fd in std::fs::read_dir(child.join("fd")).unwrap() {
        let fd = fd.unwrap();
        let target = std::fs::read_link(fd.path()).unwrap();
        assert_ne!(target, Path::new("anon_inode:[timerfd]"));
        assert_ne!(target, Path::new("/memfd:manganese-bootstrap (deleted)"));
        assert_ne!(target, Path::new("/memfd:network-anchor (deleted)"));
        assert_ne!(target, Path::new("/memfd:shared-memory-region (deleted)"));
        if target == Path::new("anon_inode:[eventpoll]") {
            let info = std::fs::read_to_string(child.join("fdinfo").join(fd.file_name())).unwrap();
            let flags = u32::from_str_radix(&field(&info, "flags:").unwrap(), 8).unwrap();
            assert_ne!(flags & libc::O_CLOEXEC as u32, 0);
            epoll_count += 1;
        }
    }
    assert_eq!(epoll_count, 1);
    let parent_after = std::fs::read_to_string("/proc/self/status").unwrap();
    assert_eq!(field(&parent_before, "NoNewPrivs:"), field(&parent_after, "NoNewPrivs:"));
    assert_eq!(count(&parent_before), count(&parent_after));
    assert!(worker.close().unwrap().success());
    assert!(!parent_has_link());
    relay.stop_and_join();
}

#[test]
fn the_execed_network_worker_discards_unclaimed_inherited_descriptors() {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    const INHERITED: &str = "MANGANESE_TEST_INHERITED_DESCRIPTOR";
    let device = Path::new("/dev/zero");
    if let Some(number) = std::env::var_os(INHERITED) {
        let number = number.to_str().unwrap().parse::<i32>().unwrap();
        let launcher_fd = format!("/proc/self/fd/{number}");
        assert_eq!(std::fs::read_link(&launcher_fd).unwrap(), device);
        let mut relay = spawn_relay(RelayMode::Complete(b"descriptor witness".to_vec()));
        let mut worker = spawn(relay.address());
        let response = smol::block_on(worker.fetch(
            "http://forms.test/descriptor", Deadline::after(Duration::from_secs(5)).unwrap(),
        )).unwrap();
        assert_eq!(response.body, b"descriptor witness");
        let worker_fd = format!("/proc/{}/fd/{number}", worker.pid());
        assert_eq!(std::fs::read_link(worker_fd).unwrap_err().kind(), std::io::ErrorKind::NotFound);
        assert_eq!(std::fs::read_link(launcher_fd).unwrap(), device);
        assert!(worker.close().unwrap().success());
        relay.stop_and_join();
        return;
    }

    let file = std::fs::File::open(device).unwrap();
    let descriptor = rustix::io::fcntl_dupfd_cloexec(&file, 64).unwrap();
    let number = descriptor.as_raw_fd();
    let mut launcher = Command::new(std::env::current_exe().unwrap());
    launcher
        .args(["--exact", "the_execed_network_worker_discards_unclaimed_inherited_descriptors"])
        .env(INHERITED, number.to_string());
    // SAFETY: the descriptor is held through launch. The child callback only
    // performs fcntl and returns an errno without allocating or locking.
    unsafe {
        launcher.pre_exec(move || {
            if libc::fcntl(number, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let output = launcher.output().unwrap();
    drop(descriptor);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
}

#[test]
fn the_browser_receives_the_network_heads_before_the_body_can_finish() {
    let (head_sent, _origin) = smol::channel::bounded(1);
    let (release, body_wait) = std::sync::mpsc::sync_channel(1);
    let origin = HttpsOrigin::new(OriginScript::DeferredBody {
        partial: b"HTTP/1.1 201 Fine\r\nContent-Length: 2\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n".to_vec(),
        rest: b"ok".to_vec(), head_sent, release: body_wait,
    });
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let mut worker = spawn(relay.address());
    let response = smol::block_on(worker.fetch_with_head("https://verified.https.test/deferred", Deadline::after(Duration::from_secs(5)).unwrap(), |head| {
        assert_eq!(head.status, 201);
        assert_eq!(head.status_text, "Fine");
        assert_eq!(head.protocol, "http/1.1");
        assert_eq!(head.mime_type, "text/plain");
        assert!(head.verified_chain.as_ref().is_some_and(|chain| !chain.is_empty()));
        assert!(head.tls.is_some_and(|tls| tls.version == 0x0304));
        release.send(()).unwrap();
    })).unwrap();
    assert_eq!(response.body, b"ok");
    assert!(worker.close().unwrap().success());
    relay.stop_and_join();
}

#[test]
fn cdp_navigation_commits_the_network_childs_head_before_reading_its_body() {
    let (head_sent, _origin) = smol::channel::bounded(1);
    let (release, body_wait) = std::sync::mpsc::sync_channel(1);
    let first = HttpsOrigin::new(OriginScript::DeferredBody {
        partial: b"HTTP/1.1 201 Fine\r\nContent-Length: 2\r\nContent-Type: text/plain\r\nSet-Cookie: role=witness; Path=/; Secure\r\nConnection: close\r\n\r\n".to_vec(),
        rest: b"ok".to_vec(), head_sent, release: body_wait,
    });
    let second = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nagain".to_vec(),
        closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![first, second]));
    let service = NavigationService::start_with_network_role(SocketAddr::from(([127, 0, 0, 1], 0)), spawn(relay.address())).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/devtools-endpoint/document_network_role.py");
    let child = Command::new("python3").arg("-B").arg(script).arg(format!("http://{}", service.endpoint().local_addr()))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut probe = CdpProbe(child);
    let mut output = String::new();
    BufReader::new(probe.0.stdout.take().unwrap()).read_line(&mut output).unwrap();
    assert_eq!(output.trim(), "head");
    release.send(()).unwrap();
    writeln!(probe.0.stdin.take().unwrap(), "body released").unwrap();
    assert!(probe.0.wait().unwrap().success());
    service.wait_for_shutdown().unwrap();
    let wire = relay.observations().request.lock().unwrap();
    assert!(wire.starts_with("GET /reopen "));
    assert!(wire.contains("\r\nCookie: role=witness\r\n"));
    drop(wire);
    relay.stop_and_join();
}

#[test]
fn closing_a_cdp_target_cancels_the_childs_document_and_reuses_the_role() {
    cancellation::check_cancellation_and_reuse(std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap(), spawn);
}

#[test]
fn a_stalled_cdp_target_does_not_block_another_document_in_the_same_role() {
    let (request_seen, seen) = smol::channel::bounded(1);
    let (observed, closed) = smol::channel::bounded(1);
    let stalled = HttpsOrigin::new(OriginScript::HoldResponse { request_seen, observed });
    let healthy = || HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nworks".to_vec(),
        closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay(RelayMode::HttpsConcurrent(vec![stalled, healthy(), healthy()]));
    let service = NavigationService::start_with_network_role(SocketAddr::from(([127, 0, 0, 1], 0)), spawn(relay.address())).unwrap();
    let endpoint = format!("http://{}", service.endpoint().local_addr());
    let probe = held_target(&endpoint, "https://verified.https.test/stalled");
    assert!(wait_signal(seen));
    check_navigation(&endpoint, "https://verified.https.test/concurrent", "http/1.1");
    assert!(matches!(closed.try_recv(), Err(smol::channel::TryRecvError::Empty)));
    close_target(probe);
    assert!(wait_signal(closed));
    check_navigation(&endpoint, "https://verified.https.test/after-close", "http/1.1");
    drop(service);
    relay.stop_and_join();
}

#[test]
fn process_backed_h2_documents_reuse_the_verified_session_and_close_it() {
    let mut origin = HttpsOrigin::new(OriginScript::H2Idle(b"shared".to_vec()));
    origin.alpn = vec![b"h2".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let service = NavigationService::start_with_network_role(SocketAddr::from(([127, 0, 0, 1], 0)), spawn(relay.address())).unwrap();
    let endpoint = format!("http://{}", service.endpoint().local_addr());
    check_navigation(&endpoint, "https://verified.https.test/first", "h2");
    check_navigation(&endpoint, "https://verified.https.test/second", "h2");
    assert_eq!(*relay.observations().h2.request_streams.lock().unwrap(), [1, 3]);
    drop(service);
    relay.stop_and_join();
    assert!(relay.observations().peer_closed.load(std::sync::atomic::Ordering::SeqCst));
}

#[test]
fn a_cancellation_reaches_the_tls_socket_and_the_process_can_fetch_again() {
    let (hello_seen, hello) = smol::channel::bounded(1);
    let (observed, closed) = smol::channel::bounded(1);
    let stalled = HttpsOrigin::new(OriginScript::StallHandshake { hello_seen, observed });
    let answer = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        closing: Closing::CloseNotify,
    });
    let mut relay = spawn_relay(RelayMode::HttpsSequence(vec![stalled, answer]));
    let mut worker = spawn(relay.address());
    let (trigger, deadline) = Deadline::controlled();
    smol::block_on(async {
        let exercise = async {
            let fetch = worker.fetch("https://verified.https.test/stalled", deadline);
            let cancel = async { hello.recv().await.unwrap(); trigger.fire(Duration::ZERO).unwrap(); };
            let (result, ()) = smol::future::zip(fetch, cancel).await;
            assert!(matches!(result, Err(RequestError::Cancelled)));
            closed.recv().await.unwrap();
        };
        smol::future::or(exercise, async { smol::Timer::after(Duration::from_secs(8)).await; panic!("role did not close the stalled TLS connection") }).await;
        let response = worker.fetch("https://verified.https.test/again", Deadline::after(Duration::from_secs(5)).unwrap()).await.unwrap();
        assert_eq!(response.body, b"ok");
    });
    assert!(worker.close().unwrap().success());
    relay.stop_and_join();
}

fn start_transferred_fetcher(relay: SocketAddr) -> (UnixStream, services::ProcessGuard, services::NodeLinkMemory, services::RouterState) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_network-role-witness"));
    command.args(["--network-role", &relay.to_string(), "--bootstrap-anchor"]);
    let (channel, guard) = services::NetworkProcess::spawn_with_bootstrap(command, ROOT).unwrap().into_parts();
    let (mut socket, link) = channel.into_linked_stream();
    let link = link.unwrap();
    let state = link.allocate_router_state().unwrap();
    assert_eq!(state.offset(), 1088);
    state.mark_stable();
    assert!(!state.both_sides_stable());
    socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    socket.write_all(include_bytes!("../../services/tests/data/hydrogen-first-broker-parcel.bin")).unwrap();
    let transfer = state.reserve_transfer().unwrap();
    socket.write_all(include_bytes!("../../services/tests/data/hydrogen-factory-create-fetcher.bin")).unwrap();
    transfer.sent();
    (socket, guard, link, state)
}

#[test]
fn transferred_fetcher_answers_queued_and_central_pings() {
    let (mut socket, guard, link, state) = start_transferred_fetcher("127.0.0.1:1".parse().unwrap());
    let mut ping = *include_bytes!("../../services/tests/data/hydrogen-fetcher-first-request.bin");
    for sequence in 0u64..2 {
        if sequence == 1 {
            ping[24..32].copy_from_slice(&3u64.to_le_bytes());
            ping[48..56].copy_from_slice(&13u64.to_le_bytes());
            ping[56..64].copy_from_slice(&1u64.to_le_bytes());
        }
        let request_id = 419 + sequence;
        ping[144..152].copy_from_slice(&request_id.to_le_bytes());
        socket.write_all(&ping).unwrap();
        let mut header = [0; services::parcel::HEADER_BYTES];
        socket.read_exact(&mut header).unwrap();
        let reply = services::parcel::InlineParcel::decode(&header).unwrap();
        assert_eq!((reply.sublink, reply.node_sequence, reply.parcel_sequence, reply.payload_len), (13, sequence, sequence, 64));
        let mut payload = [0; 64];
        socket.read_exact(&mut payload).unwrap();
        assert!(state.both_sides_stable());
        assert_eq!(payload[..16], ping[120..136]);
        assert_eq!(payload[16..20], 2u32.to_le_bytes());
        assert_eq!(payload[24..32], request_id.to_le_bytes());
        assert_eq!(payload[32..40], 24u64.to_le_bytes());
        assert_eq!(payload[56..], 8u64.to_le_bytes());
    }
    fetch_on_initial_portal(&mut socket, 4, 2);
    ping[24..32].copy_from_slice(&5u64.to_le_bytes());
    ping[48..56].copy_from_slice(&14u64.to_le_bytes());
    ping[56..64].copy_from_slice(&2u64.to_le_bytes());
    socket.write_all(&ping).unwrap();
    assert_eq!(socket.read_exact(&mut [0]).unwrap_err().kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(!guard.finish().unwrap().success());
    drop(state);
    let recycled = link.allocate_router_state().unwrap();
    assert_eq!(recycled.offset(), 1088);
    assert!(!recycled.both_sides_stable());
}


fn fetch_on_initial_portal(socket: &mut UnixStream, request_node: u64, response_node: u64) {
    let fetch = br#"{"Fetch":{"id":73,"url":"invalid","parameters":"Raw","trace":false}}"#;
    let request = services::parcel::InlineParcel { sublink: 1, node_sequence: request_node, parcel_sequence: 1, payload_len: fetch.len() };
    socket.write_all(&request.header().unwrap()).unwrap();
    socket.write_all(fetch).unwrap();
    socket.write_all(&[0; 7][..request.padding()]).unwrap();
    let mut header = [0; services::parcel::HEADER_BYTES];
    socket.read_exact(&mut header).unwrap();
    let reply = services::parcel::InlineParcel::decode(&header).unwrap();
    assert_eq!((reply.sublink, reply.node_sequence, reply.parcel_sequence), (1, response_node, 0));
    let mut bytes = vec![0; reply.payload_len + reply.padding()];
    socket.read_exact(&mut bytes).unwrap();
    let failure: serde_json_lenient::Value = serde_json_lenient::from_slice(&bytes[..reply.payload_len]).unwrap();
    assert_eq!(failure["Failed"]["id"], 73);
}

#[test]
fn a_pending_fetcher_releases_its_unstable_block_on_worker_close() {
    let (mut socket, guard, link, state) = start_transferred_fetcher("127.0.0.1:1".parse().unwrap());
    fetch_on_initial_portal(&mut socket, 2, 0);
    assert!(!state.both_sides_stable());
    drop(state);
    let other = link.allocate_router_state().unwrap();
    assert_ne!(other.offset(), 1088);
    socket.shutdown(std::net::Shutdown::Write).unwrap();
    assert!(guard.finish().unwrap().success());
    let recycled = link.allocate_router_state().unwrap();
    assert_eq!(recycled.offset(), 1088);
    recycled.mark_stable();
    assert!(!recycled.both_sides_stable());
}

#[test]
fn native_network_service_replies_after_binding_its_initial_remotes() {
    let (socket, guard) = replay_network_startup(None, None, "127.0.0.1:1".parse().unwrap());
    socket.shutdown(std::net::Shutdown::Write).unwrap();
    assert!(guard.finish().unwrap().success());
}

#[test]
fn brokered_netlog_is_open_only_in_the_worker() {
    let root = std::env::temp_dir().canonicalize().unwrap().join(format!("netlog-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("network.json");
    let mut worker = spawn("127.0.0.1:1".parse().unwrap());
    worker.start_net_log(&path, [("name".into(), "Manganese".into())].into()).unwrap();
    let holds = |pid| std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap()
        .flatten().any(|entry| std::fs::read_link(entry.path()).as_ref().ok() == Some(&path));
    assert!(holds(worker.pid()));
    assert!(!holds(std::process::id()));
    let other = root.join("other.json");
    assert!(worker.start_net_log(&other, Default::default()).is_err());
    assert!(!other.exists());
    assert!(worker.log_verifier_event(&[]).is_err());
    for event in [include_bytes!("../../services/tests/data/hydrogen-netlog-entry-begin.bin"),
                  include_bytes!("../../services/tests/data/hydrogen-netlog-entry-end.bin")] {
        worker.log_verifier_event(&event[120..]).unwrap();
    }
    assert!(worker.close().unwrap().success());
    let log: serde_json_lenient::Value = serde_json_lenient::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(log["constants"]["clientInfo"]["name"], "Manganese");
    let events: serde_json_lenient::Value = serde_json_lenient::from_slice(include_bytes!("../../services/tests/data/hydrogen-netlog-verifier-events.json")).unwrap();
    assert_eq!(log["events"], events);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_network_service_writes_proxied_events_to_the_granted_file() {
    use std::io::{Seek, SeekFrom};
    let mut file = std::fs::File::from(rustix::fs::memfd_create("netlog", rustix::fs::MemfdFlags::CLOEXEC).unwrap());
    let capture = std::env::var_os("MANGANESE_NETLOG_CAPTURE").map(std::path::PathBuf::from);
    let (socket, guard) = replay_network_startup(Some(&file), capture.as_deref(), "127.0.0.1:1".parse().unwrap());
    socket.shutdown(std::net::Shutdown::Write).unwrap();
    assert!(guard.finish().unwrap().success());
    file.seek(SeekFrom::Start(0)).unwrap();
    let log: serde_json_lenient::Value = serde_json_lenient::from_reader(file).unwrap();
    let events: serde_json_lenient::Value = serde_json_lenient::from_slice(include_bytes!("../../services/tests/data/hydrogen-netlog-verifier-events.json")).unwrap();
    if let Some(capture) = capture {
        let reference: serde_json_lenient::Value = serde_json_lenient::from_reader(std::fs::File::open(capture.join("profile/events.json")).unwrap()).unwrap();
        let begin = std::fs::read(capture.join("add-entry-begin.bin")).unwrap();
        let id = i32::from_le_bytes(begin[228..232].try_into().unwrap());
        let events: Vec<_> = reference["events"].as_array().unwrap().iter().filter(|e| e["source"]["id"] == id && e["type"] == 497).collect();
        assert_eq!(events.len(), 2);
        assert_eq!(log["events"], serde_json_lenient::json!(events));
        assert_eq!(log["constants"]["clientInfo"], reference["constants"]["clientInfo"]);
    } else {
        assert_eq!(log["events"], events);
    }
    assert_eq!(log["constants"]["clientInfo"]["name"], "Chromium");
    assert_eq!(log["constants"]["logCaptureMode"], "Default");
}

fn replay_network_startup(output: Option<&std::fs::File>, capture: Option<&Path>, relay: SocketAddr) -> (UnixStream, services::ProcessGuard) {
    let (mut socket, guard, link, histogram) = start_transferred_fetcher(relay);
    socket.write_all(include_bytes!("../../services/tests/data/hydrogen-fetcher-first-request.bin")).unwrap();
    let mut pong = [0; services::parcel::HEADER_BYTES + 64];
    socket.read_exact(&mut pong).unwrap();
    assert!(histogram.both_sides_stable());

    let state = link.allocate_router_state().unwrap();
    let observer = link.allocate_router_state().unwrap();
    let resolver = link.allocate_router_state().unwrap();
    let manager = link.allocate_router_state().unwrap();
    for block in [&state, &observer, &resolver, &manager] { block.mark_stable(); }
    let receiver = state.reserve_transfer().unwrap();
    socket.write_all(include_bytes!("../../services/tests/data/hydrogen-bind-network-service.bin")).unwrap();
    receiver.sent();
    let default_observer = observer.reserve_transfer().unwrap();
    let system_resolver = resolver.reserve_transfer().unwrap();
    socket.write_all(include_bytes!("../../services/tests/data/hydrogen-network-set-params.bin")).unwrap();
    default_observer.sent();
    system_resolver.sent();
    let receiver = manager.reserve_transfer().unwrap();
    socket.write_all(include_bytes!("../../services/tests/data/hydrogen-get-network-change-manager.bin")).unwrap();
    receiver.sent();
    socket.write_all(include_bytes!("../../services/tests/data/hydrogen-bind-interface-change-listener.bin")).unwrap();
    let mut query = *include_bytes!("../../services/tests/data/hydrogen-network-query-version.bin");
    query[144..152].copy_from_slice(&456u64.to_le_bytes());
    socket.write_all(&query).unwrap();
    let mut header = [0; services::parcel::HEADER_BYTES];
    socket.read_exact(&mut header).unwrap();
    let reply = services::parcel::InlineParcel::decode(&header).unwrap();
    assert_eq!((reply.sublink, reply.node_sequence, reply.parcel_sequence, reply.payload_len), (15, 1, 0, 96));
    let mut payload = [0; 96];
    socket.read_exact(&mut payload).unwrap();
    assert_eq!(payload[12..20], [255, 255, 255, 255, 2, 0, 0, 0]);
    assert_eq!(payload[24..32], 456u64.to_le_bytes());
    assert_eq!(payload[56..64], 24u64.to_le_bytes());
    assert_eq!(payload[64..72], 16u64.to_le_bytes());
    assert_eq!(payload[72..80], 8u64.to_le_bytes());
    assert_eq!(payload[80..88], 16u64.to_le_bytes());
    assert_eq!(payload[88..96], [0; 8]);
    assert!(observer.both_sides_stable() && resolver.both_sides_stable() && manager.both_sides_stable());
    assert!(!state.both_sides_stable());
    let source = link.allocate_router_state().unwrap();
    let sink = link.allocate_router_state().unwrap();
    source.mark_stable();
    sink.mark_stable();
    let source_transfer = source.reserve_transfer().unwrap();
    let sink_transfer = sink.reserve_transfer().unwrap();
    let extra = u64::from(output.is_some());
    if let Some(file) = output {
        use std::mem::MaybeUninit;
        use std::os::fd::AsFd;
        use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
        let mut grant = match capture {
            Some(root) => std::fs::read(root.join("start-netlog.bin")).unwrap(),
            None => include_bytes!("../../services/tests/data/hydrogen-start-netlog.bin").to_vec(),
        };
        grant[24..32].copy_from_slice(&8u64.to_le_bytes());
        grant[48..56].copy_from_slice(&query[48..56]);
        let descriptors = [file.as_fd()];
        let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = SendAncillaryBuffer::new(&mut storage);
        assert!(control.push(SendAncillaryMessage::ScmRights(&descriptors)));
        let sent = sendmsg(&socket, &[std::io::IoSlice::new(&grant[..1])], &mut control, SendFlags::NOSIGNAL).unwrap();
        assert_eq!(sent, 1);
        socket.write_all(&grant[1..]).unwrap();
    }
    let mut attach = *include_bytes!("../../services/tests/data/hydrogen-attach-netlog-proxy.bin");
    let transferred_outgoing = u64::from(output.is_none());
    let routers = u32::from_le_bytes(attach[96..100].try_into().unwrap()) as usize + 24;
    attach[routers + 40..routers + 48].copy_from_slice(&transferred_outgoing.to_le_bytes());
    attach[24..32].copy_from_slice(&(8 + extra).to_le_bytes());
    attach[56..64].copy_from_slice(&(3 + extra).to_le_bytes());
    socket.write_all(&attach).unwrap();
    source_transfer.sent();
    sink_transfer.sent();
    socket.read_exact(&mut header).unwrap();
    let update = services::parcel::InlineParcel::decode(&header).unwrap();
    assert_eq!((update.sublink, update.node_sequence, update.parcel_sequence, update.payload_len), (23, 2, transferred_outgoing, 72));
    let mut modes = [0; 72];
    socket.read_exact(&mut modes).unwrap();
    assert_eq!(modes[12..16], 0x71a32b0fu32.to_le_bytes());
    assert_eq!(modes[16..20], [0; 4]);
    assert_eq!(modes[24..32], [0; 8]);
    assert_eq!(modes[56..64], 16u64.to_le_bytes());
    assert_eq!(modes[64..72], (extra << 1).to_le_bytes());
    assert!(source.both_sides_stable() && sink.both_sides_stable());
    for (sequence, name, captured) in [
        (9u64, "add-entry-begin.bin", include_bytes!("../../services/tests/data/hydrogen-netlog-entry-begin.bin")),
        (10, "add-entry-end.bin", include_bytes!("../../services/tests/data/hydrogen-netlog-entry-end.bin")),
    ] {
        let mut entry = match capture {
            Some(root) => std::fs::read(root.join(name)).unwrap(),
            None => captured.to_vec(),
        };
        entry[56..64].copy_from_slice(&(sequence - 9).to_le_bytes());
        entry[24..32].copy_from_slice(&(sequence + extra).to_le_bytes());
        entry[48..56].copy_from_slice(&25u64.to_le_bytes());
        socket.write_all(&entry).unwrap();
    }
    query[24..32].copy_from_slice(&(11 + extra).to_le_bytes());
    query[56..64].copy_from_slice(&(4 + extra).to_le_bytes());
    query[144..152].copy_from_slice(&457u64.to_le_bytes());
    socket.write_all(&query).unwrap();
    socket.read_exact(&mut header).unwrap();
    let reply = services::parcel::InlineParcel::decode(&header).unwrap();
    assert_eq!((reply.sublink, reply.node_sequence, reply.parcel_sequence, reply.payload_len), (15, 3, 1, 96));
    socket.read_exact(&mut payload).unwrap();
    assert_eq!(payload[24..32], 457u64.to_le_bytes());
    (socket, guard)
}

#[test]
fn native_auth_updates_reach_subsequent_unauthorized_response_heads() {
    let serve = || RelayMode::Replay { response: b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=basic\r\nWWW-Authenticate: Digest realm=digest, nonce=nonce\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(), hold_open: false };
    let mut relay = spawn_relay(RelayMode::Concurrent(vec![serve(), serve()]));
    let (mut socket, guard) = replay_network_startup(None, None, relay.address());
    let mut node = 12u64;
    let mut service_sequence = 5u64;
    let mut send_config = |socket: &mut UnixStream, node: &mut u64, packet: &[u8]| {
        let mut packet = packet.to_vec();
        packet[24..32].copy_from_slice(&node.to_le_bytes());
        packet[48..56].copy_from_slice(&16u64.to_le_bytes());
        packet[56..64].copy_from_slice(&service_sequence.to_le_bytes());
        socket.write_all(&packet).unwrap();
        *node += 1;
        service_sequence += 1;
    };
    send_config(&mut socket, &mut node, include_bytes!("../../services/tests/data/hydrogen-set-up-http-auth.bin"));
    for (i, (prefs, basic, digest)) in [
        (include_bytes!("../../services/tests/data/hydrogen-configure-http-auth-basic.bin"), true, false),
        (include_bytes!("../../services/tests/data/hydrogen-configure-http-auth-digest.bin"), false, true),
    ].into_iter().enumerate() {
        send_config(&mut socket, &mut node, prefs);
        let id = i + 1;
        let fetch = serde_json_lenient::json!({"Fetch":{"id":id, "url":"http://forms.test/auth", "parameters":"Raw", "trace":false}}).to_string();
        let parcel = services::parcel::InlineParcel { sublink: 1, node_sequence: node, parcel_sequence: 2 + i as u64, payload_len: fetch.len() };
        socket.write_all(&parcel.header().unwrap()).unwrap();
        socket.write_all(fetch.as_bytes()).unwrap();
        socket.write_all(&[0; 7][..parcel.padding()]).unwrap();
        node += 1;
        for method in ["Head", "Finished"] {
            let mut header = [0; services::parcel::HEADER_BYTES];
            socket.read_exact(&mut header).unwrap();
            let reply = services::parcel::InlineParcel::decode(&header).unwrap();
            let mut bytes = vec![0; reply.payload_len + reply.padding()];
            socket.read_exact(&mut bytes).unwrap();
            let value: serde_json_lenient::Value = serde_json_lenient::from_slice(&bytes[..reply.payload_len]).unwrap();
            assert_eq!(value[method]["id"], id, "{value}");
            if method == "Head" {
                let head = &value["Head"]["response"];
                assert_eq!(head["head"]["status"], 401);
                assert_eq!(head["auth_preferences"], serde_json_lenient::json!({"basic":basic, "digest":digest, "basic_over_http":true}));
            }
        }
    }
    socket.shutdown(std::net::Shutdown::Write).unwrap();
    assert!(guard.finish().unwrap().success());
    relay.stop_and_join();
}
