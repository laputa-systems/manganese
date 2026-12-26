use std::io::Write;
use std::net::{TcpListener, TcpStream};

use serde_json::json;

use super::{Client, intercept, reply, request, server, with_peer};

const HTML: &str = "200 OK\r\nContent-Type: text/html\r\nCache-Control: max-age=600";

fn receive(listener: &TcpListener, path: &str, control: Option<&str>) -> TcpStream {
    let (socket, headers) = request(listener);
    assert!(headers.starts_with(&format!("GET {path} HTTP/1.1\r\n")), "{headers}");
    let values = |key: &str| headers.lines().filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case(key)).map(|(_, v)| v.trim()).collect::<Vec<_>>();
    assert_eq!(values("cache-control"), control.into_iter().collect::<Vec<_>>());
    assert_eq!(values("pragma"), control.filter(|v| *v == "no-cache").into_iter().collect::<Vec<_>>());
    socket
}

fn navigate(client: &mut Client, session: &str, url: &str, title: &str) {
    let reply = client.call(session, "Page.navigate", json!({"url":url}));
    assert!(reply["loaderId"].is_string(), "{reply}");
    assert_eq!(client.eval(session, "document.title")["value"], title);
}

#[test]
fn cached_documents_skip_dials_but_keep_bodies_and_respect_reload_modes() {
    let listener = server();
    let url = format!("http://{}/app", listener.local_addr().unwrap());
    with_peer(move || {
        for (path, title, control) in [
            ("/app", "initial", None), ("/app?q", "query", None),
            ("/app", "bypass", Some("no-cache")), ("/app", "reload", Some("max-age=0")),
            ("/app", "forced", Some("no-cache")), ("/app", "cleared", None),
        ] {
            reply(receive(&listener, path, control), HTML, &format!("<title>{title}</title>"));
        }
    }, || {
        let mut client = Client::open();
        let tab = &client.initial();
        client.call(tab, "Network.enable", json!({}));
        navigate(&mut client, tab, &url, "initial");
        navigate(&mut client, tab, &format!("{url}?q"), "query");
        client.events.clear();
        navigate(&mut client, tab, &url, "initial");
        let event = |method| client.events.iter().find(|e| e["method"] == method).unwrap()["params"].clone();
        let id = &event("Network.requestWillBeSent")["requestId"];
        assert_eq!(&event("Network.requestServedFromCache")["requestId"], id);
        let response = event("Network.responseReceived");
        assert_eq!(&response["requestId"], id);
        assert_eq!(response["response"]["fromDiskCache"], false);
        assert_eq!(response["response"]["encodedDataLength"], 0);
        assert_eq!(event("Network.loadingFinished")["encodedDataLength"], 0);
        let body = client.call(tab, "Network.getResponseBody", json!({"requestId":id}));
        assert_eq!(body["body"], "<title>initial</title>");
        client.call(tab, "Network.setCacheDisabled", json!({"cacheDisabled":true}));
        navigate(&mut client, tab, &url, "bypass");
        client.call(tab, "Network.setCacheDisabled", json!({"cacheDisabled":false}));
        navigate(&mut client, tab, &url, "bypass");
        for (ignore, title) in [(false, "reload"), (true, "forced")] {
            client.call(tab, "Page.reload", json!({"ignoreCache":ignore}));
            assert_eq!(client.eval(tab, "document.title")["value"], title);
        }
        navigate(&mut client, tab, &url, "forced");
        client.call(tab, "Network.clearBrowserCache", json!({}));
        navigate(&mut client, tab, &url, "cleared");
        client.close();
    });
}

