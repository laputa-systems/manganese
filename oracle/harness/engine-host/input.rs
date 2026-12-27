use serde_json::{Value, json};

use crate::{Driver, Method, Result, text};

fn coordinate(args: &Value, name: &str) -> Result<i32> {
    let n = args[name].as_f64().ok_or("expected pointer coordinate")?.round();
    if !((i32::MIN as f64)..=(i32::MAX as f64)).contains(&n) {
        return Err("pointer coordinate out of range".into());
    }
    Ok(n as i32)
}

fn mouse(args: &Value) -> Result<Value> {
    let (x, y) = (coordinate(args, "x")?, coordinate(args, "y")?);
    let mut actions = vec![json!({"type":"pointerMove","duration":0,"x":x,"y":y})];
    match text(args, "type")? {
        "mouseMoved" => {}
        kind @ ("mousePressed" | "mouseReleased") if args["button"] == "left" => {
            let event = if kind == "mousePressed" { "pointerDown" } else { "pointerUp" };
            actions.push(json!({"type":event,"button":0}));
        }
        "mouseWheel" => {
            let (dx, dy) = (coordinate(args, "deltaX")?, coordinate(args, "deltaY")?);
            return Ok(json!({"id":"wheel","type":"wheel","actions":[
                {"type":"scroll","duration":0,"x":x,"y":y,"deltaX":dx,"deltaY":dy}
            ]}));
        }
        _ => return Err("unsupported pointer action".into()),
    }
    Ok(json!({"id":"mouse","type":"pointer","parameters":{"pointerType":"mouse"},"actions":actions}))
}

fn keyboard(args: &Value) -> Result<Value> {
    let (code, value) = match text(args, "key")? {
        "Enter" => ("Enter", "\u{e007}"),
        " " => ("Space", "\u{e00d}"),
        _ => return Err("unsupported key".into()),
    };
    if args.get("code").is_some_and(|given| given != code) {
        return Err(crate::invalid("inconsistent physical key"));
    }
    let kind = text(args, "type")?;
    if !matches!(kind, "keyDown" | "keyUp") {
        return Err("unsupported key event".into());
    }
    Ok(json!({"type":"key","id":"keyboard","actions":[{"type":kind,"value":value}]}))
}

fn insertion(args: &Value) -> Result<&str> {
    let value = args["text"].as_str().ok_or_else(|| crate::invalid("expected text"))?;
    if value.len() > 4096 {
        return Err(crate::invalid("insertion exceeds 4096 UTF-8 bytes"));
    }
    Ok(value)
}

pub(super) async fn dispatch(driver: &mut Driver, context: &str, method: &Method, args: &Value) -> Result<Value> {
    if args.get("modifiers").is_some_and(|value| value != 0) {
        return Err("unsupported modifiers".into());
    }
    let source = match method {
        Method::InputInsertText => {
            let text = insertion(args)?;
            if !text.is_empty() {
                crate::page::activate(driver, context).await?;
                driver.call("manganese.insertText", json!({"context":context,"text":text})).await?;
            }
            return Ok(json!({}));
        }
        Method::InputDispatchMouseEvent => mouse(args)?,
        Method::InputDispatchKeyEvent => keyboard(args)?,
        _ => return Err("unsupported input command".into()),
    };
    crate::page::activate(driver, context).await?;
    driver.call("input.performActions", json!({"context":context,"actions":[source]})).await?;
    Ok(json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_translated_action_sequences() {
        let event = json!({"x":1.25,"y":9.8,"button":"left","type":"mousePressed"});
        let pointer = mouse(&event).unwrap();
        assert_eq!(pointer["actions"][0]["y"], 10);
        assert_eq!(pointer["actions"][1]["type"], "pointerDown");
        assert!(mouse(&json!({"x":"1","y":3,"type":"mouseMoved"})).is_err());
        let key = keyboard(&json!({"key":" ","code":"Space","type":"keyUp"})).unwrap();
        assert_eq!(key["actions"][0]["value"], "\u{e00d}");
        assert!(keyboard(&json!({"key":"Enter","code":"KeyB","type":"keyDown"})).is_err());
    }

    #[test]
    fn insertion_preserves_whole_unicode_text_and_counts_utf8_bytes() {
        assert_eq!(insertion(&json!({"text":"é🌱"})).unwrap(), "é🌱");
        assert_eq!(insertion(&json!({"text":"🌱".repeat(1024)})).unwrap().len(), 4096);
        assert!(insertion(&json!({"text":"🌱".repeat(1025)})).is_err());
        assert!(insertion(&json!({"text":1})).is_err());
    }
}
