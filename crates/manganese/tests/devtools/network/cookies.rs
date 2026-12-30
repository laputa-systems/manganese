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
        let mut responses = Vec::new();
        for event in &client.events {
            if event["method"] == "Network.responseReceived" {
                responses.push(event["params"]["type"].as_str().unwrap());
                assert_eq!(event["params"]["response"]["protocol"], "http/1.1");
            }
            let raw = event.to_string().to_ascii_lowercase();
            assert!(!raw.contains("session=") && !raw.contains("set-cookie"));
        }
        assert_eq!(responses, ["Document", "Stylesheet", "Script", "XHR"]);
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

#[test]
fn debugger_cookie_updates_during_a_pause_affect_the_resumed_request() {
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let url = format!("{origin}/app/home");
    with_peer(move || {
        let home = expect(&listener, "/app/home", &["login=paused"]);
        reply(home, "200 OK\r\nContent-Type: text/html\r\nSet-Cookie: visit=here; Path=/app; HttpOnly; SameSite=Lax",
            "<title>Home</title>");
        let next = expect(&listener, "/app/next", &["visit=here"]);
        reply(next, "200 OK\r\nContent-Type: text/html", "<title>Next</title>");
        let last = expect(&listener, "/app/end", &[]);
        reply(last, "200 OK\r\nContent-Type: text/html", "<title>End</title>");
    }, || {
        let mut client = Client::open();
        let session = &client.initial();
        client.call(session, "Network.enable", json!({}));
        client.call(session, "Fetch.enable", json!({}));
        let result = super::intercept_with(&mut client, session, &url, "Fetch.continueRequest", json!({}), |client| {
            assert_eq!(client.call(session, "Network.setCookie", json!({
                "url":url, "name":"login", "value":"paused", "path":"/"
            })), json!({"success":true}));
        });
        assert!(result["loaderId"].is_string(), "{result}");
        client.call(session, "Fetch.disable", json!({}));
        let current = client.call(session, "Network.getCookies", json!({}));
        assert_eq!(current["cookies"].as_array().unwrap().len(), 2);
        let multiple = client.call(session, "Network.getCookies", json!({"urls":[url, url, origin]}));
        assert_eq!(multiple, current);
        let root = client.call(session, "Network.getCookies", json!({"urls":[origin]}));
        assert_eq!(root["cookies"].as_array().unwrap().len(), 1);
        assert_eq!(root["cookies"][0]["name"], "login");
        client.call(session, "Network.deleteCookies", json!({"name":"login","url":url}));
        let stored = client.call("", "Storage.getCookies", json!({}));
        assert_eq!(stored["cookies"].as_array().unwrap().len(), 1);
        let visit = &stored["cookies"][0];
        assert_eq!(visit["name"], "visit");
        assert_eq!(visit["value"], "here");
        assert_eq!(visit["path"], "/app");
        assert_eq!(visit["sameSite"], "Lax");
        assert_eq!(visit["httpOnly"], true);
        assert_eq!(visit["session"], true);
        let created = client.call("", "Target.createTarget", json!({"url":"about:blank"}));
        let second = &client.attach(&created["targetId"]);
        assert_eq!(client.call(second, "Network.getAllCookies", json!({})), stored);
        navigate(&mut client, second, &format!("{origin}/app/next"));
        client.call("", "Storage.clearCookies", json!({}));
        navigate(&mut client, session, &format!("{origin}/app/end"));
        client.close();
    });
}

