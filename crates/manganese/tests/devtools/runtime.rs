use super::{Client, Value, json};

const EVALUATE: &str = "Runtime.evaluate";
const CREATED: &str = "Runtime.executionContextCreated";

fn enable(client: &mut Client, session: &str) -> Value {
    client.events.clear();
    client.call(session, "Runtime.enable", json!({}));
    let mut created = client.events.iter().filter(|event| event["method"] == CREATED);
    let context = created.next().expect("one context on enable");
    assert_eq!(context["sessionId"], session);
    assert_eq!(created.next(), None);
    context["params"]["context"].clone()
}

#[test]
fn context_notifications_are_per_attachment_and_replay_on_enable() {
    let mut client = Client::open();
    let first = &client.initial();
    let main = enable(&mut client, first);
    assert_eq!(main["origin"], "://");
    let second = &client.attach(&main["auxData"]["frameId"]);
    assert_eq!(enable(&mut client, second), main);
    client.events.clear();
    client.call(first, "Runtime.enable", json!({}));
    client.call(first, "Runtime.disable", json!({}));
    client.call(first, "Runtime.disable", json!({}));
    assert!(!client.events.iter().any(|e| e["method"] == CREATED));
    let result = client.call(first, EVALUATE, json!({"expression":"var saved=23; saved","uniqueContextId":main["uniqueId"]}));
    assert_eq!(result["result"]["value"], 23);
    assert_eq!(client.eval(second, "saved")["value"], 23);
    assert_eq!(enable(&mut client, first), main);
    client.call(first, "Runtime.disable", json!({}));
    client.events.clear();
    let nav = client.call(first, "Page.navigate", json!({"url":"data:text/html,<p>new</p>"}));
    assert!(nav["loaderId"].is_string(), "{nav}");
    assert_eq!(client.eval(second, "typeof saved")["value"], "undefined");
    let events = client.events.iter().filter(|e| e["method"] == CREATED ||
        e["method"] == "Runtime.executionContextsCleared").collect::<Vec<_>>();
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(events.iter().all(|e| e["sessionId"] == second.as_str()));
    assert_eq!(events[0]["method"], "Runtime.executionContextsCleared");
    assert_eq!(events[1]["method"], CREATED);
    let fresh = events[1]["params"]["context"].clone();
    assert_eq!(fresh["origin"], "://");
    assert_ne!(fresh["uniqueId"], main["uniqueId"]);
    assert_eq!(enable(&mut client, first), fresh);
    let stale = client.request(first, EVALUATE, json!({"expression":"1","uniqueContextId":main["uniqueId"]}));
    assert_eq!(stale["error"], json!({"code":-32602,"message":"uniqueContextId not found"}));
    client.close();
}

#[test]
fn select_a_context_before_evaluating_any_script() {
    let mut client = Client::open();
    let tab = &client.initial();
    let main = enable(&mut client, tab);
    let unique = main["uniqueId"].as_str().unwrap();
    let (high, low) = unique.split_once('.').unwrap();
    let padded = format!("{:021}.{}", high.parse::<i64>().unwrap(), low.parse::<i64>().unwrap());
    let val = client.call(tab, EVALUATE, json!({"expression":"var touched=5; touched","uniqueContextId":padded}));
    assert_eq!(val["result"]["value"], 5);
    for (mut args, reason) in [
        (json!({"uniqueContextId":"bad"}), "invalid uniqueContextId"),
        (json!({"uniqueContextId":"0.0"}), "invalid uniqueContextId"),
        (json!({"uniqueContextId":unique,"contextId":main["id"]}), "contextId and uniqueContextId are mutually exclusive"),
    ] {
        args["expression"] = json!("touched=9");
        let error = client.request(tab, EVALUATE, args);
        assert_eq!(error["error"], json!({"code":-32602,"message":reason}));
    }
    let error = client.request(tab, EVALUATE, json!({"expression":"touched=8","contextId":0}));
    assert_eq!(error["error"]["code"], -32000);
    assert_eq!(client.eval(tab, "touched")["value"], 5);
    client.close();
}
