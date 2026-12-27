#[path = "dom/changes.rs"]
mod changes;

use super::{Client, Value, json};

const DOCUMENT: &str = "data:text/html,<!doctype html><title>DOM</title><body> <div id=t>Hi<!--yo--><b>here</b></div> </body>";

fn document(client: &mut Client, session: &str, depth: i32) -> Value {
    client.call(session, "DOM.getDocument", json!({"depth":depth}))["root"].take()
}

fn select(client: &mut Client, session: &str, node: &Value, selector: &str) -> Value {
    client.call(session, "DOM.querySelector", json!({"nodeId":node,"selector":selector}))["nodeId"].take()
}

#[test]
fn inspection_reads_the_live_tree_and_announces_new_children_to_the_requesting_client() {
    let mut client = Client::open();
    let session = &client.initial();
    client.call(session, "Page.navigate", json!({"url": DOCUMENT}));
    client.call(session, "DOM.enable", json!({}));
    let root = &client.call(session, "DOM.getDocument", json!({}))["root"];
    assert_eq!(root["nodeType"], 9);
    assert_eq!(root["nodeName"], "#document");
    assert_eq!(root["documentURL"], DOCUMENT);
    assert_eq!(root["compatibilityMode"], "NoQuirksMode");
    assert_eq!(root["children"][0]["nodeType"], 10);
    let html = &root["children"][1];
    assert_eq!(html["nodeName"], "HTML");
    assert_eq!(html["localName"], "html");
    assert!(html["frameId"].is_string());
    assert_eq!(html["parentId"], root["nodeId"]);
    let body = &html["children"][1];
    assert_eq!(body["nodeName"], "BODY");
    assert_eq!(body["childNodeCount"], 1);
    assert!(body.get("children").is_none());
    client.eval(session, "document.querySelector = () => { throw 9 }; document.body.getAttribute = () => 'fake'; true");
    client.events.clear();
    let div = select(&mut client, session, &root["nodeId"], "#t");
    let event = client.events.iter().find(|e| e["method"] == "DOM.setChildNodes").unwrap();
    assert_eq!(event["sessionId"], *session);
    assert_eq!(event["params"]["parentId"], body["nodeId"]);
    assert_eq!(event["params"]["nodes"][0]["nodeId"], div);
    let described = &client.call(session, "DOM.describeNode", json!({"nodeId":div,"depth":1}))["node"];
    assert_eq!(described["childNodeCount"], 3);
    assert_eq!(described["children"][0]["nodeValue"], "Hi");
    assert_eq!(described["children"][0]["nodeId"], 0);
    assert_eq!(described["children"][1]["nodeType"], 8);
    assert_eq!(described["children"][1]["nodeValue"], "yo");
    assert_eq!(described["children"][2]["nodeName"], "B");
    assert_eq!(described["attributes"], json!(["id","t"]));
    assert_eq!(select(&mut client, session, &div, "#t"), 0);
    assert_eq!(select(&mut client, session, &div, "title"), 0);
    assert_eq!(client.call(session, "DOM.getOuterHTML", json!({"nodeId":div}))["outerHTML"],
        "<div id=\"t\">Hi<!--yo--><b>here</b></div>");

    client.events.clear();
    client.call(session, "DOM.requestChildNodes", json!({"nodeId":div,"depth":-1}));
    let children = &client.events.iter().find(|e| e["method"] == "DOM.setChildNodes").unwrap()["params"]["nodes"];
    assert_eq!(children[2]["children"][0]["nodeValue"], "here");
    let b = children[2]["nodeId"].clone();
    assert_ne!(b, 0);
    assert_eq!(select(&mut client, session, &div, "b"), b);
    assert_eq!(client.events.iter().filter(|e| e["method"] == "DOM.setChildNodes").count(), 1);
    client.eval(session, "document.getElementById('t').setAttribute('data-answer','x&y')");
    assert_eq!(client.call(session, "DOM.getAttributes", json!({"nodeId":div}))["attributes"],
        json!(["id","t","data-answer","x&y"]));
    let updated = client.call(session, "DOM.getOuterHTML", json!({"backendNodeId":described["backendNodeId"]}));
    assert_eq!(updated["outerHTML"], "<div id=\"t\" data-answer=\"x&amp;y\">Hi<!--yo--><b>here</b></div>");
    client.eval(session, "document.getElementById('t').childNodes[1].data='changed'");
    let updated = client.call(session, "DOM.describeNode", json!({"nodeId":div,"depth":1}));
    assert_eq!(updated["node"]["children"][1]["nodeValue"], "changed");
    assert_eq!(client.call(session, "DOM.getOuterHTML", json!({"nodeId":div}))["outerHTML"],
        "<div id=\"t\" data-answer=\"x&amp;y\">Hi<!--changed--><b>here</b></div>");
    assert_eq!(client.call(session, "Memory.getDOMCounters", json!({})),
        json!({"documents":1,"nodes":14,"jsEventListeners":0}));
    client.close();
}

