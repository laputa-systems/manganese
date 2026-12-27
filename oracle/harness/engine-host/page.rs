use serde_json::{Map, Value, json};

use crate::{Driver, Method, Page, Result, text};

fn by_value(remote: &Value) -> Result<Value> {
    let value = &remote["value"];
    match text(remote, "type")? {
        "string" if value.is_string() => Ok(value.clone()),
        "number" if value.is_number() => Ok(value.clone()),
        "boolean" if value.is_boolean() => Ok(value.clone()),
        "null" => Ok(Value::Null),
        "array" => {
            let items = value.as_array().ok_or("missing array contents")?;
            Ok(Value::Array(items.iter().map(by_value).collect::<Result<_>>()?))
        }
        "object" => {
            let mut out = Map::new();
            for field in value.as_array().ok_or("missing object contents")? {
                let name = field[0].as_str().ok_or("expected string key")?;
                if out.insert(name.to_owned(), by_value(&field[1])?).is_some() {
                    return Err("duplicate property".into());
                }
            }
            Ok(Value::Object(out))
        }
        kind => Err(format!("unsupported remote value {kind}").into()),
    }
}

fn evaluated(response: &Value) -> Result<Value> {
    match text(response, "type")? {
        "exception" => {
            let detail = &response["exceptionDetails"];
            Ok(json!({"result":{"type":"undefined"},"exceptionDetails":{
                "text":text(detail,"text")?,"lineNumber":detail["lineNumber"],"columnNumber":detail["columnNumber"]
            }}))
        }
        "success" => {
            let result = &response["result"];
            let remote = match text(result, "type")? {
                "undefined" => json!({"type":"undefined"}),
                "null" => json!({"type":"object","subtype":"null","value":null}),
                "array" => json!({"type":"object","subtype":"array","value":by_value(result)?}),
                "number" if result["value"].is_string() => json!({"type":"number","unserializableValue":result["value"]}),
                kind => json!({"type":kind,"value":by_value(result)?}),
            };
            Ok(json!({"result":remote}))
        }
        _ => Err("unknown script response".into()),
    }
}

pub(super) async fn activate(driver: &mut Driver, context: &str) -> Result<()> {
    driver.call("browsingContext.activate", json!({"context":context})).await?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let visibility = driver.call("script.evaluate", json!({
            "target":{"context":context},"expression":"document.visibilityState","awaitPromise":false
        })).await?;
        if visibility["result"]["value"] == "visible" {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err("the activated document did not become visible".into());
        }
        smol::Timer::after(std::time::Duration::from_millis(10)).await;
    }
}

async fn register(driver: &mut Driver, context: &str, source: &str) -> Result<String> {
    let code = format!("() => {{ (0, eval)({}); }}", serde_json::to_string(source)?);
    let result = driver.call("script.addPreloadScript", json!({
        "functionDeclaration":code,"contexts":[context]
    })).await?;
    Ok(text(&result, "script")?.to_owned())
}

async fn remove(driver: &mut Driver, id: &str) -> Result<()> {
    driver.call("script.removePreloadScript", json!({"script":id})).await?;
    Ok(())
}

pub(super) struct Realm {
    id: i32,
    unique: String,
}

impl Page {
    fn evaluation_target(&self, context: &str, args: &Value) -> Result<Value> {
        let id = args.get("contextId");
        let unique = args.get("uniqueContextId");
        if id.is_some() && unique.is_some() {
            return Err(crate::invalid("choose one execution context identifier"));
        }
        if id.is_none() && unique.is_none() {
            return Ok(json!({"context":context}));
        }
        let realm = self.realm.as_ref().ok_or("execution context unavailable")?;
        if id.is_some_and(|value| value != realm.id) || unique.is_some_and(|value| value != &realm.unique) {
            return Err("unknown execution context".into());
        }
        Ok(json!({"realm":realm.unique}))
    }

    pub(super) fn destroy_realm(&mut self, id: &str) -> Option<Value> {
        let realm = self.realm.take_if(|realm| realm.unique == id)?;
        Some(json!({"sessionId":self.session,"method":"Runtime.executionContextDestroyed",
            "params":{"executionContextId":realm.id,"executionContextUniqueId":realm.unique}}))
    }

