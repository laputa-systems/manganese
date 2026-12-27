use super::{Client, Value, document, json};

fn events(client: &Client, session: &str) -> Vec<Value> {
    client.events.iter().filter(|event| event["sessionId"] == session
        && event["method"].as_str().is_some_and(|name| name.starts_with("DOM.")))
        .map(|event| json!([event["method"],event["params"]])).collect()
}

#[test]
fn overflow_invalidates_every_attachment_once_then_observation_restarts() {
    let mut client = Client::open();
    let tab = &client.initial();
    let targets = client.call("", "Target.getTargets", json!({}));
    let second = &client.attach(&targets["targetInfos"][0]["targetId"]);
    client.call(tab, "Page.navigate", json!({"url":PAGE}));
    let old = body(&mut client, tab, -1);
    let other = body(&mut client, second, -1);
    client.events.clear();
    let expression = format!("var a=document.getElementById('a'), t=a.firstChild.firstChild; \
        for (var i=0; i<{}; i++) t.data='write'; i", web_protocol::MAX_CHANGES + 1);
    assert_eq!(client.eval(tab, &expression)["value"], web_protocol::MAX_CHANGES + 1);
    for (session, previous) in [(tab, old), (second, other)] {
        assert_eq!(events(&client, session), [json!(["DOM.documentUpdated",{}])]);
        assert_eq!(client.request(session, "DOM.describeNode", json!({"nodeId":previous["nodeId"]}))["error"]["code"], -32000);
    }
    client.eval(tab, "t.data='between'");
    let refreshed = body(&mut client, second, -1);
    let node = &refreshed["children"][0]["children"][0]["children"][0];
    assert_eq!(node["nodeValue"], "between");
    client.events.clear();
    client.eval(tab, "t.data='after'");
    assert!(events(&client, tab).is_empty());
    assert_eq!(events(&client, second), [json!(["DOM.characterDataModified",{"nodeId":node["nodeId"],"characterData":"after"}])]);
    client.close();
}

fn body(client: &mut Client, tab: &str, depth: i32) -> Value {
    document(client, tab, depth)["children"][1]["children"][1].take()
}

const PAGE: &str = "data:text/html,<!doctype html><body> <section id=a><i id=b>word</i><u id=c>other</u></section> <div id=d><b>wait</b></div> ";

#[test]
fn ordered_edits_include_intermediate_values_and_exclude_unchanged_attributes() {
    let mut client = Client::open();
    let tab = &client.initial();
    client.call(tab, "Page.navigate", json!({"url":PAGE}));
    client.call(tab, "DOM.enable", json!({}));
    let doc = body(&mut client, tab, -1);
    let section = &doc["children"][0];
    let node = &section["nodeId"];
    let text = &section["children"][0]["children"][0]["nodeId"];
    client.events.clear();
    client.eval(tab, "var a=document.getElementById('a'), t=document.getElementById('b').firstChild; \
        a.setAttribute('id','a');a.setAttribute('x','1');a.setAttribute('x','1');a.setAttribute('x','2'); \
        a.removeAttribute('no');a.removeAttribute('x');t.data='word';t.data='x';queueMicrotask(()=>t.data='x')");
    assert_eq!(events(&client, tab), [
        json!(["DOM.attributeModified",{"nodeId":node,"name":"x","value":"1"}]),
        json!(["DOM.attributeModified",{"nodeId":node,"name":"x","value":"2"}]),
        json!(["DOM.attributeRemoved",{"nodeId":node,"name":"x"}]),
        json!(["DOM.characterDataModified",{"nodeId":text,"characterData":"word"}]),
        json!(["DOM.characterDataModified",{"nodeId":text,"characterData":"x"}]),
        json!(["DOM.characterDataModified",{"nodeId":text,"characterData":"x"}]),
    ]);
    client.events.clear();
    let thrown = client.call(tab, "Runtime.evaluate", json!({"expression":"a.setAttribute('q','a\"b'); throw 4"}));
    assert_eq!(thrown["exceptionDetails"]["exception"]["value"], 4);
    assert_eq!(events(&client, tab), [json!(["DOM.attributeModified",{"nodeId":node,"name":"q","value":"a\"b"}])]);
    client.call(tab, "DOM.disable", json!({}));
    client.events.clear();
    client.eval(tab, "a.removeAttribute('q')");
    assert!(events(&client, tab).is_empty());
    client.close();
}