#[test]
fn bindings_are_private_to_each_attachment_and_backend_ids_expire_on_commit() {
    let mut client = Client::open();
    let session = &client.initial();
    let list = client.call("", "Target.getTargets", json!({}));
    let other = &client.attach(&list["targetInfos"][0]["targetId"]);
    client.call(session, "Page.navigate", json!({"url":DOCUMENT}));
    let root = document(&mut client, session, 0);
    assert_eq!(root["childNodeCount"], 2);
    assert!(root.get("children").is_none());
    let div = select(&mut client, session, &root["nodeId"], "#t");
    assert!(client.events.iter().filter(|e| e["method"] == "DOM.setChildNodes").all(|e| e["sessionId"] == *session));
    let data = client.call(session, "DOM.describeNode", json!({"nodeId":div}));
    let backend = &data["node"]["backendNodeId"];
    let second = document(&mut client, session, -1);
    assert_ne!(second["nodeId"], root["nodeId"]);
    assert_eq!(second["backendNodeId"], root["backendNodeId"]);
    assert_eq!(client.request(session, "DOM.describeNode", json!({"nodeId":div}))["error"]["code"], -32000);
    let current = &second["children"][1]["children"][1]["children"][0];
    assert_eq!(current["backendNodeId"], *backend);
    client.call(other, "DOM.enable", json!({"includeWhitespace":"all"}));
    let full = document(&mut client, other, -1);
    let children = &full["children"][1]["children"][1]["children"];
    assert_eq!(children.as_array().unwrap().len(), 3);
    assert_eq!(children[0]["nodeValue"], " ");
    assert_eq!(children[1]["backendNodeId"], *backend);
    assert_ne!(current["nodeId"], children[1]["nodeId"]);
    assert_eq!(client.request(other, "DOM.getOuterHTML", json!({"nodeId":current["nodeId"]}))["error"]["code"], -32000);
    assert_eq!(client.request(session, "DOM.getAttributes", json!({"nodeId":children[1]["nodeId"]}))["error"]["code"], -32000);
    client.call(other, "DOM.disable", json!({}));
    assert!(client.request(other, "DOM.getAttributes", json!({"nodeId":children[1]["nodeId"]}))["error"].is_object());

    client.events.clear();
    client.call(session, "Page.reload", json!({}));
    let new = document(&mut client, session, 2);
    assert_ne!(new["backendNodeId"], root["backendNodeId"]);
    assert_eq!(client.request(session, "DOM.describeNode", json!({"backendNodeId":backend}))["error"]["code"], -32000);
    assert_eq!(client.request(session, "DOM.describeNode", json!({"nodeId":current["nodeId"]}))["error"]["code"], -32000);
    let updates: Vec<_> = client.events.iter().filter(|e| e["method"] == "DOM.documentUpdated").collect();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["sessionId"], *session);
    client.close();
}

#[test]
fn invalid_dom_requests_leave_bindings_and_the_worker_alive() {
    let mut client = Client::open();
    let session = &client.initial();
    client.call(session, "Page.navigate", json!({"url":DOCUMENT}));
    let root = document(&mut client, session, 0);
    let id = &root["nodeId"];
    for (method, params) in [
        ("DOM.describeNode", json!({"nodeId":id,"backendNodeId":1})),
        ("DOM.describeNode", json!({})),
        ("DOM.getDocument", json!({"depth":-2})),
        ("DOM.enable", json!({"includeWhitespace":"invalid"})),
        ("DOM.requestChildNodes", json!({"nodeId":id,"depth":0})),
        ("DOM.querySelector", json!({"nodeId":id,"selector":"x".repeat(65537)})),
        ("DOM.querySelector", json!({"nodeId":id,"selector":3})),
    ] {
        let response = client.request(session, method, params);
        assert_eq!(response["error"]["code"], -32602, "{method}: {response}");
    }
    for (method, params) in [
        ("DOM.getAttributes", json!({"nodeId":id})),
        ("DOM.querySelector", json!({"nodeId":id,"selector":"["})),
        ("DOM.describeNode", json!({"nodeId":i32::MIN})),
        ("DOM.getOuterHTML", json!({"backendNodeId":i32::MAX})),
    ] {
        let response = client.request(session, method, params);
        assert_eq!(response["error"]["code"], -32000, "{method}: {response}");
    }
    let div = select(&mut client, session, id, "div");
    assert!(div.as_i64().unwrap() > 0);
    assert_eq!(client.eval(session, "document.title")["value"], "DOM");
    client.close();
}

