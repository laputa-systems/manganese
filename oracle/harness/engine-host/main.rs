mod input;
mod network;
mod page;
mod wire;

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::Duration;

use devtools_endpoint::cdp::{self, Identity};
use devtools_endpoint::dispatchable::Dispatchable;
use devtools_endpoint::json_parser::to_cbor;
use devtools_endpoint::registry::{IdSource, RandomIds, Registry};
use serde_json::{Value, json};
use smol::net::TcpListener;
use smol::{Timer, future};
use wire::Wire;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn invalid(message: &'static str) -> Box<dyn std::error::Error> {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message).into()
}

fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value[field].as_str().ok_or_else(|| format!("expected string {field}").into())
}

struct Driver {
    socket: Wire,
    id: u64,
    events: Vec<Value>,
    queued: usize,
    identity: Identity,
}

impl Driver {
    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id = self.id.checked_add(1).ok_or("BiDi command counter exhausted")?;
        let id = self.id;
        self.socket.send(&json!({"id":id,"method":method,"params":params})).await?;
        loop {
            let bytes = self.socket.read().await?.ok_or("BiDi closed before replying")?;
            let reply: Value = serde_json::from_slice(&bytes)?;
            if reply["type"] == "event" {
                self.queued += bytes.len();
                if self.events.len() >= 1024 || self.queued > 8 << 20 {
                    return Err("too many BiDi events pending".into());
                }
                self.events.push(reply);
                continue;
            }
            if reply["id"] != id {
                return Err("BiDi reply out of order".into());
            }
            match reply["type"].as_str() {
                Some("success") => return reply.get("result").cloned().ok_or_else(|| "missing BiDi result".into()),
                Some("error") => return Err(format!("{method}: {} {}", reply["error"], reply["message"]).into()),
                _ => return Err("invalid BiDi reply".into()),
            }
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
enum Method {
    BrowserClose,
    BrowserGetVersion,
    EmulationClearDeviceMetricsOverride,
    EmulationSetDeviceMetricsOverride,
    InputDispatchKeyEvent,
    InputDispatchMouseEvent,
    InputInsertText,
    NetworkEnable,
    NetworkGetCookies,
    NetworkGetResponseBody,
    PageAddScriptToEvaluateOnNewDocument,
    PageCaptureScreenshot,
    PageEnable,
    PageGetLayoutMetrics,
    PageNavigate,
    PageReload,
    PageRemoveScriptToEvaluateOnNewDocument,
    PageSetLifecycleEventsEnabled,
    RuntimeEnable,
    RuntimeEvaluate,
    TargetAttachToTarget,
    TargetCloseTarget,
    TargetCreateTarget,
    TargetGetTargets,
    Unsupported(String),
}

impl From<&str> for Method {
    fn from(method: &str) -> Self {
        match method {
            "Browser.close" => Self::BrowserClose,
            "Browser.getVersion" => Self::BrowserGetVersion,
            "Emulation.clearDeviceMetricsOverride" => Self::EmulationClearDeviceMetricsOverride,
            "Emulation.setDeviceMetricsOverride" => Self::EmulationSetDeviceMetricsOverride,
            "Input.dispatchKeyEvent" => Self::InputDispatchKeyEvent,
            "Input.dispatchMouseEvent" => Self::InputDispatchMouseEvent,
            "Input.insertText" => Self::InputInsertText,
            "Network.enable" => Self::NetworkEnable,
            "Network.getCookies" => Self::NetworkGetCookies,
            "Network.getResponseBody" => Self::NetworkGetResponseBody,
            "Page.addScriptToEvaluateOnNewDocument" => Self::PageAddScriptToEvaluateOnNewDocument,
            "Page.captureScreenshot" => Self::PageCaptureScreenshot,
            "Page.enable" => Self::PageEnable,
            "Page.getLayoutMetrics" => Self::PageGetLayoutMetrics,
            "Page.navigate" => Self::PageNavigate,
            "Page.reload" => Self::PageReload,
            "Page.removeScriptToEvaluateOnNewDocument" => Self::PageRemoveScriptToEvaluateOnNewDocument,
            "Page.setLifecycleEventsEnabled" => Self::PageSetLifecycleEventsEnabled,
            "Runtime.enable" => Self::RuntimeEnable,
            "Runtime.evaluate" => Self::RuntimeEvaluate,
            "Target.attachToTarget" => Self::TargetAttachToTarget,
            "Target.closeTarget" => Self::TargetCloseTarget,
            "Target.createTarget" => Self::TargetCreateTarget,
            "Target.getTargets" => Self::TargetGetTargets,
            other => Self::Unsupported(other.to_owned()),
        }
    }
}

struct Command {
    id: i32,
    method: Method,
    session: Option<String>,
    params: Value,
}

impl Command {
    fn parse(bytes: &[u8]) -> Result<Self> {
        let cbor = to_cbor(bytes).map_err(|status| status.describe())?;
        let parsed = Dispatchable::parse(&cbor).map_err(|(_, status)| status.describe())?;
        let mut value: Value = serde_json::from_slice(bytes)?;
        let session = std::str::from_utf8(parsed.session_id())?;
        Ok(Self {
            id: parsed.call_id().ok_or("missing command id")?,
            method: std::str::from_utf8(parsed.method())?.into(),
            session: (!session.is_empty()).then(|| session.to_owned()),
            params: value.get_mut("params").map(Value::take).unwrap_or_else(|| json!({})),
        })
    }

    fn reply(&self, result: Result<Value>) -> Value {
        let mut value = match result {
            Ok(result) => json!({"id":self.id,"result":result}),
            Err(error) => {
                let invalid = error.downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::InvalidInput);
                let code = if invalid { -32602 } else { -32000 };
                json!({"id":self.id,"error":{"code":code,"message":error.to_string()}})
            }
        };
        if let Some(session) = &self.session {
            value["sessionId"] = session.clone().into();
        }
        value
    }
}

struct Page {
    session: String,
    enabled: bool,
    lifecycle: bool,
    loader: String,
    runtime: bool,
    realm: Option<page::Realm>,
    network: Option<network::Network>,
}

struct Browser {
    driver: Driver,
    pages: HashMap<String, Page>,
    pending: Vec<Value>,
    next_realm: i32,
}

impl Browser {
    async fn command(&mut self, cmd: &Command) -> Result<Value> {
        let args = &cmd.params;
        if let Some(session) = &cmd.session {
            let (context, page) = self.pages.iter_mut().find(|(_, page)| page.session == *session)
                .ok_or("unknown page session")?;
            if cmd.method == Method::RuntimeEnable {
                if !page.runtime {
                    let response = self.driver.call("script.getRealms", json!({"context":context,"type":"window"})).await?;
                    let realms = response["realms"].as_array().ok_or("missing realm inventory")?;
                    page.runtime = true;
                    for realm in realms {
                        if let Some(event) = page.open_realm(&mut self.next_realm, realm)? {
                            self.pending.push(event);
                        }
                    }
                }
                return Ok(json!({}));
            }
            return page::command(&mut self.driver, context, page, &cmd.method, args).await;
        }
        match &cmd.method {
            Method::TargetGetTargets => {
                let tree = self.driver.call("browsingContext.getTree", json!({"maxDepth":0})).await?;
                let mut targets = Vec::new();
                for item in tree["contexts"].as_array().ok_or("missing contexts")? {
                    let id = text(item, "context")?;
                    targets.push(json!({"targetId":id,"type":"page","attached":self.pages.contains_key(id),
                        "title":item["title"].as_str().unwrap_or(""),"url":text(item,"url")?,"canAccessOpener":false}));
                }
                Ok(json!({"targetInfos":targets}))
            }
            Method::TargetCreateTarget if args["url"] == "about:blank" => {
                let reply = self.driver.call("browsingContext.create", json!({"type":"tab"})).await?;
                Ok(json!({"targetId":text(&reply, "context")?}))
            }
            Method::TargetAttachToTarget if args.get("flatten").is_none_or(|value| value == true) => {
                let target = text(args, "targetId")?;
                let tree = self.driver.call("browsingContext.getTree", json!({"root":target,"maxDepth":0})).await?;
                if tree["contexts"][0]["context"] != target || self.pages.contains_key(target) {
                    return Err("missing or already attached context".into());
                }
                let session = RandomIds.target_id();
                self.pages.insert(target.to_owned(), Page {
                    session: session.clone(), enabled: false, lifecycle: false,
                    loader: String::new(), network: None, runtime: false, realm: None,
                });
                Ok(json!({"sessionId":session}))
            }
            Method::TargetCloseTarget => {
                let target = text(args, "targetId")?;
                self.driver.call("browsingContext.close", json!({"context":target})).await?;
                if let Some(page) = self.pages.remove(target) {
                    self.pending.push(json!({"method":"Target.detachedFromTarget",
                        "params":{"targetId":target,"sessionId":page.session}}));
                }
                Ok(json!({"success":true}))
            }
            Method::BrowserClose => Ok(json!({})),
            _ => Err(format!("unsupported browser command {:?}", cmd.method).into()),
        }
    }