#[test]
fn filtering_whitespace_splits_a_single_turn_into_removal_and_insertion() {
    let mut client = Client::open();
    let tab = &client.initial();
    let targets = client.call("", "Target.getTargets", json!({}));
    let all = &client.attach(&targets["targetInfos"][0]["targetId"]);
    client.call(tab, "Page.navigate", json!({"url":PAGE}));
    client.call(all, "DOM.enable", json!({"includeWhitespace":"all"}));
    let filtered = body(&mut client, tab, -1);
    let full = body(&mut client, all, -1);
    let node = &filtered["children"][0]["children"][0];
    let old = &node["children"][0];
    let visible = &full["children"][1]["children"][0]["children"][0];
    client.events.clear();
    client.eval(tab, "var t=document.getElementById('b').firstChild;t.data='';t.data=' ';t.data='y'");
    let filtered = events(&client, tab);
    assert_eq!(filtered.len(), 2, "{filtered:?}");
    assert_eq!(filtered[0], json!(["DOM.childNodeRemoved",{"parentNodeId":node["nodeId"],"nodeId":old["nodeId"]}]));
    let fresh = &filtered[1][1]["node"]["nodeId"];
    assert!(fresh.as_i64().is_some_and(|id| id > 0));
    assert_ne!(*fresh, old["nodeId"]);
    assert_eq!(filtered[1], json!(["DOM.childNodeInserted",{
        "parentNodeId":node["nodeId"],"previousNodeId":0,"node":{
            "nodeId":fresh,"nodeType":3,"backendNodeId":old["backendNodeId"],
            "nodeName":"#text","nodeValue":"y","localName":""
        }
    }]));
    assert_eq!(events(&client, all), ["", " ", "y"].map(|value|
        json!(["DOM.characterDataModified",{"nodeId":visible["nodeId"],"characterData":value}])));
    assert_eq!(client.request(tab, "DOM.describeNode", json!({"nodeId":old["nodeId"]}))["error"]["code"], -32000);
    let described = client.call(tab, "DOM.describeNode", json!({"nodeId":fresh}));
    assert_eq!(described["node"]["nodeValue"], "y");
    client.close();
}

#[test]
fn even_a_move_back_to_the_same_place_replaces_frontend_ids() {
    let mut client = Client::open();
    let tab = &client.initial();
    let peers = client.call("", "Target.getTargets", json!({}));
    let other = &client.attach(&peers["targetInfos"][0]["targetId"]);
    client.call(tab, "Page.navigate", json!({"url":PAGE}));
    let full = body(&mut client, tab, -1);
    let shallow = body(&mut client, other, 3);
    let parent = &full["children"][0];
    let moved = &parent["children"][1];
    let target = &full["children"][1];
    let front = &shallow["children"][0]["nodeId"];
    let dest = &shallow["children"][1]["nodeId"];
    client.events.clear();
    client.eval(tab, "var a=document.getElementById('a'),b=document.getElementById('b'), \
        c=document.getElementById('c'),d=document.getElementById('d'); \
        a.insertBefore(c,b);a.insertBefore(c,b);d.appendChild(c);c.setAttribute('yes','ok');true");
    let log = events(&client, tab);
    assert_eq!(log.len(), 7, "{log:?}");
    let mut last = moved;
    for step in 0..3 {
        let gone = &log[step * 2];
        assert_eq!(gone, &json!(["DOM.childNodeRemoved",{"parentNodeId":parent["nodeId"],"nodeId":last["nodeId"]}]));
        let added = &log[step * 2 + 1];
        assert_eq!(added[0], "DOM.childNodeInserted");
        let params = &added[1];
        if step < 2 {
            assert_eq!(params["parentNodeId"], parent["nodeId"]);
            assert_eq!(params["previousNodeId"], 0);
        } else {
            assert_eq!(params["parentNodeId"], target["nodeId"]);
            assert_eq!(params["previousNodeId"], target["children"][0]["nodeId"]);
        }
        let next = &params["node"];
        assert_eq!(next["attributes"], json!(["id","c"]));
        assert_eq!(next["backendNodeId"], moved["backendNodeId"]);
        assert_eq!(next["children"][0]["backendNodeId"], moved["children"][0]["backendNodeId"]);
        assert_eq!(next["children"][0]["parentId"], next["nodeId"]);
        for old in [&last["nodeId"], &last["children"][0]["nodeId"]] {
            assert_eq!(client.request(tab, "DOM.describeNode", json!({"nodeId":old}))["error"]["code"], -32000);
        }
        last = next;
    }
    assert_eq!(log[6], json!(["DOM.attributeModified",{"nodeId":last["nodeId"],"name":"yes","value":"ok"}]));
    let described = client.call(tab, "DOM.describeNode", json!({"backendNodeId":moved["backendNodeId"]}));
    assert_eq!(described["node"]["nodeId"], last["nodeId"]);
    let count = |node: &Value, total: usize| json!(["DOM.childNodeCountUpdated",{"nodeId":node,"childNodeCount":total}]);
    assert_eq!(events(&client, other), [count(front, 1), count(front, 2), count(front, 1),
        count(front, 2), count(front, 1), count(dest, 2)]);
    client.close();
}
