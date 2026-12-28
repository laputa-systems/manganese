use devtools_endpoint::launch::HEADLESS_USER_AGENT;
use serde_json::json;

use super::{Client, reply, request, server, wait_for_state, with_peer};

const AGENT: &str = "Network.setUserAgentOverride";

#[test]
fn native_user_agent_policy_covers_both_override_methods_and_new_tabs() {
    let mut client = Client::open_with(&["--user-agent-policy=native-only".as_ref()]);
    let initial = client.initial();
    let created = client.call("", "Target.createTarget", json!({"url":"about:blank"}));
    let other = client.attach(&created["targetId"]);
    for tab in [&initial, &other] {
        for method in [AGENT, "Emulation.setUserAgentOverride"] {
            let response = client.request(tab, method, json!({"userAgent":"replacement","platform":"Other"}));
            assert_eq!(response["error"]["code"], -32000, "{response}");
        }
        assert_eq!(client.eval(tab, "navigator.userAgent")["value"], HEADLESS_USER_AGENT);
        assert_eq!(client.eval(tab, "navigator.platform")["value"], "Linux x86_64");
    }
    client.close();
}

#[test]
fn live_identity_is_page_local_and_validated_before_replacement() {
    let mut client = Client::open();
    let tab = &client.initial();
    let created = client.call("", "Target.createTarget", json!({"url":"about:blank"}));
    let other = &client.attach(&created["targetId"]);
    let agent = |client: &mut Client, id: &str| client.eval(id, "navigator.userAgent")["value"].take();
    assert_eq!(agent(&mut client, tab), HEADLESS_USER_AGENT);
    assert_eq!(client.eval(tab, "var held=navigator, defaults=held.languages; held===navigator && defaults.length===2")["value"], true);
    client.call(tab, AGENT, json!({"userAgent":"Test2","platform":"MacIntel","acceptLanguage":"fr_CA,fr,en-US"}));
    assert_eq!(agent(&mut client, other), HEADLESS_USER_AGENT);
    let check = "held===navigator && held.userAgent==='Test2' && held.platform==='MacIntel' && \
        held.language==='fr-CA' && held.languages.length===3 && held.languages[2]==='en-US' && \
        held.languages!==defaults && defaults[0]==='en-US'";
    assert_eq!(client.eval(tab, check)["value"], true);
    for params in [
        json!({"userAgent":"injected\nmore"}),
        json!({"userAgent":"overlong","acceptLanguage":"x".repeat(129)}),
        json!({"userAgent":"bad","acceptLanguage":"en,,de"}),
        json!({"userAgent":"bad","platform":"x".repeat(257)}),
        json!({"userAgent":"unsupported","userAgentMetadata":{}}),
    ] {
        let result = client.request(tab, AGENT, params);
        assert!(result["error"].is_object(), "{result}");
        assert_eq!(client.eval(tab, check)["value"], true);
    }
    client.call(tab, "Emulation.setUserAgentOverride", json!({"userAgent":""}));
    assert_eq!(agent(&mut client, tab), HEADLESS_USER_AGENT);
    assert_eq!(client.eval(tab, "held.platform==='Linux x86_64' && held.language==='en-US' && held.languages[1]==='en'")["value"], true);
    client.close();
}