    async fn event(&mut self, client: &mut Wire, event: &Value) -> Result<()> {
        let params = &event["params"];
        if event["method"] == "script.realmDestroyed" {
            let id = text(params, "realm")?;
            for page in self.pages.values_mut() {
                if let Some(expired) = page.destroy_realm(id) {
                    client.send(&expired).await?;
                    break;
                }
            }
            return Ok(());
        }
        if event["method"] == "script.realmCreated" && params["type"] != "window" {
            return Ok(());
        }
        let context = text(params, "context")?;
        let Some(page) = self.pages.get_mut(context) else { return Ok(()) };
        if event["method"] == "script.realmCreated" {
            if let Some(event) = page.open_realm(&mut self.next_realm, params)? {
                client.send(&event).await?;
            }
            return Ok(());
        }
        if event["method"] == "manganese.network" {
            if let Some(net) = &mut page.network && let Some(mut packet) = net.packet(context, &page.loader, params)? {
                packet["sessionId"] = page.session.clone().into();
                client.send(&packet).await?;
            }
            return Ok(());
        }
        if !page.enabled {
            return Ok(());
        }
        let name = match text(event, "method")? {
            "browsingContext.load" => "load",
            "browsingContext.domContentLoaded" => "DOMContentLoaded",
            _ => return Ok(()),
        };
        if page.lifecycle && let Some(loader) = params["navigation"].as_str() {
            let at = params["timestamp"].as_f64().ok_or("missing event timestamp")? / 1000.0;
            client.send(&json!({"sessionId":page.session,"method":"Page.lifecycleEvent",
                "params":{"frameId":context,"loaderId":loader,"name":name,"timestamp":at}})).await?;
        }
        Ok(())
    }

