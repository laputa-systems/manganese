use super::{Client, Value, json};

fn navigate(client: &mut Client, session: &str, body: &str) {
    let url = format!("data:text/html,<!doctype html><body style=\"margin:0\">{body}</body>");
    let result = client.call(session, "Page.navigate", json!({"url":url}));
    assert!(result["loaderId"].is_string(), "{result}");
}

fn select(client: &mut Client, session: &str, selector: &str) -> Value {
    let doc = client.call(session, "DOM.getDocument", json!({"depth":0}));
    let id = &doc["root"]["nodeId"];
    let result = client.call(session, "DOM.querySelector", json!({"nodeId":id, "selector":selector}));
    assert_ne!(result["nodeId"], 0);
    result["nodeId"].clone()
}

#[test]
fn the_box_model_and_quads_follow_live_layout_across_viewport_changes() {
    let mut client = Client::open();
    let session = &client.initial();
    let url = "data:text/html,<!doctype html><body><div id=t style=\"margin:11px -12px 1px 3.5px;padding:8px 2px 3.5px 7px;border:2px solid;width:100px;height:21.5px\"></div>";
    client.call(session, "Page.navigate", json!({"url":url}));
    let id = select(&mut client, session, "#t");
    let model = client.call(session, "DOM.getBoxModel", json!({"nodeId":id}));
    assert_eq!(model, json!({"model":{
        "content":[20.5,21,120.5,21,120.5,42.5,20.5,42.5],
        "padding":[13.5,13,122.5,13,122.5,46,13.5,46],
        "border":[11.5,11,124.5,11,124.5,48,11.5,48],
        "margin":[8,0,112.5,0,112.5,49,8,49],
        "width":113,"height":37
    }}));
    let quads = client.call(session, "DOM.getContentQuads", json!({"nodeId":id}));
    assert_eq!(quads["quads"][0], model["model"]["border"]);
    client.call(session, "DOM.scrollIntoViewIfNeeded", json!({"nodeId":id}));
    client.eval(session, "document.getElementById('t').setAttribute('style','width:50vw;height:25vh')");
    let next = client.call(session, "DOM.getBoxModel", json!({"nodeId":id}));
    assert_eq!(next["model"]["content"], json!([8,8,408,8,408,158,8,158]));
    client.call(session, "Emulation.setDeviceMetricsOverride", json!({
        "width":320,"height":200,"deviceScaleFactor":1,"mobile":false
    }));
    let next = client.call(session, "DOM.getBoxModel", json!({"nodeId":id}));
    assert_eq!(next["model"]["content"], json!([8,8,168,8,168,58,8,58]));
    let metrics = client.call(session, "Page.getLayoutMetrics", json!({}));
    assert_eq!(metrics["cssLayoutViewport"], json!({"pageX":0,"pageY":0,"clientWidth":320,"clientHeight":200}));
    assert_eq!(metrics["cssVisualViewport"]["scale"], 1);
    assert_eq!(metrics["contentSize"], json!({"x":0,"y":0,"width":320,"height":200}));
    client.close();
}

#[test]
fn hit_testing_uses_the_requested_css_pixel_and_the_deepest_visible_block() {
    let mut client = Client::open();
    let session = &client.initial();
    navigate(&mut client, session,
        "<div id=parent style=\"width:32px;height:16px\"><div id=t style=\"margin-left:.75px;width:20px;height:10px\"></div></div>");
    let hit = client.call(session, "DOM.getNodeForLocation", json!({"x":0,"y":0}));
    assert!(hit.get("nodeId").is_none());
    assert!(hit["frameId"].is_string());
    let backend = &hit["backendNodeId"];
    let described = client.call(session, "DOM.describeNode", json!({"backendNodeId":backend}));
    assert_eq!(described["node"]["nodeId"], 0);
    assert_eq!(described["node"]["attributes"][1], "t");
    let boxes = client.call(session, "DOM.getBoxModel", json!({"backendNodeId":backend}));
    assert_eq!(boxes["model"]["width"], 20);
    let doc = client.call(session, "DOM.getDocument", json!({"depth":0}));
    client.events.clear();
    let right = client.call(session, "DOM.getNodeForLocation", json!({"x":20,"y":9}));
    assert_eq!(right["backendNodeId"], *backend);
    assert!(right["nodeId"].as_i64().unwrap() > 0);
    assert_eq!(client.events.first().unwrap()["params"]["parentId"], doc["root"]["nodeId"]);
    assert_eq!(client.events.last().unwrap()["params"]["nodes"][0]["nodeId"], right["nodeId"]);
    let parent = client.call(session, "DOM.getNodeForLocation", json!({"x":21,"y":9}));
    let parent = client.call(session, "DOM.getAttributes", json!({"nodeId":parent["nodeId"]}));
    assert_eq!(parent["attributes"][1], "parent");
    let blank = client.call(session, "DOM.getNodeForLocation", json!({"x":400,"y":599}));
    let described = client.call(session, "DOM.describeNode", json!({"nodeId":blank["nodeId"]}));
    assert_eq!(described["node"]["nodeName"], "HTML");
    for (x,y) in [(800,599), (0,600), (-1,0)] {
        assert_eq!(client.request(session, "DOM.getNodeForLocation", json!({"x":x,"y":y}))["error"]["code"], -32000);
    }
    client.close();
}

#[test]
fn hidden_elements_have_no_quads_and_zero_width_elements_still_have_boxes() {
    let mut client = Client::open();
    let session = &client.initial();
    navigate(&mut client, session,
        "<div id=hidden style=\"display:none\"></div><div id=t style=\"width:0;height:10px\"></div>");
    let hidden = select(&mut client, session, "#hidden");
    let hidden = json!({"nodeId":hidden});
    assert_eq!(client.request(session, "DOM.getBoxModel", hidden.clone())["error"]["code"], -32000);
    assert_eq!(client.call(session, "DOM.getContentQuads", hidden), json!({"quads":[]}));
    let id = select(&mut client, session, "#t");
    let model = client.call(session, "DOM.getBoxModel", json!({"nodeId":id}));
    assert_eq!(model["model"]["border"], json!([0,0,0,0,0,10,0,10]));
    assert_eq!(model["model"]["width"], 0);
    client.close();
}