#[test]
fn full_depth_walk_does_not_use_the_browser_stack() {
    let mut client = Client::open();
    let session = &client.initial();
    let url = format!("data:text/html,<!doctype html><body>{}end{}", "<div>".repeat(3000), "</div>".repeat(3000));
    let result = client.call(session, "Page.navigate", json!({"url":url}));
    assert!(result.get("errorText").is_none(), "{result}");
    client.send(&serde_json::to_vec(&json!({
        "id":-1, "sessionId":session, "method":"DOM.getDocument", "params":{"depth":-1},
    })).unwrap());
    loop {
        let reply = String::from_utf8(client.receive()).unwrap();
        if !reply.contains("\"id\":-1") { continue; }
        assert_eq!(reply.matches("\"nodeName\":\"DIV\"").count(), 3000);
        assert!(reply.contains("\"nodeValue\":\"end\""));
        assert_eq!(reply.matches("\"childNodeCount\":1").count(), 3001);
        break;
    }
    assert_eq!(client.eval(session, "1+2")["value"], 3);
    client.close();
}

#[test]
fn heap_metrics_and_explicit_collection_are_local_to_the_target() {
    fn usage(client: &mut Client, session: &str) -> u64 {
        let usage = client.call(session, "Runtime.getHeapUsage", json!({}));
        let used = usage["usedSize"].as_u64().unwrap();
        let allocated = usage["totalSize"].as_u64().unwrap();
        assert!(0 < used && used <= allocated && allocated <= 512 << 20, "{usage}");
        assert_eq!(usage["embedderHeapUsedSize"], 0);
        assert_eq!(usage["backingStorageSize"], 0);
        used
    }

    let mut client = Client::open();
    let first = &client.initial();
    let created = client.call("", "Target.createTarget", json!({"url":"about:blank"}));
    let second = &client.attach(&created["targetId"]);
    let baseline = usage(&mut client, first);
    let other = usage(&mut client, second);
    let grow = "var held=[];for(var i=0;i<1024;i++)held[i]={id:i};held.length";
    assert_eq!(client.eval(first, grow)["value"], 1024);
    let live = usage(&mut client, first);
    assert!(live > baseline + 32768);
    client.eval(first, "var dropped=[];for(var j=0;j<1024;j++)dropped[j]={id:j};dropped=null");
    let released = usage(&mut client, first);
    assert!(released > live + 32768);
    assert_eq!(client.call(first, "HeapProfiler.collectGarbage", json!({})), json!({}));
    assert!(usage(&mut client, first) < released);
    assert_eq!(client.eval(first, "held[1023].id")["value"], 1023);
    let retained = usage(&mut client, first);
    assert!(retained > baseline + 32768);
    client.eval(first, "held=null");
    assert_eq!(client.call(first, "Memory.forciblyPurgeJavaScriptMemory", json!({})), json!({}));
    assert!(usage(&mut client, first) < retained);
    assert_eq!(usage(&mut client, second), other);
    assert_eq!(client.eval(first, "i")["value"], 1024);
    client.close();
}