#[test]
fn browser_and_page_agree_on_the_identity_from_preloads_through_live_xhr() {
    let listener = server();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    with_peer(move || {
        for (path, agent, language) in [
            ("/page", "Test2", "fr-CA,fr;q=0.9,en-US;q=0.8"),
            ("/app.js", "Test2", "fr-CA,fr;q=0.9,en-US;q=0.8"),
            ("/live", "Reader", "ja,en;q=0.9"),
            ("/next", HEADLESS_USER_AGENT, "en-US,en;q=0.9"),
        ] {
            let (socket, headers) = request(&listener);
            assert!(headers.starts_with(&format!("GET {path} HTTP/1.1\r\n")), "{headers}");
            assert!(headers.contains(&format!("\r\nUser-Agent: {agent}\r\n")), "{headers}");
            assert!(headers.contains(&format!("\r\nAccept-Language: {language}\r\n")), "{headers}");
            assert_eq!(headers.to_ascii_lowercase().contains("\r\nsec-ch-ua:"), agent == HEADLESS_USER_AGENT);
            match path {
                "/page" => reply(socket, "200 OK\r\nContent-Type: text/html", "<!doctype html><script src='/app.js'></script>"),
                "/app.js" => reply(socket, "200 OK\r\nContent-Type: text/javascript",
                    "var state=navigator.userAgent+'|'+navigator.language+'|'+navigator.platform"),
                "/live" => reply(socket, "200 OK\r\nContent-Type: text/plain", "updated"),
                _ => reply(socket, "200 OK\r\nContent-Type: text/html", "<title>next</title>"),
            }
        }
    }, || {
        let mut client = Client::open();
        let tab = &client.initial();
        client.call(tab, super::super::ADD, json!({"source":"var init=navigator.userAgent+'|'+navigator.language+'|'+navigator.platform"}));
        client.call(tab, "Network.enable", json!({}));
        client.call(tab, AGENT, json!({"userAgent":"Test2","acceptLanguage":"fr-CA,fr,en-US","platform":"MacIntel"}));
        let navigation = client.call(tab, "Page.navigate", json!({"url":format!("{origin}/page")}));
        assert!(navigation["loaderId"].is_string(), "{navigation}");
        for read in ["init", "state"] {
            assert_eq!(client.eval(tab, read)["value"], "Test2|fr-CA|MacIntel");
        }
        let event = client.events.iter().find(|e| e["method"] == "Network.requestWillBeSent").unwrap();
        assert_eq!(event["params"]["request"]["headers"]["User-Agent"], "Test2");
        client.call(tab, "Emulation.setUserAgentOverride", json!({"userAgent":"Reader","acceptLanguage":"ja,en"}));
        client.eval(tab, "var x=new XMLHttpRequest();x.open('GET','/live');\
            x.onload=function(){state=this.responseText+'|'+navigator.userAgent+'|'+navigator.language};x.send()");
        wait_for_state(&mut client, tab, "updated|Reader|ja");
        client.call(tab, AGENT, json!({"userAgent":""}));
        let next = client.call(tab, "Page.navigate", json!({"url":format!("{origin}/next")}));
        assert!(next["loaderId"].is_string(), "{next}");
        assert_eq!(client.eval(tab, "init")["value"], format!("{HEADLESS_USER_AGENT}|en-US|Linux x86_64"));
        client.close();
    });
}

#[test]
fn detach_restores_the_next_active_identity_on_the_live_page() {
    let mut client = Client::open();
    let targets = client.call("", "Target.getTargets", json!({}));
    let target = &targets["targetInfos"][0]["targetId"];
    let first = client.attach(target);
    let second = client.attach(target);
    client.call(&first, AGENT, json!({"userAgent":"A","platform":"first"}));
    client.call(&second, AGENT, json!({"userAgent":"B","platform":"second"}));
    client.call(&first, AGENT, json!({"userAgent":"C","platform":"third"}));
    let agent = "navigator.userAgent+'|'+navigator.platform";
    assert_eq!(client.eval(&first, agent)["value"], "B|second");
    client.call(&first, "Page.navigate", json!({"url":"data:text/html,<script>var initial=navigator.userAgent</script>"}));
    assert_eq!(client.eval(&second, "initial")["value"], "B");
    client.call("", "Target.detachFromTarget", json!({"sessionId":second}));
    assert_eq!(client.eval(&first, agent)["value"], "C|third");
    client.call("", "Target.detachFromTarget", json!({"sessionId":first}));
    let next = client.attach(target);
    assert_eq!(client.eval(&next, agent)["value"], format!("{HEADLESS_USER_AGENT}|Linux x86_64"));
    assert_eq!(client.eval(&next, "initial")["value"], "B");
    client.close();
}

#[test]
fn a_redirect_keeps_the_started_request_identity_after_a_live_override() {
    let listener = server();
    let mut client = Client::open();
    let tab = &client.initial();
    super::local_page(&mut client, tab, &listener, "<!doctype html><title>Stock</title>");
    client.call(tab, AGENT, json!({"userAgent":"First","acceptLanguage":"it"}));
    client.eval(tab, "var state='waiting', x=new XMLHttpRequest();x.open('GET','/stock');\
        x.onload=function(){state=this.responseText+'|'+navigator.userAgent};x.send()");
    let (first, headers) = request(&listener);
    assert!(headers.starts_with("GET /stock HTTP/1.1\r\n"), "{headers}");
    assert!(headers.contains("\r\nUser-Agent: First\r\n"), "{headers}");
    client.call(tab, AGENT, json!({"userAgent":"Second","acceptLanguage":"es"}));
    assert_eq!(client.eval(tab, "navigator.language")["value"], "es");
    reply(first, "302 Found\r\nLocation: /inventory", "");
    let (second, headers) = request(&listener);
    assert!(headers.starts_with("GET /inventory HTTP/1.1\r\n"), "{headers}");
    assert!(headers.contains("\r\nUser-Agent: First\r\n"), "{headers}");
    assert!(headers.contains("\r\nAccept-Language: it\r\n"), "{headers}");
    reply(second, "200 OK\r\nContent-Type: text/plain", "here");
    wait_for_state(&mut client, tab, "here|Second");
    client.close();
}