    async fn serve(&mut self, mut client: Wire) -> Result<bool> {
        loop {
            enum Input { Client(Option<Vec<u8>>), Event(Vec<u8>) }
            let next: Result<Input> = future::or(
                async { Ok(Input::Client(client.read().await?)) },
                async { Ok(Input::Event(self.driver.socket.read().await?.ok_or("BiDi closed")?)) },
            ).await;
            let bytes = match next? {
                Input::Client(None) => return Ok(false),
                Input::Client(Some(bytes)) => bytes,
                Input::Event(bytes) => {
                    self.event(&mut client, &serde_json::from_slice(&bytes)?).await?;
                    continue;
                }
            };
            let cmd = Command::parse(&bytes)?;
            if cmd.method == Method::BrowserGetVersion && cmd.session.is_none() {
                let mut registry = Registry::new(Box::new(RandomIds), None, Vec::new());
                let answer = cdp::handle_message(&bytes, &mut registry, &self.driver.identity);
                client.send(&serde_json::from_slice(&answer.reply)?).await?;
                continue;
            }
            let Some(answer) = future::or(
                async { Some(self.command(&cmd).await) },
                async { Timer::after(Duration::from_secs(20)).await; None },
            ).await else {
                return Err(format!("{:?} timed out", cmd.method).into());
            };
            if let Err(error) = &answer {
                eprintln!("{:?}: {error}", cmd.method);
            }
            client.send(&cmd.reply(answer)).await?;
            self.driver.queued = 0;
            for event in std::mem::take(&mut self.driver.events) {
                self.event(&mut client, &event).await?;
            }
            for event in self.pending.drain(..) {
                client.send(&event).await?;
            }
            if cmd.session.is_none() && cmd.method == Method::BrowserClose {
                return Ok(true);
            }
        }
    }
}

async fn run(url: &str, identity: Identity) -> Result<()> {
    let socket = Wire::driver(url).await?;
    let mut driver = Driver { socket, id: 0, events: Vec::new(), queued: 0, identity };
    driver.call("session.subscribe", json!({"events":["browsingContext.load","browsingContext.domContentLoaded","manganese.network","script.realmCreated","script.realmDestroyed"]})).await?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let path = format!("/devtools/browser/{}", RandomIds.target_id());
    eprintln!("DevTools listening on ws://{}{path}", listener.local_addr()?);
    loop {
        let (socket, _) = future::or(listener.accept(), async {
            Timer::after(Duration::from_secs(30)).await;
            Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "no CDP client"))
        }).await?;
        let client = future::or(Wire::client(socket, &path), async {
            Timer::after(Duration::from_secs(5)).await;
            Err("CDP handshake timed out".into())
        }).await?;
        let mut browser = Browser { driver, pages: HashMap::new(), pending: Vec::new(), next_realm: 0 };
        if browser.serve(client).await? {
            return Ok(());
        }
        driver = browser.driver;
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let url = args.next().ok_or("expected a WebDriver BiDi session URL")?;
    let user_agent = args.next().ok_or("missing user agent")?;
    let version = args.next().ok_or("missing Ladybird version")?;
    smol::block_on(run(&url, Identity {
        protocol_version: "1.3".into(), user_agent, product: format!("Ladybird/{version}"),
        revision: include_str!("../wpt/ladybird.rev").trim().into(), js_version: "LibJS".into(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_rejects_duplicate_ids_and_keeps_sessions() {
        assert!(Command::parse(br#"{"method":"Page.enable","id":1,"id":2}"#).is_err());
        let cmd = Command::parse(br#"{"id":5,"method":"Page.enable","sessionId":"abc"}"#).unwrap();
        assert_eq!(cmd.method, Method::PageEnable);
        let unknown = Command::parse(br#"{"id":6,"method":"Test.unknown"}"#).unwrap();
        assert_eq!(unknown.method, Method::Unsupported("Test.unknown".into()));
        assert_eq!(cmd.reply(Ok(json!({}))), json!({"id":5,"sessionId":"abc","result":{}}));
    }
}