#[test]
fn parser_and_xhr_reuse_is_shared_across_tabs_and_matches_vary() {
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let html = concat!("<!doctype html><link rel=stylesheet href='/a.css'>",
        "<body><script src='/a.js'></script></body>");
    with_peer(move || {
        for (doc, version, control) in [
            ("/one", "fresh", None), ("/one", "hit", None), ("/two", "other", None),
            ("/two", "disabled", Some("no-cache")), ("/two", "hit", None),
        ] {
            reply(receive(&listener, doc, control), "200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store", html);
            if version == "hit" { continue; }
            let script = "var state='pending';let xhr=new XMLHttpRequest();xhr.open('GET','/stock');\
                xhr.onload=function(){state=this.responseText};xhr.send()";
            for (path, mime, body) in [
                ("/a.css", "text/css", "body{background:red}"),
                ("/a.js", "text/javascript", script),
                ("/stock", "text/plain", version),
            ] {
                let cached = format!("200 OK\r\nContent-Type: {mime}\r\nCache-Control: max-age=300\r\nVary: Referer");
                reply(receive(&listener, path, control), &cached, body);
            }
        }
    }, || {
        let mut client = Client::open();
        let first = &client.initial();
        let created = client.call("", "Target.createTarget", json!({"url":"about:blank"}));
        let second = &client.attach(&created["targetId"]);
        for (tab, doc, state, hits) in [
            (first, "one", "fresh", 0), (second, "one", "fresh", 1),
            (second, "two", "other", 0), (first, "two", "disabled", 0), (second, "two", "disabled", 1),
        ] {
            client.call(tab, "Network.enable", json!({}));
            if tab == first && doc == "two" {
                client.call(tab, "Network.setCacheDisabled", json!({"cacheDisabled":true}));
            }
            client.events.clear();
            let nav = client.call(tab, "Page.navigate", json!({"url":format!("{origin}/{doc}")}));
            assert!(nav["loaderId"].is_string(), "{nav}");
            super::wait_for_state(&mut client, tab, state);
            let cached: Vec<_> = client.events.iter().filter(|e| e["method"] == "Network.requestServedFromCache")
                .map(|e| &e["params"]["requestId"]).collect();
            assert_eq!(cached.len(), 3 * hits, "{doc} {state}");
            for kind in ["Stylesheet", "Script", "XHR"] {
                let request = client.events.iter().find(|e| e["method"] == "Network.requestWillBeSent"
                    && e["params"]["type"] == kind).unwrap_or_else(|| panic!("missing {kind} for {doc}"));
                assert_eq!(request["params"]["loaderId"], nav["loaderId"]);
                assert_eq!(usize::from(cached.contains(&&request["params"]["requestId"])), hits, "{kind}");
            }
        }
        client.close();
    });
}

#[test]
fn intercepted_results_never_replace_a_cached_response_or_skip_the_pause() {
    use base64::Engine as _;

    let listener = server();
    let url = format!("http://{}/doc", listener.local_addr().unwrap());
    with_peer(move || {
        reply(receive(&listener, "/doc", None), HTML, "<title>Live</title>");
    }, || {
        let mut client = Client::open();
        let tab = &client.initial();
        client.call(tab, "Network.enable", json!({}));
        navigate(&mut client, tab, &url, "Live");
        client.call(tab, "Fetch.enable", json!({}));
        let result = intercept(&mut client, tab, &url, "Fetch.fulfillRequest", json!({
            "responseCode":200,"responseHeaders":[
                {"name":"Content-Type","value":"text/html"},{"name":"Cache-Control","value":"max-age=600"}],
            "body":base64::engine::general_purpose::STANDARD.encode("<title>Fake</title>")
        }));
        assert!(result["loaderId"].is_string());
        assert_eq!(client.eval(tab,"document.title")["value"],"Fake");
        let denied = intercept(&mut client, tab, &url, "Fetch.failRequest", json!({"errorReason":"BlockedByClient"}));
        assert_eq!(denied["errorText"], "net::ERR_BLOCKED_BY_CLIENT");
        client.call(tab, "Fetch.disable", json!({}));
        navigate(&mut client, tab, &url, "Live");
        client.close();
    });
}

fn pending_navigation(client: &mut Client, tab: &str, url: &str) -> i32 {
    let id = client.next;
    client.next += 1;
    client.send(&serde_json::to_vec(&json!({
        "sessionId":tab,"id":id,"method":"Page.navigate","params":{"url":url}
    })).unwrap());
    id
}

fn check_committed(client: &mut Client, id: i32) {
    loop {
        let result: serde_json::Value = serde_json::from_slice(&client.receive()).unwrap();
        if result["id"] == id {
            assert!(result["result"]["loaderId"].is_string(), "{result}");
            break;
        }
        assert!(result["method"].is_string(), "{result}");
    }
}