#[test]
fn debugger_rejects_invalid_cookie_batches_and_contexts_before_writing() {
    let mut client = Client::open();
    let session = &client.initial();
    let good = json!({"name":"user","value":"one","url":"https://app.example.test/"});
    for (target, method, params) in [
        ("", "Storage.setCookies", json!({"cookies":[good,{"name":"bad","value":"x"}]})),
        (session, "Network.setCookies", json!({"cookies":[good,{"name":17,"value":"y"}]})),
        ("", "Storage.setCookies", json!({"cookies":[good],"browserContextId":"missing"})),
        (session, "Storage.getCookies", json!({"browserContextId":"missing"})),
        (session, "Network.setCookie", json!({"name":"bad","value":"x","url":"file:///path"})),
        (session, "Network.setCookies", json!({"cookies":vec![good.clone(); 3001]})),
    ] {
        let error = client.request(target, method, params);
        assert_eq!(error["error"]["code"], -32602, "{method}: {error}");
        assert_eq!(client.call("", "Storage.getCookies", json!({})), json!({"cookies":[]}));
    }
    client.call("", "Storage.setCookies", json!({"cookies":[good]}));
    client.call(session, "Network.setCookies", json!({"cookies":[
        {"name":"shared","value":"yes","domain":".example.test","path":"/","secure":true},
        {"name":"isolated","value":"opaque","url":"https://app.example.test/",
            "partitionKey":{"topLevelSite":"https://elsewhere.test","hasCrossSiteAncestor":true}}
    ]}));
    let all = client.call(session, "Network.getAllCookies", json!({}));
    assert_eq!(all["cookies"].as_array().unwrap().len(), 3);
    assert!(all["cookies"].as_array().unwrap().iter().any(|c| c["name"] == "isolated" &&
        c["partitionKey"] == json!({"topLevelSite":"https://elsewhere.test","hasCrossSiteAncestor":true})));
    for (url, count) in [("https://app.example.test/",2), ("https://other.example.test/",1),
        ("http://app.example.test/",0), ("https://example.test.invalid/",0)] {
        let found = client.call(session, "Network.getCookies", json!({"urls":[url]}));
        assert_eq!(found["cookies"].as_array().unwrap().len(), count, "{url}: {found}");
    }
    client.call(session, "Network.clearBrowserCookies", json!({}));
    assert_eq!(client.call("", "Storage.getCookies", json!({})), json!({"cookies":[]}));
    client.close();
}

#[test]
fn document_cookie_uses_the_final_document_url_during_load_and_live_script() {
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    with_peer(move || {
        reply(expect(&listener, "/redirect", &[]), concat!(
            "302 Found\r\nLocation: /app/home\r\nSet-Cookie: only=private; HttpOnly; Path=/",
            "\r\nSet-Cookie: theme=light; Path=/app"
        ), "");
        reply(expect(&listener, "/app/home", &["theme=light", "only=private"]), "200 OK\r\nContent-Type: text/html",
            "<!doctype html><script src='/app/main.js'></script><script>var parsed=document.cookie</script>");
        reply(expect(&listener, "/app/main.js", &["theme=light", "pre=ok", "only=private"]),
            "200 OK\r\nContent-Type: text/javascript\r\nSet-Cookie: theme=dark; Path=/app",
            "document.cookie='only=public; Path=/';document.cookie='rejected=y; HttpOnly';");
        reply(expect(&listener, "/app/live", &["pre=ok", "theme=dark", "live=x", "only=private"]),
            "200 OK\r\nContent-Type: text/plain\r\nSet-Cookie: answer=y; Path=/app", "ok");
        reply(expect(&listener, "/other", &["only=private"]), "200 OK\r\nContent-Type: text/html", "<body>");
    }, || {
        let mut client = Client::open();
        let first = &client.initial();
        client.call(first, super::super::ADD, json!({"source":"var before=document.cookie;document.cookie='pre=ok';document.cookie='theme=light; Path=/app'"}));
        navigate(&mut client, first, &format!("{origin}/redirect"));
        assert_eq!(client.eval(first, "before")["value"], "theme=light");
        assert_eq!(client.eval(first, "parsed")["value"], "pre=ok; theme=dark");
        let script = concat!(
            "document.cookie='only=; Max-Age=0; Path=/';document.cookie='live=x';",
            "var state='waiting',r=new XMLHttpRequest(); r.open('GET','/app/live');",
            "r.onload=function(){var initial=document.cookie;queueMicrotask(function(){",
            "document.cookie='pre=; Max-Age=0';state=initial+'|'+document.cookie})};r.send()"
        );
        client.eval(first, script);
        wait_for_state(&mut client, first, "pre=ok; theme=dark; live=x; answer=y|theme=dark; live=x; answer=y");
        let created = client.call("", "Target.createTarget", json!({"url":"about:blank"}));
        let second = &client.attach(&created["targetId"]);
        navigate(&mut client, second, &format!("{origin}/other"));
        assert_eq!(client.eval(second, "document.cookie")["value"], "");
        assert_eq!(client.eval(second, "document.cookie='peer=z; Path=/';document.cookie")["value"], "peer=z");
        assert_eq!(client.eval(first, "document.cookie")["value"], "theme=dark; live=x; answer=y; peer=z");
        let all = client.call(first, "Network.getCookies", json!({}));
        let private = all["cookies"].as_array().unwrap().iter().find(|entry| entry["name"] == "only").unwrap();
        assert_eq!(private["value"], "private");
        assert_eq!(private["httpOnly"], true);
        client.call(second, "Network.clearBrowserCookies", json!({}));
        assert_eq!(client.eval(first, "document.cookie")["value"], "");
        client.close();
    });
}