    pub(super) fn open_realm(&mut self, counter: &mut i32, realm: &Value) -> Result<Option<Value>> {
        if !self.runtime || realm["type"] != "window" || realm.get("sandbox").is_some() {
            return Ok(None);
        }
        let id = text(realm, "realm")?;
        if self.realm.as_ref().is_some_and(|realm| realm.unique == id) {
            return Ok(None);
        }
        let origin = text(realm, "origin")?;
        let context = text(realm, "context")?;
        *counter = counter.checked_add(1).ok_or("execution context counter exhausted")?;
        self.realm = Some(Realm { id: *counter, unique: id.to_owned() });
        Ok(Some(json!({"sessionId":self.session,"method":"Runtime.executionContextCreated",
            "params":{"context":{"id":*counter,"origin":origin,"name":"","uniqueId":id,
                "auxData":{"isDefault":true,"frameId":context,"type":"default"}}}})))
    }
}

fn after_removal(result: Result<Value>, cleanup: Result<()>) -> Result<Value> {
    match (result, cleanup) {
        (Err(primary), Err(secondary)) => {
            eprintln!("removing preload after command failure: {secondary}");
            Err(primary)
        }
        (Ok(_), Err(error)) => Err(error),
        (result, Ok(())) => result,
    }
}

pub(super) async fn command(driver: &mut Driver, context: &str, page: &mut Page, method: &Method, args: &Value) -> Result<Value> {
    match method {
        Method::InputDispatchMouseEvent | Method::InputDispatchKeyEvent | Method::InputInsertText => {
            return crate::input::dispatch(driver, context, method, args).await;
        }
        Method::NetworkEnable => {
            if page.network.is_none() {
                driver.call("manganese.watchNetwork", json!({"context":context})).await?;
                page.network = Some(crate::network::Network::default());
            }
        }
        Method::NetworkGetResponseBody => {
            return page.network.as_ref().ok_or("network inspection disabled")?.body(text(args, "requestId")?);
        }
        Method::NetworkGetCookies => {
            let url = match args.get("urls") {
                None => "",
                Some(Value::Array(urls)) if urls.len() == 1 => urls[0].as_str().ok_or("expected cookie URL")?,
                _ => return Err("only one cookie URL supported".into()),
            };
            return driver.call("manganese.getCookies", json!({"context":context,"url":url})).await;
        }
        Method::PageAddScriptToEvaluateOnNewDocument if args.get("worldName").is_none() => {
            let script = text(args, "source")?;
            let id = register(driver, context, script).await?;
            if args["runImmediately"] == true {
                let execution = driver.call("script.evaluate", json!({
                    "target":{"context":context},"expression":script,"awaitPromise":false,
                    "serializationOptions":{"maxObjectDepth":0,"maxDomDepth":0}
                })).await;
                if let Err(error) = execution {
                    return after_removal(Err(error), remove(driver, &id).await);
                }
            }
            return Ok(json!({"identifier":id}));
        }
        Method::PageRemoveScriptToEvaluateOnNewDocument => {
            remove(driver, text(args, "identifier")?).await?;
        }
        Method::PageReload => {
            let once = match args.get("scriptToEvaluateOnLoad") {
                Some(Value::String(source)) => Some(register(driver, context, source).await?),
                Some(_) => return Err("expected source text".into()),
                None => None,
            };
            let result = driver.call("browsingContext.reload", json!({"context":context,"wait":"complete"})).await;
            let next = match once {
                Some(id) => after_removal(result, remove(driver, &id).await)?,
                None => result?,
            };
            page.loader = text(&next, "navigation")?.to_owned();
        }
        Method::PageEnable => page.enabled = true,
        Method::PageSetLifecycleEventsEnabled => page.lifecycle = args["enabled"].as_bool().ok_or("missing enabled")?,
        Method::EmulationSetDeviceMetricsOverride if args["mobile"] == false && args["deviceScaleFactor"].as_f64() == Some(1.0) => {
            driver.call("browsingContext.setViewport", json!({
                "context":context,"viewport":{"width":args["width"],"height":args["height"]},
                "devicePixelRatio":args["deviceScaleFactor"]
            })).await?;
        }
        Method::EmulationClearDeviceMetricsOverride => {
            driver.call("browsingContext.setViewport", json!({
                "context":context,"viewport":null,"devicePixelRatio":null
            })).await?;
        }
        Method::PageGetLayoutMetrics => {
            let metrics = r#"(() => {
                const root = document.scrollingElement ?? document.documentElement;
                const layout = {pageX:scrollX,pageY:scrollY,clientWidth:root.clientWidth,clientHeight:root.clientHeight};
                const content = {x:0,y:0,width:root.scrollWidth,height:root.scrollHeight};
                const v = visualViewport;
                const visual = {offsetX:v.offsetLeft,offsetY:v.offsetTop,pageX:v.pageLeft,pageY:v.pageTop,
                                clientWidth:v.width,clientHeight:v.height,scale:v.scale};
                return {cssLayoutViewport:layout,layoutViewport:{...layout},cssContentSize:content,contentSize:{...content},
                        cssVisualViewport:visual,visualViewport:{...visual}};
            })()"#;
            let response = driver.call("script.evaluate", json!({
                "target":{"context":context},"expression":metrics,"awaitPromise":false,
                "serializationOptions":{"maxObjectDepth":4}
            })).await?;
            if response["type"] != "success" {
                return Err("layout unavailable".into());
            }
            return by_value(&response["result"]);
        }
        Method::PageNavigate => {
            let result = driver.call("browsingContext.navigate", json!({
                "context":context,"url":text(args, "url")?,"wait":"complete"
            })).await?;
            page.loader = text(&result,"navigation")?.to_owned();
            return Ok(json!({"frameId":context,"loaderId":page.loader}));
        }
        Method::PageCaptureScreenshot if args["format"] == "png" && args.get("clip").is_none() => {
            activate(driver, context).await?;
            let origin = if args["captureBeyondViewport"] == true { "document" } else { "viewport" };
            let result = driver.call("browsingContext.captureScreenshot", json!({"context":context,"origin":origin})).await?;
            return Ok(json!({"data":text(&result,"data")?}));
        }
        Method::RuntimeEvaluate if args["returnByValue"] == true => {
            let result = driver.call("script.evaluate", json!({
                "target":page.evaluation_target(context, args)?,"expression":text(args, "expression")?,
                "awaitPromise":args["awaitPromise"] == true
            })).await?;
            return evaluated(&result);
        }
        _ => return Err(format!("unsupported page command {method:?}").into()),
    }
    Ok(json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_reports_its_own_error_only_after_a_successful_command() {
        let result = after_removal(Err("reload".into()), Err("cleanup".into()));
        assert_eq!(result.unwrap_err().to_string(), "reload");
        let result = after_removal(Ok(Value::Null), Err("cleanup".into()));
        assert_eq!(result.unwrap_err().to_string(), "cleanup");
    }

    #[test]
    fn old_execution_contexts_cannot_fall_back_to_the_active_document() {
        let mut page = Page {
            session: "session".into(), enabled: true, lifecycle: false, loader: "l".into(),
            network: None, runtime: true, realm: None,
        };
        let mut counter = 0;
        let mut record = json!({"type":"window","realm":"one","context":"p","origin":"null"});
        let id = json!({"contextId":1});
        let unique = json!({"uniqueContextId":"one"});
        assert!(page.evaluation_target("p", &id).is_err());
        assert!(page.open_realm(&mut counter, &record).unwrap().is_some());
        assert!(page.open_realm(&mut counter, &record).unwrap().is_none());
        for selector in [&id, &unique] {
            assert_eq!(page.evaluation_target("p", selector).unwrap(), json!({"realm":"one"}));
        }
        assert!(page.evaluation_target("p", &json!({"contextId":1,"uniqueContextId":"one"})).is_err());
        assert_eq!(page.destroy_realm("one").unwrap()["params"]["executionContextId"], 1);
        record["realm"] = "two".into();
        page.open_realm(&mut counter, &record).unwrap();
        assert!(page.destroy_realm("one").is_none());
        assert!(page.evaluation_target("p", &id).is_err());
        assert!(page.evaluation_target("p", &unique).is_err());
        assert_eq!(page.evaluation_target("p", &json!({"contextId":2})).unwrap(), json!({"realm":"two"}));
    }

    #[test]
    fn by_value_preserves_nested_objects_and_null() {
        let value = json!({"type":"object","value":[["key",{"type":"array","value":[
            {"type":"number","value":3},{"type":"boolean","value":false},{"type":"null"}
        ]}]]});
        assert_eq!(by_value(&value).unwrap(), json!({"key":[3,false,null]}));
        assert!(by_value(&json!({"type":"object","handle":"opaque"})).is_err());
        assert!(by_value(&json!({"type":"string","value":true})).is_err());
    }

    #[test]
    fn script_exceptions_stay_distinct_from_undefined() {
        let success = evaluated(&json!({"type":"success","result":{"type":"undefined"}})).unwrap();
        assert_eq!(success, json!({"result":{"type":"undefined"}}));
        let error = evaluated(&json!({"type":"exception","exceptionDetails":{"text":"uncaught"}})).unwrap();
        assert_eq!(error["exceptionDetails"]["text"], "uncaught");
    }
}