#[test]
fn counters_follow_listener_identity_once_and_document_replacement() {
    let mut client = Client::open();
    let session = &client.initial();
    let count = |client: &mut Client| client.call(session, "Memory.getDOMCounters", json!({}));
    let body = "data:text/html,<!doctype html><body style='margin:0'> <div id=t style='height:40px'>Tap</div></body>";
    let navigation = client.call(session, "Page.navigate", json!({"url":body}));
    assert!(navigation["loaderId"].is_string(), "{navigation}");
    let baseline = count(&mut client);
    assert_eq!(baseline, json!({"documents":1,"nodes":8,"jsEventListeners":0}));
    client.eval(session, concat!(
        "var taps=0, t=document.getElementById('t');",
        "function hit(){taps++} ",
        "document.addEventListener('click',hit,true);",
        "document.addEventListener('click',hit,true);",
        "t.addEventListener('click',hit,{once:true});",
        "t.addEventListener('click',hit,true)"
    ));
    assert_eq!(count(&mut client), json!({"documents":1,"nodes":8,"jsEventListeners":3}));
    assert_eq!(client.eval(session, "taps")["value"], 0);
    for action in ["mousePressed","mouseReleased"] {
        client.call(session, "Input.dispatchMouseEvent", json!({"type":action,"button":"left","clickCount":1,"x":20,"y":10}));
    }
    assert_eq!(client.eval(session, "taps")["value"], 3);
    assert_eq!(count(&mut client)["jsEventListeners"], 2);
    client.eval(session, "t.removeEventListener('click',hit,true)");
    assert_eq!(count(&mut client)["jsEventListeners"], 1);
    client.call(session, "Page.navigate", json!({"url":body}));
    assert_eq!(count(&mut client), baseline);
    client.close();
}

#[test]
fn window_clicks_observe_the_target_and_retire_once_and_removed_listeners() {
    let mut client = Client::open();
    let session = &client.initial();
    let body = "data:text/html,<!doctype html><body style='margin:0'><div id=t style='height:40px'>Tap</div>";
    client.call(session, "Page.navigate", json!({"url":body}));
    let count = |client: &mut Client| client.call(session, "Memory.getDOMCounters", json!({}))["jsEventListeners"].take();
    let click = |client: &mut Client| {
        for action in ["mousePressed","mouseReleased"] {
            client.call(session, "Input.dispatchMouseEvent", json!({"type":action,"button":"left","clickCount":1,"x":20,"y":10}));
        }
    };
    client.eval(session, concat!(
        "var trace='';",
        "function log(e){trace+=e.target.id} ",
        "window.addEventListener('click',log,true);",
        "window.addEventListener('click',log,true);",
        "window.addEventListener('click',()=>trace+='!',{once:true})"
    ));
    assert_eq!(count(&mut client), 2);
    click(&mut client);
    assert_eq!(client.eval(session, "trace")["value"], "t!");
    assert_eq!(count(&mut client), 1);
    click(&mut client);
    assert_eq!(client.eval(session, "trace")["value"], "t!t");
    client.eval(session, "window.removeEventListener('click',log,true)");
    assert_eq!(count(&mut client), 0);
    click(&mut client);
    assert_eq!(client.eval(session, "trace")["value"], "t!t");
    client.close();
}

#[test]
fn whitespace_filter_retires_only_the_affected_frontend_binding() {
    let mut client = Client::open();
    let session = &client.initial();
    let list = client.call("", "Target.getTargets", json!({}));
    let other = &client.attach(&list["targetInfos"][0]["targetId"]);
    client.call(session, "Page.navigate", json!({"url":DOCUMENT}));
    client.call(other, "DOM.enable", json!({"includeWhitespace":"all"}));
    let root = document(&mut client, session, -1);
    let body = &root["children"][1]["children"][1];
    let div = &body["children"][0];
    let all = document(&mut client, other, -1);
    let space = &all["children"][1]["children"][1]["children"][0];
    let children = json!({"nodeId":body["nodeId"],"depth":1});

    let publish = |client: &mut Client, next: &str| {
        client.eval(session, &format!("document.body.firstChild.data='{next}'"));
        client.call(session, "DOM.requestChildNodes", children.clone());
        let result = client.call(session, "DOM.describeNode", children.clone());
        let nodes = &result["node"]["children"];
        assert_eq!(nodes[1]["nodeId"], div["nodeId"]);
        assert_eq!(nodes[0]["backendNodeId"], space["backendNodeId"]);
        assert_eq!(nodes[0]["nodeValue"], next);
        let id = nodes[0]["nodeId"].as_i64().unwrap();
        assert!(id > 0);
        id
    };
    let first = publish(&mut client, "changed");
    client.eval(session, "document.body.firstChild.data=' '");
    let old = json!({"nodeId":first});
    assert_eq!(client.request(session, "DOM.describeNode", old.clone())["error"]["code"], -32000);
    let kept = client.call(other, "DOM.describeNode", json!({"nodeId":space["nodeId"]}));
    assert_eq!(kept["node"]["nodeValue"], " ");
    assert_ne!(publish(&mut client, "back"), first);
    assert_eq!(client.request(session, "DOM.describeNode", old)["error"]["code"], -32000);
    client.close();
}