#[test]
fn document_cookie_denies_both_operations_without_a_network_origin() {
    let mut client = Client::open();
    let tab = &client.initial();
    navigate(&mut client, tab, "data:text/html,<body>");
    for operation in ["document.cookie", "document.cookie='a=b'"] {
        let script = format!("try {{{operation}}} catch(e) {{e.name+':'+e.code}}");
        assert_eq!(client.eval(tab, &script)["value"], "SecurityError:18", "{operation}");
    }
    assert_eq!(client.call("", "Storage.getCookies", json!({})), json!({"cookies":[]}));
    client.close();
}

#[test]
fn document_cookie_counts_both_operations_and_resets_the_limit_on_each_turn() {
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    with_peer(move || {
        reply(expect(&listener, "/", &[]), "200 OK\r\nContent-Type: text/html", "<!doctype html>");
    }, || {
        let mut client = Client::open();
        let tab = &client.initial();
        navigate(&mut client, tab, &format!("{origin}/"));
        let limit = "document.cookie='flavor=tea';for(var i=0;i<1022;i++)document.cookie;document.cookie";
        assert_eq!(client.eval(tab, limit)["value"], "flavor=tea");
        let oversized = format!("document.cookie='name={}'", "x".repeat(65532));
        for expression in [format!("{limit};document.cookie='late=hidden'"), oversized] {
            let result = client.request(tab, "Runtime.evaluate", json!({"expression":expression}));
            assert_eq!(result["error"]["code"], -32000, "{result}");
            assert_eq!(result["error"]["message"], "page resource limit exceeded", "{result}");
            assert_eq!(client.eval(tab, "document.cookie")["value"], "flavor=tea");
        }
        assert_eq!(client.eval(tab, "document.cookie='';document.cookie")["value"], "flavor=tea");
        let script = r#"document.cookie='accent=嗨';document.cookie='a=a\r\nb=b';document.cookie"#;
        assert_eq!(client.eval(tab, script)["value"], "flavor=tea; accent=嗨");
        let boundary = format!("document.cookie='name={}';document.cookie", "x".repeat(65531));
        assert_eq!(client.eval(tab, &boundary)["value"], "flavor=tea; accent=嗨");
        client.close();
    });
}

