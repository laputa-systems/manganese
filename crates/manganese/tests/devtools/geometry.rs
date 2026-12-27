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
fn an_unknown_element_restyles_a_nested_mix_from_its_parent() {
    let mut client = Client::open();
    let tab = &client.initial();
    navigate(&mut client, tab, concat!(
        "<style>body{margin:0;color:green}x-tile{display:none} ",
        "@supports (background:color-mix(in srgb,red,blue)) { ",
        "x-tile.show{display:block;width:47px;height:23px;",
        "background:color-mix(in srgb,color-mix(in srgb,currentColor,red),red)} } ",
        ".change{color:blue}</style><x-tile></x-tile>",
    ));
    let tile = select(&mut client, tab, "x-tile");
    for (expr, visible, color) in [
        ("1", false, [255; 4]),
        ("document.querySelector('x-tile').className='show'", true, [191,32,0,255]),
        ("document.body.className='change'", true, [191,0,64,255]),
        ("document.querySelector('x-tile').className=''", false, [255; 4]),
    ] {
        client.eval(tab, expr);
        let quads = client.call(tab, "DOM.getContentQuads", json!({"nodeId":tile}));
        assert_eq!(quads["quads"], if visible { json!([[0,0,47,0,47,23,0,23]]) } else { json!([]) });
        super::check_pixels(&mut client, tab, (800, 600), |x, y|
            if x < 47 && y < 23 { color } else { [255; 4] });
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
    assert_eq!(client.request(session, REVEAL, hidden.clone())["error"]["code"], -32000);
    assert_eq!(client.call(session, "DOM.getContentQuads", hidden), json!({"quads":[]}));
    let id = select(&mut client, session, "#t");
    let model = client.call(session, "DOM.getBoxModel", json!({"nodeId":id}));
    assert_eq!(model["model"]["border"], json!([0,0,0,0,0,10,0,10]));
    assert_eq!(model["model"]["width"], 0);
    client.close();
}

const MOUSE: &str = "Input.dispatchMouseEvent";

#[test]
fn mouse_input_tracks_layout_and_drains_each_listener_turn() {
    let mut client = Client::open();
    let session = &client.initial();
    navigate(&mut client, session, concat!(
        "<style>div{height:40px;width:80px}.short{height:8px}</style>",
        "<div id=a></div><div id=b></div><script>",
        "var state=document.readyState;",
        "document.addEventListener('readystatechange',function(){",
        "queueMicrotask(()=>state+=':'+document.readyState)});",
        "document.addEventListener('DOMContentLoaded',function(){state+=':dom-'+document.readyState},{once:true});",
        "window.addEventListener('load',function(){state+=':load-'+document.readyState},{once:true});",
        "document.addEventListener('mousemove',function(e){state+=':move'+e.clientX+','+e.clientY});",
        "document.addEventListener('mousedown',function(e){state+=':down'+e.buttons+e.target.id});",
        "document.addEventListener('mouseup',function(e){queueMicrotask(()=>state+=':up'+e.detail)});",
        "document.addEventListener('click',function(e){if(e.isTrusted){state+=':click'+e.detail+e.target.id;",
        "e.target.className='short'}});",
        "document.addEventListener('dblclick',function(e){state+=':double'+e.detail});</script>"
    ));
    assert_eq!(client.eval(session, "state")["value"], "loading:interactive:dom-interactive:complete:load-complete");
    let a = select(&mut client, session, "#a");
    client.call(session, MOUSE, json!({"type":"mouseMoved","x":12.75,"y":17.1,"button":"none","clickCount":0}));
    client.call(session, MOUSE, json!({"type":"mousePressed","x":12,"y":17,"button":"left","buttons":1,"clickCount":2}));
    client.call(session, MOUSE, json!({"type":"mouseReleased","x":12,"y":17,"button":"left","buttons":0,"clickCount":1}));
    let state = "loading:interactive:dom-interactive:complete:load-complete:move12,17:down1a:up2:click2a:double2";
    assert_eq!(client.eval(session, "state")["value"], state);
    let model = client.call(session, "DOM.getBoxModel", json!({"nodeId":a}));
    assert_eq!(model["model"]["height"], 8);
    client.call(session, MOUSE, json!({"type":"mousePressed","x":12,"y":17,"button":"left"}));
    client.call(session, MOUSE, json!({"type":"mouseReleased","x":12,"y":17,"button":"left","clickCount":1}));
    assert_eq!(client.eval(session, "state")["value"], format!("{state}:down1b:up0"));
    client.close();
}

#[test]
fn rejected_mouse_input_never_starts_a_gesture() {
    let mut client = Client::open();
    let session = &client.initial();
    navigate(&mut client, session,
        "<div style='height:40px'></div><script>var clicks=0;\
        document.addEventListener('mousedown',()=>clicks++);\
        document.addEventListener('click',()=>clicks++)</script>");
    for (params, code) in [
        (json!({"type":"mousePressed","x":5,"button":"left"}), -32602),
        (json!({"type":"mousePressed","x":5,"y":9,"button":"left","clickCount":-1}), -32602),
        (json!({"type":"mousePressed","x":5,"y":9,"button":"left","clickCount":256}), -32602),
        (json!({"type":"mousePressed","x":5,"y":9,"button":"left","modifiers":1,"clickCount":1}), -32000),
        (json!({"type":"mousePressed","x":5,"y":9,"button":"left","pointerType":"pen","clickCount":1}), -32000),
        (json!({"type":"mousePressed","x":5,"y":9,"button":"left","buttons":2}), -32000),
    ] {
        let reply = client.request(session, MOUSE, params);
        assert_eq!(reply["error"]["code"], code, "{reply}");
    }
    client.call(session, MOUSE, json!({"type":"mouseReleased","x":5,"y":9,"button":"left","clickCount":1}));
    assert_eq!(client.eval(session, "clicks")["value"], 0);
    client.close();
}

#[test]
fn inline_quads_and_pointer_targets_follow_fragments_instead_of_union_gaps() {
    let mut client = Client::open();
    let session = &client.initial();
    let url = "data:text/html,<!doctype html><div style='width:70px'>A <span id=s>one <span id=t>two three</span> four</span> end</div>";
    client.call(session, "Page.navigate", json!({"url":url}));
    let root = client.call(session, "DOM.getDocument", json!({"depth":0}));
    let mut lookup = |selector: &str| client.call(session, "DOM.querySelector", json!({
        "nodeId":root["root"]["nodeId"],"selector":selector
    }))["nodeId"].clone();
    let parent = lookup("div");
    let outer = lookup("#s");
    let inner = lookup("#t");
    let html = lookup("html");
    let model = client.call(session, "DOM.getBoxModel", json!({"nodeId":outer}));
    assert_eq!(model["model"]["border"], json!([8,8,50.984375,8,50.984375,96,8,96]));
    assert_eq!(model["model"]["width"], 43);
    assert_eq!(model["model"]["height"], 88);
    let fragments = client.call(session, "DOM.getContentQuads", json!({"nodeId":outer}));
    assert_eq!(fragments["quads"], json!([
        [22.390625,8,50.984375,8,50.984375,30,22.390625,30],
        [8,30,36.046875,30,36.046875,52,8,52],
        [8,52,48.015625,52,48.015625,74,8,74],
        [8,74,39.6875,74,39.6875,96,8,96]
    ]));
    let nested = client.call(session, "DOM.getContentQuads", json!({"nodeId":inner}));
    assert_eq!(nested["quads"], json!([fragments["quads"][1],fragments["quads"][2]]));
    client.eval(session, "var last=''; document.addEventListener('mousemove',function(e){last=e.target.id || e.target.tagName})");
    for (x, y, node, name) in [
        (9,14,&parent,"DIV"), (20,19,&parent,"DIV"), (22,19,&outer,"s"), (32,19,&outer,"s"),
        (37,38,&parent,"DIV"), (45,45,&parent,"DIV"), (9,45,&inner,"t"), (22,60,&inner,"t"),
        (9,75,&outer,"s"), (10,100,&html,"HTML"), (70,95,&parent,"DIV"), (75,580,&html,"HTML"),
    ] {
        let found = client.call(session, "DOM.getNodeForLocation", json!({"x":x,"y":y}));
        assert_eq!(&found["nodeId"], node, "location {x},{y}");
        client.call(session, MOUSE, json!({"type":"mouseMoved","x":x,"y":y}));
        assert_eq!(client.eval(session, "last")["value"], name, "mouse {x},{y}");
    }
    client.close();
}

#[test]
fn wrapped_text_uses_viewport_quads_but_the_document_stays_fixed() {
    let mut client = Client::open();
    let tab = &client.initial();
    navigate(&mut client, tab, "<div style='height:50px'></div>\
        <div style='width:50px'><span>hello world</span></div><div style='height:700px'></div>");
    let doc = client.call(tab, "DOM.getDocument", json!({"depth":-1}));
    let root = &doc["root"];
    let body = &root["children"][1]["children"][1];
    let text = &body["children"][1]["children"][0]["children"][0];
    assert_eq!(text["nodeValue"], "hello world");
    client.call(tab, MOUSE, json!({"type":"mouseWheel","x":8,"y":10,"deltaX":0,"deltaY":40,
        "button":"none","clickCount":0}));
    let args = json!({"nodeId":text["nodeId"]});
    let quads = client.call(tab, "DOM.getContentQuads", args.clone());
    assert_eq!(quads["quads"], json!([
        [0,10,36.859375,10,36.859375,32,0,32],
        [0,32,42.84375,32,42.84375,54,0,54]
    ]));
    let model = client.call(tab, "DOM.getBoxModel", args.clone());
    assert_eq!(model["model"]["width"], 43);
    assert_eq!(model["model"]["height"], 44);
    for edge in ["content", "padding", "border", "margin"] {
        assert_eq!(model["model"][edge], json!([0,10,42.84375,10,42.84375,54,0,54]));
    }
    let document = json!({"nodeId":root["nodeId"]});
    let frame = json!([0,0,800,0,800,600,0,600]);
    assert_eq!(client.call(tab, "DOM.getContentQuads", document.clone())["quads"], json!([frame]));
    assert_eq!(client.call(tab, "DOM.getBoxModel", document)["model"]["border"], frame);
    assert_eq!(client.call(tab, "DOM.getContentQuads", json!({"nodeId":root["children"][0]["nodeId"]}))["quads"], json!([]));
    client.eval(tab, "document.querySelector('span').firstChild.data='hello'");
    assert_eq!(client.call(tab, "DOM.getContentQuads", args)["quads"], json!([quads["quads"][0]]));
    assert_eq!(client.eval(tab, "window.scrollY")["value"], 40);
    client.close();
}

#[test]
fn inspector_quads_follow_individual_text_nodes_and_hard_breaks() {
    let mut client = Client::open();
    let tab = &client.initial();
    navigate(&mut client, tab, "<div style='height:50px'></div>\
        <div><span>foo<span>bar</span> baz<br>cat</span></div><div style='height:700px'></div>");
    client.call(tab, MOUSE, json!({"type":"mouseWheel","x":8,"y":10,"deltaX":0,"deltaY":40,
        "button":"none","clickCount":0}));
    let span = select(&mut client, tab, "span");
    let args = json!({"nodeId":span});
    let quads = client.call(tab, "DOM.getContentQuads", args.clone());
    assert_eq!(quads["quads"], json!([
        [0,10,24.875,10,24.875,32,0,32],
        [24.875,10,50.3125,10,50.3125,32,24.875,32],
        [50.3125,10,80.8125,10,80.8125,32,50.3125,32],
        [80.8125,10,80.8125,10,80.8125,32,80.8125,32],
        [0,32,22.4375,32,22.4375,54,0,54]
    ]));
    let desc = client.call(tab, "DOM.describeNode", json!({"nodeId":span,"depth":2}));
    let children = &desc["node"]["children"];
    let nested = &children[1]["children"][0];
    assert_eq!(nested["nodeValue"], "bar");
    for (i, node) in [&children[0], nested, &children[2], &children[3], &children[4]].iter().enumerate() {
        let query = json!({"backendNodeId":node["backendNodeId"]});
        assert_eq!(client.call(tab, "DOM.getContentQuads", query)["quads"], json!([quads["quads"][i]]));
    }
    assert_eq!(client.call(tab, "DOM.getBoxModel", args)["model"]["border"], json!([0,10,80.8125,10,80.8125,54,0,54]));
    client.close();
}

#[test]
fn collapsed_and_hidden_text_do_not_add_content_quads() {
    let mut client = Client::open();
    let tab = &client.initial();
    client.call(tab, "DOM.enable", json!({"includeWhitespace":"all"}));
    navigate(&mut client, tab, "<div style='height:50px'></div>\
        <div><span>hello <span>     </span> world</span></div>\
        <div style='display:none'>hidden</div><div style='height:700px'></div>");
    client.call(tab, MOUSE, json!({"type":"mouseWheel","x":8,"y":10,"deltaX":0,"deltaY":40,
        "button":"none","clickCount":0}));
    let doc = client.call(tab, "DOM.getDocument", json!({"depth":-1}));
    let body = &doc["root"]["children"][1]["children"][1];
    let span = &body["children"][1]["children"][0];
    let middle = &span["children"][1];
    let collapsed = &middle["children"][0];
    let hidden = &body["children"][2]["children"][0];
    assert_eq!(collapsed["nodeValue"], "     ");
    assert_eq!(hidden["nodeValue"], "hidden");
    let args = json!({"nodeId":span["nodeId"]});
    assert_eq!(client.call(tab, "DOM.getContentQuads", args)["quads"], json!([
        [0,10,41.015625,10,41.015625,32,0,32],
        [41.015625,10,83.859375,10,83.859375,32,41.015625,32]
    ]));
    for node in [middle, collapsed, hidden] {
        let args = json!({"backendNodeId":node["backendNodeId"]});
        assert_eq!(client.call(tab, "DOM.getContentQuads", args)["quads"], json!([]));
    }
    let missing = client.request(tab, "DOM.getBoxModel", json!({"nodeId":hidden["nodeId"]}));
    assert_eq!(missing["error"]["code"], -32000);
    client.close();
}

#[test]
fn viewport_changes_commit_only_when_accepted_and_can_be_cleared() {
    let mut client = Client::open();
    let tab = &client.initial();
    let size = |client: &mut Client| {
        client.call(tab, "Page.getLayoutMetrics", json!({}))["cssContentSize"].take()
    };
    let metric = "Emulation.setDeviceMetricsOverride";
    let defaults = json!({"x":0,"y":0,"width":800,"height":600});
    let small = json!({"x":0,"y":0,"width":207,"height":91});
    navigate(&mut client, tab, "<div>One</div>");
    assert_eq!(size(&mut client), defaults);
    client.call(tab, metric, json!({"width":207,"height":91,"mobile":false,"deviceScaleFactor":1}));
    assert_eq!(size(&mut client), small);
    for settings in [
        json!({"width":101,"height":102,"mobile":true,"deviceScaleFactor":1}),
        json!({"width":10000,"height":10000,"mobile":false,"deviceScaleFactor":1}),
    ] {
        assert_eq!(client.request(tab, metric, settings)["error"]["code"], -32602);
        assert_eq!(size(&mut client), small);
        navigate(&mut client, tab, "<div>Two</div>");
        assert_eq!(size(&mut client), small);
    }
    client.call(tab, "Emulation.clearDeviceMetricsOverride", json!({}));
    assert_eq!(size(&mut client), defaults);
    client.call(tab, "Page.reload", json!({}));
    assert_eq!(size(&mut client), defaults);
    client.close();
}

const METRICS: &str = "Page.getLayoutMetrics";
const REVEAL: &str = "DOM.scrollIntoViewIfNeeded";

#[test]
fn revealing_a_button_moves_pixels_hit_regions_and_quads_together() {
    let mut client = Client::open();
    let tab = &client.initial();
    let other = client.call("", "Target.createTarget", json!({"url":"about:blank"}));
    let other = &client.attach(&other["targetId"]);
    let url = concat!("data:text/html,<!doctype html><body>",
        "<div id=before style='height:708px'></div>",
        "<div id=t style='background:red;width:100px;height:52px'></div>",
        "<div style='height:360px'></div>",
        "<script>var hit='';document.getElementById('t').addEventListener('click',",
        "e=>hit=e.target.id+':'+e.clientX+','+e.clientY)</script>");
    for s in [tab, other] {
        client.call(s, "Page.navigate", json!({"url":url}));
    }
    let id = select(&mut client, tab, "#t");
    let node = json!({"nodeId":id});
    let first = client.call(tab, METRICS, json!({}));
    assert_eq!(first["cssLayoutViewport"], json!({"pageX":0,"pageY":0,"clientWidth":785,"clientHeight":600}));
    assert_eq!(first["cssContentSize"], json!({"x":0,"y":0,"width":785,"height":1136}));
    let model = client.call(tab, "DOM.getBoxModel", node.clone());
    assert_eq!(model["model"]["border"], json!([8,716,108,716,108,768,8,768]));
    let reject = client.request(tab, REVEAL, json!({"nodeId":id,"rect":{"x":0,"y":0,"width":1,"height":1}}));
    assert_eq!(reject["error"]["code"], -32000);
    assert_eq!(client.call(tab, METRICS, json!({})), first);
    client.call(tab, REVEAL, node.clone());
    let scrolled = client.call(tab, METRICS, json!({}));
    for name in ["layoutViewport", "visualViewport", "cssLayoutViewport", "cssVisualViewport"] {
        assert_eq!(scrolled[name]["pageY"], 442, "{name}");
        assert_eq!(scrolled[name]["clientWidth"], 785, "{name}");
    }
    assert_eq!(scrolled["contentSize"], first["cssContentSize"]);
    assert_eq!(client.call(other, METRICS, json!({})), first);
    let expected = json!([8,274,108,274,108,326,8,326]);
    let model = client.call(tab, "DOM.getBoxModel", node.clone());
    assert_eq!(model["model"]["border"], expected);
    let quads = client.call(tab, "DOM.getContentQuads", node.clone());
    assert_eq!(quads["quads"], json!([expected]));
    let capture = client.call(tab, "Page.captureScreenshot", json!({}));
    super::check_png(&capture, (800, 600), |x, y, pixel| {
        if x < 785 {
            let red = (8..108).contains(&x) && (274..326).contains(&y);
            assert_eq!(pixel, if red { [255,0,0,255] } else { [255;4] }, "{x},{y}");
        } else if x == 792 && (y == 100 || y == 400) {
            let shade = if y == 100 { 252 } else { 139 };
            assert_eq!(pixel, [shade, shade, shade, 255]);
        }
    });
    let found = client.call(tab, "DOM.getNodeForLocation", json!({"x":24,"y":300}));
    assert_eq!(found["nodeId"], id);
    client.call(tab, REVEAL, json!({"backendNodeId":found["backendNodeId"]}));
    assert_eq!(client.call(tab, METRICS, json!({})), scrolled);
    for kind in ["mousePressed", "mouseReleased"] {
        client.call(tab, MOUSE, json!({"type":kind,"x":24,"y":300,"button":"left","clickCount":1}));
    }
    assert_eq!(client.eval(tab, "hit")["value"], "t:24,300");
    assert_eq!(client.eval(other, "hit")["value"], "");
    client.eval(tab, "document.getElementById('before').setAttribute('style','display:none')");
    let shrunk = client.call(tab, METRICS, json!({}));
    assert_eq!(shrunk["cssLayoutViewport"], json!({"pageX":0,"pageY":0,"clientWidth":800,"clientHeight":600}));
    assert_eq!(client.call(tab, "DOM.getBoxModel", node)["model"]["border"][1], 8);
    client.close();
}

#[test]
fn both_scroll_offsets_clamp_on_resize_and_reset_on_replacement() {
    let mut client = Client::open();
    let tab = &client.initial();
    let content = concat!("<div style='width:1800px;height:708px'></div>",
        "<div id=t style='background:red;margin-left:950px;height:51px;width:99px'></div>",
        "<div style='height:360px'></div>");
    navigate(&mut client, tab, content);
    let target = select(&mut client, tab, "#t");
    client.call(tab, REVEAL, json!({"nodeId":target}));
    let metrics = client.call(tab, METRICS, json!({}));
    assert_eq!(metrics["cssContentSize"], json!({"x":0,"y":0,"width":1800,"height":1119}));
    assert_eq!(metrics["cssLayoutViewport"], json!({"pageX":607,"pageY":441,"clientWidth":785,"clientHeight":585}));
    let offsets = "scrollX+','+scrollY+','+pageXOffset+','+pageYOffset";
    assert_eq!(client.eval(tab, offsets)["value"], "607,441,607,441");
    let quads = client.call(tab, "DOM.getContentQuads", json!({"nodeId":target}));
    assert_eq!(quads["quads"], json!([[343,267,442,267,442,318,343,318]]));
    for (x, y) in [(791,312), (100,590)] {
        let bar = client.request(tab, "DOM.getNodeForLocation", json!({"x":x,"y":y}));
        assert_eq!(bar["error"]["code"], -32000, "{bar}");
    }
    let hit = client.call(tab, "DOM.getNodeForLocation", json!({"x":343,"y":267}));
    assert_eq!(hit["nodeId"], target);
    client.call(tab, "Emulation.setDeviceMetricsOverride",
        json!({"width":1500,"height":1000,"deviceScaleFactor":1,"mobile":false}));
    let resized = client.call(tab, METRICS, json!({}));
    assert_eq!(resized["cssLayoutViewport"], json!({"pageX":315,"pageY":134,"clientWidth":1485,"clientHeight":985}));
    assert_eq!(client.eval(tab, offsets)["value"], "315,134,315,134");
    let model = client.call(tab, "DOM.getBoxModel", json!({"nodeId":target}));
    assert_eq!(model["model"]["border"], json!([635,574,734,574,734,625,635,625]));
    navigate(&mut client, tab, content);
    let again = client.call(tab, METRICS, json!({}));
    assert_eq!(again["cssLayoutViewport"], json!({"pageX":0,"pageY":0,"clientWidth":1485,"clientHeight":985}));
    assert_eq!(client.eval(tab, offsets)["value"], "0,0,0,0");
    assert_eq!(client.request(tab, REVEAL, json!({"nodeId":target}))["error"]["code"], -32000);
    client.close();
}

#[test]
fn full_capture_uses_page_extents_without_resizing_or_scrolling_the_tab() {
    let mut client = Client::open();
    let tab = &client.initial();
    let capture = "Page.captureScreenshot";
    let full = json!({"format":"png","fromSurface":true,"captureBeyondViewport":true});
    client.call(tab, "Emulation.setDeviceMetricsOverride",
        json!({"width":100,"height":80,"deviceScaleFactor":1,"mobile":false}));
    navigate(&mut client, tab, "<div style='height:10px;background:red'></div>");
    assert_eq!(client.call(tab, capture, full.clone()), client.call(tab, capture, json!({})));

    navigate(&mut client, tab, concat!("<div style='height:130px;width:80vw;background:red'></div>",
        "<div id=target style='height:5px;background:blue'></div>"));
    let initial = client.call(tab, capture, full.clone());
    super::check_png(&initial, (85, 135), |x, y, pixel| {
        let color = if y >= 130 { [0,0,255,255] } else if x < 80 { [255,0,0,255] } else { [255;4] };
        assert_eq!(pixel, color, "{x},{y}");
    });
    let target = select(&mut client, tab, "#target");
    client.call(tab, REVEAL, json!({"nodeId":target}));
    let metrics = client.call(tab, METRICS, json!({}));
    assert_eq!(metrics["cssLayoutViewport"], json!({"clientWidth":85,"clientHeight":80,"pageX":0,"pageY":55}));
    let port = client.call(tab, capture, json!({}));
    assert_eq!(client.call(tab, capture, full.clone()), initial);
    assert_eq!(client.call(tab, METRICS, json!({})), metrics);
    assert_eq!(client.call(tab, capture, json!({})), port);
    client.eval(tab, "document.getElementById('target').setAttribute('style','height:5px;background:black')");
    let changed = client.call(tab, capture, full.clone());
    super::check_png(&changed, (85, 135), |_, y, pixel| {
        if y >= 130 { assert_eq!(pixel, [0,0,0,255]); }
    });

    navigate(&mut client, tab, "<div style='height:10px;width:140px;background:blue'></div>");
    let wide = client.call(tab, capture, full.clone());
    super::check_png(&wide, (140, 65), |_, y, pixel| {
        assert_eq!(pixel, if y < 10 { [0,0,255,255] } else { [255;4] });
    });
    navigate(&mut client, tab, "<div style='height:30000px;background:red'></div>");
    let too_large = client.request(tab, capture, full);
    assert_eq!(too_large["error"]["code"], -32000, "{too_large}");
    assert_eq!(client.eval(tab, "6*7")["value"], 42);
    super::check_png(&client.call(tab, capture, json!({})), (100, 80), |x, _, pixel| {
        if x < 85 { assert_eq!(pixel, [255,0,0,255]); }
    });
    client.close();
}

#[test]
fn wheel_input_targets_the_retained_viewport_and_honors_cancellation() {
    let mut client = Client::open();
    let tab = &client.initial();
    navigate(&mut client, tab, concat!(
        "<div id=pad style='height:100px;background:orange'></div>",
        "<div id=rest style='width:1800px;height:1200px'></div><script>",
        "var stopDefault=true,record='',lastClick='';",
        "document.addEventListener('wheel',function(e){",
        "record=e.target.id+':'+e.clientX+','+e.clientY+':'+e.deltaX+','+e.deltaY+':'+e.deltaMode;",
        "record+=':'+e.isTrusted+','+e.cancelable+':'+scrollX+','+scrollY;",
        "if(stopDefault)e.preventDefault()},{passive:false});",
        "window.addEventListener('wheel',function(e){record+=':'+e.defaultPrevented},{passive:false});",
        "document.addEventListener('click',function(e){lastClick=e.target.id});</script>"
    ));
    let wheel = |client: &mut Client, x: f64, y: f64| {
        client.call(tab, MOUSE, json!({"type":"mouseWheel","x":20.75,"y":10.375,"deltaX":x,"deltaY":y}));
    };
    let check = |client: &mut Client, x: i32, y: i32| {
        let viewport = client.call(tab, METRICS, json!({}))["cssLayoutViewport"].clone();
        assert_eq!(viewport, json!({"pageX":x,"pageY":y,"clientWidth":785,"clientHeight":585}));
        assert_eq!(client.eval(tab, "scrollX+','+scrollY")["value"], format!("{x},{y}"));
    };
    wheel(&mut client, 0., 200.);
    check(&mut client, 0, 0);
    assert_eq!(client.eval(tab, "record")["value"], "pad:20,10:0,200:0:true,true:0,0:true");
    client.eval(tab, "stopDefault=false");
    wheel(&mut client, 0., 200.);
    check(&mut client, 0, 200);
    assert_eq!(client.eval(tab, "record")["value"], "pad:20,10:0,200:0:true,true:0,0:false");
    wheel(&mut client, 12.5, 34.75);
    check(&mut client, 13, 235);
    assert_eq!(client.eval(tab, "record")["value"], "rest:20,10:12.5,34.75:0:true,true:0,200:false");
    wheel(&mut client, 0.125, 0.25);
    check(&mut client, 13, 235);
    wheel(&mut client, -8., -12.);
    check(&mut client, 5, 223);
    wheel(&mut client, -10000., 10000.);
    check(&mut client, 0, 715);
    for kind in ["mousePressed", "mouseReleased"] {
        client.call(tab, MOUSE, json!({"type":kind,"x":20,"y":10,"button":"left","clickCount":1}));
    }
    assert_eq!(client.eval(tab, "lastClick")["value"], "rest");
    client.close();
}

#[test]
fn invalid_or_unsupported_wheel_options_do_not_dispatch() {
    let mut client = Client::open();
    let tab = &client.initial();
    navigate(&mut client, tab,
        "<div style='height:900px'></div><script>var count=0;window.addEventListener('wheel',()=>count++)</script>");
    for (params, code) in [
        (json!({"type":"mouseWheel","x":1,"y":1}), -32602),
        (json!({"type":"mouseWheel","x":1,"y":1,"deltaX":1}), -32602),
        (json!({"type":"mouseWheel","x":1,"y":1,"deltaY":1}), -32602),
        (json!({"type":"mouseWheel","x":1,"y":1,"deltaY":1,"deltaX":"1"}), -32602),
        (json!({"type":"mouseWheel","x":1,"y":1,"deltaY":1e30,"deltaX":0}), -32602),
        (json!({"type":"mouseWheel","x":1,"y":1,"deltaY":1,"deltaX":0,"modifiers":1}), -32000),
        (json!({"type":"mouseWheel","x":1,"y":1,"deltaY":1,"deltaX":0,"buttons":1}), -32000),
        (json!({"type":"mouseWheel","x":1,"y":1,"deltaY":1,"deltaX":0,"button":"left"}), -32000),
        (json!({"type":"mouseWheel","x":1,"y":1,"deltaY":1,"deltaX":0,"clickCount":1}), -32000),
        (json!({"type":"mouseWheel","x":1,"y":1,"deltaY":1,"deltaX":0,"pointerType":"pen"}), -32000),
    ] {
        let reply = client.request(tab, MOUSE, params.clone());
        assert_eq!(reply["error"]["code"], code, "{params}: {reply}");
    }
    assert_eq!(client.eval(tab, "count")["value"], 0);
    assert_eq!(client.eval(tab, "scrollY")["value"], 0);
    client.close();
}
