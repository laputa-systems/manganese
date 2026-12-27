use std::io::{self, BufRead};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use miniserde::{Deserialize, Serialize, json};
use shadowdriver::crawler::{CrawlerSession, CrawlerTab, EventHandler, TabOptions};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize)]
struct Request {
    method: String,
    params: json::Value,
}

#[derive(Deserialize)]
struct Point {
    x: f64,
    y: f64,
}

#[derive(Serialize)]
struct Event {
    method: String,
    params: json::Value,
}

macro_rules! commands {
    ($kind:ident { $($variant:ident => $wire:literal),+ $(,)? }) => {
        enum $kind { $($variant),+ }

        impl $kind {
            fn parse(name: &str) -> Option<Self> {
                match name {
                    $($wire => Some(Self::$variant),)+
                    _ => None,
                }
            }

            fn name(self) -> &'static str {
                match self { $(Self::$variant => $wire,)+ }
            }
        }
    };
}

commands!(SessionCommand {
    GetVersion => "Browser.getVersion",
    SetDownloadBehavior => "Browser.setDownloadBehavior",
    GetTargets => "Target.getTargets",
    SetDiscoverTargets => "Target.setDiscoverTargets",
    CloseTarget => "Target.closeTarget",
});

commands!(TabCommand {
    GetFullAXTree => "Accessibility.getFullAXTree",
    CaptureScreenshot => "Page.captureScreenshot",
    BringToFront => "Page.bringToFront",
    Enable => "Page.enable",
    HandleJavaScriptDialog => "Page.handleJavaScriptDialog",
    GetNodeForLocation => "DOM.getNodeForLocation",
    DescribeNode => "DOM.describeNode",
    GetDocument => "DOM.getDocument",
    QuerySelector => "DOM.querySelector",
    SetFileInputFiles => "DOM.setFileInputFiles",
    DispatchMouseEvent => "Input.dispatchMouseEvent",
});

enum Call {
    Detach,
    Events,
    Navigate(String),
    Evaluate(String),
    Cookies,
    Activate,
    Click(Point),
    Session(SessionCommand, json::Value),
    Tab(TabCommand, json::Value),
}

fn parse(line: &str) -> Result<Call> {
    let Request { method, params } = json::from_str(line)?;
    Ok(match (method.as_str(), params) {
        ("detach", json::Value::Null) => Call::Detach,
        ("events", json::Value::Null) => Call::Events,
        ("navigate", json::Value::String(url)) => Call::Navigate(url),
        ("evaluate", json::Value::String(expression)) => Call::Evaluate(expression),
        ("cookies", json::Value::Null) => Call::Cookies,
        ("activate", json::Value::Null) => Call::Activate,
        ("click", point) => Call::Click(json::from_str(&json::to_string(&point))?),
        (name, params) => {
            if let Some(command) = SessionCommand::parse(name) {
                Call::Session(command, params)
            } else if let Some(command) = TabCommand::parse(name) {
                Call::Tab(command, params)
            } else {
                return Err("invalid SDK request".into());
            }
        }
    })
}

const MAX_EVENTS: usize = 64;

struct Events {
    sender: mpsc::SyncSender<Event>,
    reader: mpsc::Receiver<Event>,
    overflow: Arc<AtomicBool>,
}

impl Events {
    fn new() -> Self {
        let (sender, reader) = mpsc::sync_channel(MAX_EVENTS);
        Self { sender, reader, overflow: Arc::new(AtomicBool::new(false)) }
    }

    fn handler(&self, name: &'static str) -> EventHandler {
        let sender = self.sender.clone();
        let overflow = self.overflow.clone();
        Box::new(move |params| {
            if sender.try_send(Event { method: name.into(), params }).is_err() {
                overflow.store(true, Ordering::Relaxed);
            }
        })
    }

    fn take(&self) -> Result<Vec<Event>> {
        let events = self.reader.try_iter().take(MAX_EVENTS).collect();
        if self.overflow.load(Ordering::Relaxed) {
            return Err("SDK event queue overflow".into());
        }
        Ok(events)
    }
}