#[test]
fn clearing_while_a_document_is_arriving_prevents_late_repopulation() {
    let listener = server();
    let url = format!("http://{}/app", listener.local_addr().unwrap());
    let mut client = Client::open();
    let tab = &client.initial();
    let id = pending_navigation(&mut client, tab, &url);
    let pending = receive(&listener, "/app", None);
    client.call(tab, "Network.clearBrowserCache", json!({}));
    reply(pending, HTML, "<title>Before</title>");
    check_committed(&mut client, id);
    assert_eq!(client.eval(tab, "document.title")["value"], "Before");
    with_peer(move || {
        reply(receive(&listener, "/app", None), HTML, "<title>After</title>");
    }, || navigate(&mut client, tab, &url, "After"));
    client.close();
}

#[test]
fn cookie_effects_are_never_replayed_and_new_credentials_force_a_miss() {
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let url = format!("{origin}/doc");
    with_peer(move || {
        reply(receive(&listener, "/doc", None),
            &format!("{HTML}\r\nSet-Cookie: token=abc; Path=/other; HttpOnly"), "<title>Anonymous</title>");
        let (authorized, headers) = request(&listener);
        assert!(headers.contains("\r\nCookie: name=ada\r\n"));
        reply(authorized, HTML, "<title>Signed in</title>");
        reply(receive(&listener, "/doc", None), HTML, "<title>Signed out</title>");
    }, || {
        let mut client = Client::open();
        let tab = &client.initial();
        navigate(&mut client, tab, &url, "Anonymous");
        assert_eq!(client.call("", "Storage.getCookies", json!({}))["cookies"][0]["name"], "token");
        client.call(tab, "Network.clearBrowserCookies", json!({}));
        navigate(&mut client, tab, &url, "Anonymous");
        assert_eq!(client.call("", "Storage.getCookies", json!({})), json!({"cookies":[]}));
        client.call(tab, "Network.setCookie", json!({"url":url,"name":"name","value":"ada"}));
        navigate(&mut client, tab, &url, "Signed in");
        navigate(&mut client, tab, &url, "Signed in");
        client.call(tab, "Network.clearBrowserCookies", json!({}));
        navigate(&mut client, tab, &url, "Signed out");
        client.close();
    });
}

const MODIFIED: &str = "Mon, 01 Jan 2024 12:30:00 GMT";

fn conditional(listener: &TcpListener, etag: &str, modified: &str) -> TcpStream {
    let (socket, headers) = request(listener);
    let conditions = headers.lines().filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.to_ascii_lowercase().starts_with("if-"))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.trim())).collect::<Vec<_>>();
    let expected = [("if-none-match", etag), ("if-modified-since", modified)].into_iter()
        .filter(|(_, v)| !v.is_empty()).map(|(name, value)| (name.to_owned(), value)).collect::<Vec<_>>();
    assert_eq!(conditions, expected, "{headers}");
    socket
}

#[test]
fn validation_preserves_the_representation_and_updates_freshness_once() {
    let listener = server();
    let url = format!("http://{}/app", listener.local_addr().unwrap());
    with_peer(move || {
        let head = format!("200 OK\r\nContent-Type: text/html\r\nCache-Control: max-age=0\r\nETag: \"v1\"\r\nLast-Modified: {MODIFIED}");
        reply(conditional(&listener, "", ""), &head, "<title>Original</title>");
        let mut socket = conditional(&listener, "\"v1\"", MODIFIED);
        write!(socket, "HTTP/1.1 304 Not Modified\r\nCache-Control: max-age=600\r\nETag: \"v1\"\r\n\
            Content-Length: 23\r\nSet-Cookie: confirmed=1; Path=/other; HttpOnly\r\n\r\n").unwrap();
        drop(socket);
        let socket = conditional(&listener, "\"v1\"", MODIFIED);
        reply(socket, "304 Not Modified\r\nETag: \"v1\"\r\nCache-Control: no-store", "");
        reply(conditional(&listener, "", ""), &head, "<title>Next</title>");
        reply(conditional(&listener, "", ""), HTML, "<title>Forced</title>");
    }, || {
        let mut client = Client::open();
        let tab = &client.initial();
        client.call(tab, "Network.enable", json!({}));
        navigate(&mut client, tab, &url, "Original");
        client.events.clear();
        navigate(&mut client, tab, &url, "Original");
        assert!(!client.events.iter().any(|e| e["method"] == "Network.requestServedFromCache"));
        let response = &client.events.iter().find(|e| e["method"] == "Network.responseReceived").unwrap()["params"];
        assert_eq!(response["response"]["status"], 200);
        assert_eq!(response["response"]["encodedDataLength"], 0);
        let id = response["requestId"].clone();
        let body = client.call(tab, "Network.getResponseBody", json!({"requestId":id}));
        assert_eq!(body["body"], "<title>Original</title>");
        assert_eq!(client.call("", "Storage.getCookies", json!({}))["cookies"][0]["name"], "confirmed");
        client.call(tab, "Network.clearBrowserCookies", json!({}));
        navigate(&mut client, tab, &url, "Original");
        assert!(client.events.iter().any(|e| e["method"] == "Network.requestServedFromCache"));
        assert_eq!(client.call("", "Storage.getCookies", json!({})), json!({"cookies":[]}));
        client.call(tab, "Page.reload", json!({}));
        assert_eq!(client.eval(tab, "document.title")["value"], "Original");
        navigate(&mut client, tab, &url, "Next");
        client.call(tab, "Page.reload", json!({"ignoreCache":true}));
        assert_eq!(client.eval(tab, "document.title")["value"], "Forced");
        client.close();
    });
}