#[test]
fn profile_cookies_survive_restart_session_cookies_do_not() {
    let profile = super::storage::Temp::new("cookies");
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    with_peer(move || {
        reply(expect(&listener, "/seed", &[]), concat!(
            "200 OK\r\nContent-Type: text/html\r\n",
            "Set-Cookie: keep=qualified; Max-Age=3600; HttpOnly; Path=/\r\n",
            "Set-Cookie: temp=one; Path=/\r\n",
            "Set-Cookie: script=visible; Max-Age=3600; Path=/"),
            "<!doctype html><script>document.cookie='js=one; Max-Age=3600; Path=/';var state='seeded'</script>");
        let (socket, headers) = request(&listener);
        assert!(headers.starts_with("GET /check HTTP/1.1\r\n"), "{headers}");
        let sent: Vec<&str> = headers.lines().filter_map(|line| line.split_once(':'))
            .filter(|(name, _)| name.eq_ignore_ascii_case("cookie"))
            .flat_map(|(_, value)| value.trim().split("; ")).collect();
        for expected in ["keep=qualified", "script=visible", "js=one"] {
            assert!(sent.contains(&expected), "{headers}");
        }
        assert!(!sent.iter().any(|cookie| cookie.starts_with("temp=")), "{headers}");
        reply(socket, "200 OK\r\nContent-Type: text/html", "<!doctype html><title>checked</title>");
    }, || {
        let mut client = profile.open();
        let tab = &client.initial();
        navigate(&mut client, tab, &format!("{origin}/seed"));
        wait_for_state(&mut client, tab, "seeded");
        let visible = client.eval(tab, "document.cookie");
        let value = visible["value"].as_str().unwrap_or_default();
        assert!(value.contains("script=visible") && value.contains("js=one"), "{visible}");
        assert!(!value.contains("keep=qualified"), "{visible}");
        client.close();

        let mut client = profile.open();
        let tab = &client.initial();
        navigate(&mut client, tab, &format!("{origin}/check"));
        assert_eq!(client.eval(tab, "document.title")["value"], "checked");
        client.close();
    });
}

#[test]
fn persistent_debugger_batches_enforce_domain_and_session_limits_before_restart() {
    let profile = super::storage::Temp::new("cookie-limits");
    let mut client = profile.open();
    let expires = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 3600;
    for (batch, count, expected) in [(0, 1205, 180), (1, 2200, 2380), (2, 2200, 3000)] {
        let cookies: Vec<_> = (0..count).map(|i| {
            let domain = if batch == 0 { 0 } else { i / 100 };
            json!({"name":format!("cookie{i}"), "value":"saved", "expires":expires,
                "url":format!("https://b{batch}d{domain}.test/")})
        }).collect();
        client.call("", "Storage.setCookies", json!({"cookies":cookies}));
        let saved = client.call("", "Storage.getCookies", json!({}));
        assert_eq!(saved["cookies"].as_array().unwrap().len(), expected);
        client.close();
        client = profile.open();
        let reopened = client.call("", "Storage.getCookies", json!({}));
        assert_eq!(reopened, saved);
    }
    client.close();
}

#[test]
fn debugger_evicts_only_after_the_last_write_and_clears_large_rows_atomically() {
    let profile = super::storage::Temp::new("cookie-clear");
    let mut client = profile.open();
    let expires = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 3600;
    let mut cookies: Vec<_> = (0..192).map(|i| json!({
        "name":format!("cookie{i}"), "value":"saved", "expires":expires, "url":"https://quota.test/"
    })).collect();
    let mut last = cookies.last().unwrap().clone();
    last["expires"] = json!(1);
    cookies.push(last);
    client.call("", "Storage.setCookies", json!({"cookies":cookies}));
    let saved = client.call("", "Storage.getCookies", json!({}));
    assert_eq!(saved["cookies"].as_array().unwrap().len(), 180);
    assert!(!saved["cookies"].as_array().unwrap().iter().any(|row| row["name"] == "cookie191"));
    client.call("", "Storage.clearCookies", json!({}));
    let cookies: Vec<_> = (0..812).map(|i| json!({
        "name":format!("cookie{i}"), "value":"x".repeat(if i < 512 { 1 } else { 3900 }),
        "expires":expires, "url":format!("https://d{}.test/", i / 100)
    })).collect();
    client.call("", "Storage.setCookies", json!({"cookies":cookies}));
    client.call("", "Storage.clearCookies", json!({}));
    assert_eq!(client.call("", "Storage.getCookies", json!({}))["cookies"], json!([]));
    client.close();
    let mut client = profile.open();
    assert_eq!(client.call("", "Storage.getCookies", json!({}))["cookies"], json!([]));
    client.close();
}
