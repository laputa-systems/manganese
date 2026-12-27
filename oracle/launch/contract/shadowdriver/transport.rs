use std::io::{self, BufRead};
use std::sync::mpsc;
use std::time::Duration;

use miniserde::{Deserialize, Serialize, json};
use shadowdriver::crawler::{CrawlerSession, CrawlerTab, TabOptions};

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

async fn exchange(
    session: &CrawlerSession,
    tab: &CrawlerTab,
    lines: &mut impl Iterator<Item = io::Result<String>>,
) -> Result<()> {
    let (sender, events) = mpsc::channel();
    let collect = |name: &'static str| {
        let sender = sender.clone();
        Box::new(move |params| {
            let _ = sender.send(Event { method: name.into(), params });
        })
    };
    let dialog = "Page.javascriptDialogOpening";
    let begin = "Browser.downloadWillBegin";
    let progress = "Browser.downloadProgress";
    let _handlers = [
        tab.add_handler(dialog, collect(dialog)),
        session.add_handler(begin, collect(begin)),
        session.add_handler(progress, collect(progress)),
    ];
    println!("attached");
    for line in lines {
        let Request { method, params } = json::from_str(&line?)?;
        let reply = match (method.as_str(), params) {
            ("detach", json::Value::Null) => return Ok(()),
            ("events", json::Value::Null) => {
                println!("{}", json::to_string(&events.try_iter().collect::<Vec<_>>()));
                continue;
            }
            ("navigate", json::Value::String(url)) => {
                tab.navigate(&url, "load", Duration::from_secs(15)).await?;
                tab.document_ready(Duration::from_secs(15)).await?;
                json::Value::Null
            }
            ("evaluate", json::Value::String(expression)) => tab.evaluate(&expression).await?,
            ("cookies", json::Value::Null) => tab.get_cookies().await?,
            ("activate", json::Value::Null) => {
                tab.activate().await?;
                json::Value::Null
            }
            ("click", point) => {
                let Point { x, y } = json::from_str(&json::to_string(&point))?;
                tab.human_click(x, y).await?;
                json::Value::Null
            }
            ("Browser.getVersion" | "Browser.setDownloadBehavior" | "Target.getTargets"
                | "Target.setDiscoverTargets" | "Target.closeTarget", params) => {
                session.command(&method, params).await?
            }
            ("Accessibility.getFullAXTree" | "Page.captureScreenshot" | "Page.bringToFront"
                | "Page.enable" | "Page.handleJavaScriptDialog" | "DOM.getNodeForLocation"
                | "DOM.describeNode" | "DOM.getDocument" | "DOM.querySelector"
                | "DOM.setFileInputFiles" | "Input.dispatchMouseEvent", params) => {
                tab.command(&method, params).await?
            }
            _ => return Err("invalid SDK request".into()),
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