async fn exchange(
    session: &CrawlerSession,
    tab: &CrawlerTab,
    lines: &mut impl Iterator<Item = io::Result<String>>,
) -> Result<()> {
    let events = Events::new();
    let dialog = "Page.javascriptDialogOpening";
    let begin = "Browser.downloadWillBegin";
    let progress = "Browser.downloadProgress";
    let _handlers = [
        tab.add_handler(dialog, events.handler(dialog)),
        session.add_handler(begin, events.handler(begin)),
        session.add_handler(progress, events.handler(progress)),
    ];
    println!("attached");
    for line in lines {
        let reply = match parse(&line?)? {
            Call::Detach => {
                events.take()?;
                return Ok(());
            }
            Call::Events => {
                println!("{}", json::to_string(&events.take()?));
                continue;
            }
            Call::Navigate(url) => {
                tab.navigate(&url, "load", Duration::from_secs(15)).await?;
                tab.document_ready(Duration::from_secs(15)).await?;
                json::Value::Null
            }
            Call::Evaluate(expression) => tab.evaluate(&expression).await?,
            Call::Cookies => tab.get_cookies().await?,
            Call::Activate => {
                tab.activate().await?;
                json::Value::Null
            }
            Call::Click(Point { x, y }) => {
                tab.human_click(x, y).await?;
                json::Value::Null
            }
            Call::Session(method, params) => session.command(method.name(), params).await?,
            Call::Tab(method, params) => tab.command(method.name(), params).await?,
        };
        println!("{}", json::to_string(&reply));
    }
    Err("missing detach".into())
}

async fn run() -> Result<()> {
    let mut lines = io::stdin().lock().lines();
    let endpoint = lines.next().ok_or("missing endpoint")??;
    if !matches!(endpoint.as_str(), "http://127.0.0.1:9221" | "http://127.0.0.1:9229") {
        return Err("expected contract or trace endpoint".into());
    }
    while let Some(line) = lines.next() {
        if line? != "attach" {
            return Err("expected attach".into());
        }
        let session = CrawlerSession::connect_external(endpoint.clone(), false).await?;
        let result = async {
            let tab = session.new_tab(TabOptions { apply_stealth: false, ..TabOptions::default() }).await?;
            let result = exchange(&session, &tab, &mut lines).await;
            let closed = tab.close().await;
            if let (Err(_), Err(error)) = (&result, &closed) {
                eprintln!("SDK tab close also failed: {error}");
            }
            result?;
            closed?;
            Ok::<_, Box<dyn std::error::Error>>(())
        }.await;
        session.close(false).await;
        result?;
        println!("detached");
    }
    println!("closed");
    Ok(())
}

fn main() -> Result<()> {
    async_io::block_on(run())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_overflow_invalidates_the_session() {
        let inbox = Events::new();
        let notify = inbox.handler("Page.javascriptDialogOpening");
        for _ in 0..MAX_EVENTS {
            notify(json::Value::Null);
        }
        assert_eq!(inbox.take().unwrap().len(), MAX_EVENTS);
        for _ in 0..=MAX_EVENTS {
            notify(json::Value::Null);
        }
        assert!(inbox.take().is_err());
        assert!(inbox.take().is_err());
    }

    #[test]
    fn only_contract_calls_reach_the_sdk() {
        for name in [
            "Browser.getVersion",
            "Browser.setDownloadBehavior",
            "Target.getTargets",
            "Target.setDiscoverTargets",
            "Target.closeTarget",
        ] {
            let request = format!(r#"{{"method":"{name}","params":{{}}}}"#);
            let Call::Session(method, _) = parse(&request).unwrap() else { panic!("{name}") };
            assert_eq!(method.name(), name);
        }
        for name in [
            "Accessibility.getFullAXTree",
            "Page.captureScreenshot",
            "Page.bringToFront",
            "Page.enable",
            "Page.handleJavaScriptDialog",
            "DOM.getNodeForLocation",
            "DOM.describeNode",
            "DOM.getDocument",
            "DOM.querySelector",
            "DOM.setFileInputFiles",
            "Input.dispatchMouseEvent",
        ] {
            let request = format!(r#"{{"method":"{name}","params":{{}}}}"#);
            let Call::Tab(method, _) = parse(&request).unwrap() else { panic!("{name}") };
            assert_eq!(method.name(), name);
        }
        assert!(parse(r#"{"method":"detach","params":{}}"#).is_err());
        assert!(parse(r#"{"method":"Page.unknown","params":null}"#).is_err());
    }
}
