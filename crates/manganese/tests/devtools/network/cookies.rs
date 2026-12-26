use std::net::{TcpListener, TcpStream};

use base64::Engine as _;
use serde_json::json;

use super::{Client, intercept, reply, request, server, wait_for_state, with_peer};

fn expect(listener: &TcpListener, path: &str, cookies: &[&str]) -> TcpStream {
    let (socket, headers) = request(listener);
    assert!(headers.starts_with(&format!("GET {path} HTTP/1.1\r\n")));
    let mut fields = headers.lines().filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("cookie")).map(|(_, value)| value.trim());
    if !cookies.is_empty() {
        assert_eq!(fields.next().unwrap().split("; ").collect::<Vec<_>>(), cookies, "{path}");
    }
    assert_eq!(fields.next(), None, "{path}");
    socket
}

fn navigate(client: &mut Client, session: &str, url: &str) {
    let result = client.call(session, "Page.navigate", json!({"url":url}));
    assert!(result["loaderId"].is_string(), "{result}");
}

#[test]
fn redirects_parser_resources_and_xhr_share_cookies_across_tabs_until_exit() {
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    with_peer(move || {
        let start = expect(&listener, "/start", &[]);
        reply(start, concat!(
            "302 Found\r\nLocation: /app/home\r\nSet-Cookie: session=one; HttpOnly; SameSite=Strict; Path=/",
            "\r\nSet-Cookie: path=two; Path=/app\r\nSet-Cookie: wrong=domain; Domain=elsewhere.test"
        ), "");
        let home = expect(&listener, "/app/home", &["path=two", "session=one"]);
        reply(home, "200 OK\r\nContent-Type: text/html\r\nSet-Cookie: theme=dark",
            "<!doctype html><link rel=stylesheet href='theme.css'><script src='/app/app.js'></script>");
        let css = expect(&listener, "/app/theme.css", &["path=two", "theme=dark", "session=one"]);
        reply(css, "200 OK\r\nContent-Type: text/css\r\nSet-Cookie: path=gone; Path=/app; Max-Age=0", "body{margin:0}");
        let script = expect(&listener, "/app/app.js", &["theme=dark", "session=one"]);
        reply(script, "200 OK\r\nContent-Type: text/javascript\r\nSet-Cookie: session=two; Path=/; HttpOnly",
            "var state='waiting', r=new XMLHttpRequest();r.onload=function(){state=this.responseText};r.open('GET','/check');r.send()");
        let xhr = expect(&listener, "/check", &["session=two"]);
        reply(xhr, "302 Found\r\nLocation: /app/check\r\nSet-Cookie: auth=x; Path=/app", "");
        let answer = expect(&listener, "/app/check", &["theme=dark", "auth=x", "session=two"]);
        reply(answer, "200 OK\r\nContent-Type: text/plain\r\nSet-Cookie: session=three; HttpOnly; Path=/; Max-Age=120", "received");
        let second = expect(&listener, "/application", &["session=three"]);
        reply(second, "200 OK\r\nContent-Type: text/html", "<title>Second tab</title>");
        let fresh = expect(&listener, "/app/after", &[]);
        reply(fresh, "200 OK\r\nContent-Type: text/html", "<title>New browser</title>");
    }, || {
        let mut client = Client::open();
        let first = &client.initial();
        client.call(first, "Network.enable", json!({}));
        navigate(&mut client, first, &format!("{origin}/start"));
        wait_for_state(&mut client, first, "received");
        let mut responses = 0;
        for event in &client.events {
            if event["method"] == "Network.responseReceived" {
                responses += 1;
                assert_eq!(event["params"]["response"]["protocol"], "http/1.1");
            }
            let raw = event.to_string().to_ascii_lowercase();
            assert!(!raw.contains("session=") && !raw.contains("set-cookie"));
        }
        assert_eq!(responses, 2);
        let created = client.call("", "Target.createTarget", json!({"url":"about:blank"}));
        let second = &client.attach(&created["targetId"]);
        navigate(&mut client, second, &format!("{origin}/application"));
        client.close();
        let mut fresh = Client::open();
        let initial = &fresh.initial();
        navigate(&mut fresh, initial, &format!("{origin}/app/after"));
        fresh.close();
    });
}

#[test]
fn top_level_redirect_selects_the_new_hosts_own_jar_on_every_hop() {
    let listener = server();
    let port = listener.local_addr().unwrap().port();
    with_peer(move || {
        let first = expect(&listener, "/one", &[]);
        reply(first, &format!("302 Found\r\nLocation: http://localhost:{port}/two\r\nSet-Cookie: c=ip; SameSite=Strict"), "");
        let second = expect(&listener, "/two", &[]);
        reply(second, &format!("302 Found\r\nLocation: http://127.0.0.1:{port}/three\r\nSet-Cookie: c=local; SameSite=Strict"), "");
        let third = expect(&listener, "/three", &["c=ip"]);
        reply(third, &format!("302 Found\r\nLocation: http://localhost:{port}/four"), "");
        let final_page = expect(&listener, "/four", &["c=local"]);
        reply(final_page, "200 OK\r\nContent-Type: text/html", "<title>Final</title>");
    }, || {
        let mut client = Client::open();
        let session = &client.initial();
        navigate(&mut client, session, &format!("http://127.0.0.1:{port}/one"));
        assert_eq!(client.eval(session, "document.title")["value"], "Final");
        client.close();
    });
}

#[test]
fn only_accepted_interception_responses_can_set_cookies() {
    let listener = server();
    let url = format!("http://{}/app", listener.local_addr().unwrap());
    let mut client = Client::open();
    let session = &client.initial();
    client.call(session, "Network.enable", json!({}));
    client.call(session, "Fetch.enable", json!({}));
    for (mime, secret) in [("text/html", "allowed"), ("text/plain", "denied")] {
        let result = intercept(&mut client, session, &url, "Fetch.fulfillRequest", json!({
            "responseCode":200, "responseHeaders":[
                {"name":"Content-Type","value":mime},
                {"name":"Set-Cookie","value":format!("c={secret}; HttpOnly")}
            ],
            "body":base64::engine::general_purpose::STANDARD.encode("<title>Menu</title>")
        }));
        assert_eq!(result["loaderId"].is_string(), mime == "text/html", "{result}");
    }
    client.call(session, "Fetch.disable", json!({}));
    with_peer(move || {
        let received = expect(&listener, "/app", &["c=allowed"]);
        reply(received, "200 OK\r\nContent-Type: text/html", "<title>Menu</title>");
    }, || navigate(&mut client, session, &url));
    client.close();
}
