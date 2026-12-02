use std::sync::atomic::Ordering;

use asm_headless_fetch::{Cdp, FetchError, HttpsStreamedRequest, NetLog, StreamingUploadFailure, https_streamed_request_through_traced};
use asm_headless_fetch::test_support::{Closing, HTTPS_URL, HttpsOrigin, OriginScript, RelayMode, fixture_tls, spawn_relay};
use tls_client::NextProto;

#[test]
fn a_streaming_upload_refuses_a_verified_http1_alpn_selection() {
    let mut origin = HttpsOrigin::new(OriginScript::Respond {
        response: b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec(),
        closing: Closing::CloseNotify,
    });
    origin.alpn = vec![b"http/1.1".to_vec()];
    let mut relay = spawn_relay(RelayMode::Https(origin));
    let head = http::Request::post(HTTPS_URL).body(()).expect("a streamed POST request head");
    let mut body = smol::io::Cursor::new(b"unused upload".as_slice());
    let cdp = Cdp::enabled();
    let result = https_streamed_request_through_traced(
        relay.address(), relay.counter().clone(), HttpsStreamedRequest { head, body: &mut body },
        &fixture_tls(), &NetLog::disabled(), &cdp,
    );
    relay.stop_and_join();

    assert_eq!(result.negotiated, Some(Some(NextProto::Http11)));
    assert!(matches!(result.outcome, Err(FetchError::StreamedUpload(StreamingUploadFailure::Alpn))));
    assert_eq!(body.position(), 0);
    assert!(!relay.observations().request_seen.load(Ordering::SeqCst));
    assert_eq!(relay.counter().active(), 0);
    let events = cdp.render();
    assert_eq!(events.len(), 2);
    assert!(events[1].contains(r#""errorText":"net::ERR_ALPN_NEGOTIATION_FAILED""#));
}