#[test]
fn unrelated_or_vanished_validators_never_reuse_the_old_body() {
    let listener = server();
    let url = format!("http://{}/app", listener.local_addr().unwrap());
    with_peer(move || {
        let date = format!("200 OK\r\nContent-Type: text/html\r\nCache-Control: no-cache\r\nLast-Modified: {MODIFIED}");
        reply(conditional(&listener, "", ""), &date, "<title>Old</title>");
        reply(conditional(&listener, "", MODIFIED), "304 Not Modified\r\nETag: \"new\"\r\nSet-Cookie: bad=1", "");
        reply(conditional(&listener, "", ""), &date, "<title>Replaced</title>");
        reply(conditional(&listener, "", MODIFIED), "304 Not Modified", "");
        reply(conditional(&listener, "", ""), HTML, "<title>Newest</title>");
    }, || {
        let mut client = Client::open();
        let tab = &client.initial();
        for title in ["Old", "Replaced", "Newest"] { navigate(&mut client, tab, &url, title); }
        assert_eq!(client.call("", "Storage.getCookies", json!({})), json!({"cookies":[]}));
        client.close();
    });
}

#[test]
fn clearing_while_validating_requires_an_unconditional_retry() {
    let listener = server();
    let url = format!("http://{}/app", listener.local_addr().unwrap());
    let mut client = Client::open();
    let tab = &client.initial();
    with_peer(|| {
        let head = "200 OK\r\nContent-Type: text/html\r\nCache-Control: max-age=0\r\nETag: W/\"before\"";
        reply(conditional(&listener, "", ""), head, "<title>Old</title>");
    }, || navigate(&mut client, tab, &url, "Old"));
    let id = pending_navigation(&mut client, tab, &url);
    let pending = conditional(&listener, "W/\"before\"", "");
    client.call(tab, "Network.clearBrowserCache", json!({}));
    client.call(tab, "Network.setCookie", json!({"url":url, "name":"user", "value":"new"}));
    reply(pending, "304 Not Modified\r\nETag: W/\"before\"\r\nSet-Cookie: stale=1", "");
    let (retry, headers) = request(&listener);
    assert!(!headers.to_ascii_lowercase().contains("\r\nif-"), "{headers}");
    assert!(headers.contains("\r\nCookie: user=new\r\n"), "{headers}");
    reply(retry, HTML, "<title>Unconditional</title>");
    check_committed(&mut client, id);
    assert_eq!(client.eval(tab, "document.title")["value"], "Unconditional");
    let jar = client.call("", "Storage.getCookies", json!({}));
    assert_eq!(jar["cookies"].as_array().unwrap().len(), 1, "{jar}");
    assert_eq!(jar["cookies"][0]["name"], "user");
    with_peer(move || {
        reply(conditional(&listener, "", ""), HTML, "<title>Latest</title>");
    }, || navigate(&mut client, tab, &url, "Latest"));
    client.close();
}
