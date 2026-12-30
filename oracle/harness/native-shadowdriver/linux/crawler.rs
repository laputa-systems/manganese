use std::error::Error;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use miniserde::json::{self, Value};
use shadowdriver::{BrowserInstrumentation, CrawlerSession, CrawlerTab, TabOptions};

#[path = "manganese/hosts.rs"]
mod hosts;
#[path = "manganese/render.rs"]
mod render;
mod support;
use support::http::{LocalHttpServer, Request, Response};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const TITLE: &str = "<!doctype html><title>Tea counter</title>";
const STYLE: &str = concat!(
    "body{margin:0}#tea{width:160px;height:40px}.open{background:#ffd365}",
    ".ordering{background:#dceaff}.served{background:#baf2b0}.unavailable{background:#ffccb0}.hidden{display:none}",
);
const COUNTER: &str = "<div id=tea>Order tea</div><div id=stock class=hidden>Checking stock</div>";
const SCRIPT: &str = concat!(
    "let tea=document.getElementById('tea');let readiness=document.readyState;",
    "window.addEventListener('load',function(){readiness+=document.readyState},{once:true});",
    "document.addEventListener('DOMContentLoaded',function(){readiness+=document.readyState;",
    "tea.className='open';let xhr;",
    "tea.addEventListener('click', function(event){",
    "if (!event.isTrusted || event.detail!==1 || event.target!==tea) return;",
    "if (tea.className==='ordering'){xhr.abort();return}",
    "document.cookie='order=spoof; Path=/stock';document.cookie='basket=tea; Path=/menu';",
    "tea.className='ordering';xhr=new XMLHttpRequest();",
    "xhr.onabort=function(){tea.className='open'};",
    "xhr.open('GET','/stock?item=tea');",
    "xhr.onload=function(){if (this.status===200 && this.responseText==='in stock'){",
    "const stock=document.getElementById('stock');stock.firstChild.data=this.responseText;",
    "stock.className='available';",
    "queueMicrotask(()=>{document.cookie='basket=; Path=/menu; Max-Age=0';",
    "let count=+localStorage.getItem('tea');localStorage.setItem('tea',count+1);tea.className='served'})}};",
    "xhr.onerror=function(){if(this.status===0)tea.className='unavailable'};xhr.send()});",
    "},{once:true})",
);

const HISTORY: &str = concat!(
    "<!doctype html><title>Receipts</title><div id=orders>No orders</div>",
    "<script>let count=localStorage.getItem('tea');if(count){",
    "document.getElementById('orders').firstChild.data='Tea orders: '+count}</script>",
);

fn menu() -> String {
    format!("{TITLE}<style>{STYLE}</style><body>{COUNTER}<script>{SCRIPT}</script>")
}

fn long_menu() -> String {
    format!("{TITLE}<link rel=stylesheet href=menu.css><body><div style='height:720px'></div>\
        {COUNTER}<div style='height:360px'></div><script src=menu.js></script>")
}

struct Browser(Child);

impl Drop for Browser {
    fn drop(&mut self) {
        if let Err(error) = self.0.kill() { eprintln!("browser cleanup failed {error}"); }
        if let Err(error) = self.0.wait() { eprintln!("browser wait failed {error}"); }
    }
}

impl Browser {
    fn launch() -> Result<(Self, String)> {
        let mut browser = Self(Command::new(std::env::var_os("MANGANESE").ok_or("missing MANGANESE")?)
            .args(["--headless", "--remote-debugging-port=0", "--user-data-dir"])
            .arg(std::env::var_os("MANGANESE_TEST_PROFILE").ok_or("missing private test profile")?)
            .arg("about:blank")
            .stdin(Stdio::null()).stderr(Stdio::piped()).spawn()?);
        let mut line = String::new();
        BufReader::new(browser.0.stderr.as_mut().ok_or("missing browser log")?).read_line(&mut line)?;
        let url = line.trim().strip_prefix("DevTools listening on ").ok_or_else(|| format!("startup failed {line}"))?;
        assert!(url.starts_with("ws://127.0.0.1:"));
        Ok((browser, url.to_owned()))
    }

    fn sample(&self, tabs: usize) -> Result<()> {
        let pid = self.0.id();
        let deadline = Instant::now() + Duration::from_secs(5);
        let pages = loop {
            let children = fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))?;
            let pids: Vec<u32> = children.split_whitespace().map(str::parse).collect::<std::result::Result<_, _>>()?;
            if pids.len() == tabs + 1 { break pids; }
            if Instant::now() >= deadline {
                return Err(format!("expected {} pages, found {pids:?}", tabs + 1).into());
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut total = [0; 3];
        let browser = resident(pid)?;
        for page in pages {
            let rss = resident(page)?;
            for (sum, kib) in total.iter_mut().zip(rss) { *sum += kib; }
        }
        println!("tabs={tabs} browser={browser:?} pages_including_blank={total:?} KiB [anonymous, file, shared]");
        Ok(())
    }

    fn exited(&mut self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.0.try_wait()? {
                assert!(status.success(), "browser exited with {status}");
                return Ok(());
            }
            if Instant::now() >= deadline { return Err("Browser.close timed out".into()); }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn resident(pid: u32) -> Result<[u64; 3]> {
    let status = fs::read_to_string(format!("/proc/{pid}/status"))?;
    let amount = |name: &str| -> Result<u64> {
        let value = status.lines().find_map(|line| line.strip_prefix(name)).ok_or("missing RSS field")?;
        Ok(value.trim().strip_suffix(" kB").ok_or("unknown RSS unit")?.parse()?)
    };
    Ok([amount("RssAnon:")?, amount("RssFile:")?, amount("RssShmem:")?])
}

fn field<'a>(value: &'a Value, name: &str) -> Result<&'a Value> {
    let Value::Object(fields) = value else { return Err("expected an object".into()); };
    fields.get(name).ok_or_else(|| format!("missing {name}").into())
}

fn text(value: &Value) -> Result<&str> {
    let Value::String(s) = value else { return Err("expected text".into()); };
    Ok(s)
}

fn integer(value: &Value) -> Result<u32> {
    match value {
        Value::Number(json::Number::U64(n)) => Ok((*n).try_into()?),
        Value::Number(json::Number::I64(n)) => Ok((*n).try_into()?),
        Value::Number(json::Number::F64(n)) if f64::from(*n as u32) == *n => Ok(*n as u32),
        _ => Err("expected an unsigned 32-bit integer".into()),
    }
}

enum Order { Open, Ordering, Served, Unavailable }

async fn check_order(tab: &CrawlerTab, state: Order) -> Result<()> {
    assert_eq!(text(&tab.evaluate("document.title").await?)?, "Tea counter");
    let heap = tab.command("Runtime.getHeapUsage", json::from_str("{}")?).await?;
    let used = integer(field(&heap, "usedSize")?)?;
    let total = integer(field(&heap, "totalSize")?)?;
    assert!(0 < used && used <= total);
    let counters = tab.command("Memory.getDOMCounters", json::from_str("{}")?).await?;
    assert_eq!(integer(field(&counters, "jsEventListeners")?)?, 1);
    let tree = tab.command("DOM.getDocument", json::from_str(r#"{"depth":-1}"#)?).await?;
    let id = field(field(&tree, "root")?, "nodeId")?;
    let query = format!(r#"{{"nodeId":{}}}"#, json::to_string(id));
    let document = tab.command("DOM.getOuterHTML", json::from_str(&query)?).await?;
    let html = text(field(&document, "outerHTML")?)?;
    let (class, stock, label) = match state {
        Order::Open => ("open", "hidden", "Checking stock"),
        Order::Ordering => ("ordering", "hidden", "Checking stock"),
        Order::Served => ("served", "available", "in stock"),
        Order::Unavailable => ("unavailable", "hidden", "Checking stock"),
    };
    assert!(html.contains(&format!(r#"<div id="tea" class="{class}">Order tea</div>"#)), "{html}");
    assert!(html.contains(&format!(r#"<div id="stock" class="{stock}">{label}</div>"#)), "{html}");
    Ok(())
}

async fn capture(tab: &CrawlerTab, state: Order) -> Result<Vec<u8>> {
    check_order(tab, state).await?;
    screenshot(tab, 800, 600).await
}

async fn screenshot(tab: &CrawlerTab, width: u32, height: u32) -> Result<Vec<u8>> {
    screenshot_at(tab, width, height, width, 0).await
}

async fn screenshot_at(tab: &CrawlerTab, width: u32, height: u32, client: u32, y: u32) -> Result<Vec<u8>> {
    let layout = tab.command("Page.getLayoutMetrics", json::from_str("{}")?).await?;
    assert_eq!(integer(&tab.evaluate("scrollY").await?)?, y);
    assert_eq!(integer(&tab.evaluate("pageYOffset").await?)?, y);
    for name in ["layoutViewport", "cssLayoutViewport"] {
        let viewport = field(&layout, name)?;
        assert_eq!(integer(field(viewport, "pageY")?)?, y);
        assert_eq!(integer(field(viewport, "clientWidth")?)?, client);
        assert_eq!(integer(field(viewport, "clientHeight")?)?, height);
    }
    let image = tab.command("Page.captureScreenshot", json::from_str(r#"{"format":"png"}"#)?).await?;
    png(&image, width, height)
}

async fn full_document(tab: &CrawlerTab) -> Result<Vec<u8>> {
    let layout = tab.command("Page.getLayoutMetrics", json::from_str("{}")?).await?;
    let content = field(&layout, "cssContentSize")?;
    let width = integer(field(content, "width")?)?;
    let height = integer(field(content, "height")?)?;
    assert_eq!(width, 785);
    assert!(height >= 1120, "long menu height {height}");
    let params = json::from_str(r#"{"format":"png","fromSurface":true,"captureBeyondViewport":true}"#)?;
    let image = tab.command("Page.captureScreenshot", params).await?;
    png(&image, width, height)
}

fn png_height(image: &[u8]) -> Result<u32> {
    let height = image.get(20..24).ok_or("truncated screenshot height")?;
    Ok(u32::from_be_bytes(height.try_into()?))
}

fn png(image: &Value, width: u32, height: u32) -> Result<Vec<u8>> {
    let png = base64::engine::general_purpose::STANDARD.decode(text(field(image, "data")?)?)?;
    assert_eq!(png.get(..8), Some(b"\x89PNG\r\n\x1a\n".as_slice()));
    let dimensions = png.get(16..24).ok_or("truncated screenshot header")?;
    assert_eq!(&dimensions[..4], &width.to_be_bytes());
    assert_eq!(png_height(&png)?, height);
    Ok(png)
}

const TAB_READINESS: &str = include_str!("../ts/browser/generated/crawler/tab_readiness.js");

async fn pending_xhr(tab: &CrawlerTab) -> Result<u32> {
    integer(field(&tab.evaluate(TAB_READINESS).await?, "pendingXhr")?)
}

async fn open(session: &CrawlerSession, server: &LocalHttpServer, instrumentation: BrowserInstrumentation) -> Result<CrawlerTab> {
    let tab = session.new_tab(TabOptions {
        viewport_width: 800, viewport_height: 600, apply_stealth: false, ..Default::default()
    }).await?;
    let (tx, rx) = mpsc::sync_channel(1);
    let _finished = tab.add_handler("Network.loadingFinished", Box::new(move |event| {
        if let Err(error) = tx.try_send(event) { eprintln!("unexpected completion {error}"); }
    }));
    tab.navigate(&server.url("/menu"), "complete", Duration::from_secs(5)).await?;
    let completed = rx.recv_timeout(Duration::from_secs(3))?;
    let request_id = text(field(&completed, "requestId")?)?;
    assert_eq!(tab.response_body(request_id, 4096).await?, menu().as_bytes());
    assert_eq!(text(&tab.evaluate("readiness").await?)?, "loadinginteractivecomplete");
    let snapshot = tab.evaluate(TAB_READINESS).await?;
    assert!(matches!(field(&snapshot, "documentReady")?, Value::Bool(true)));
    let mutation = match field(&snapshot, "lastMutation")? {
        Value::Number(json::Number::F64(timestamp)) => *timestamp,
        value => f64::from(integer(value)?),
    };
    match instrumentation {
        BrowserInstrumentation::Passive => assert_eq!(mutation, 0.0),
        BrowserInstrumentation::InstrumentedCapture => assert!(mutation.is_finite() && mutation >= 0.0),
    }
    for name in ["pendingAnimationFrames", "pendingNetwork", "pendingTimers", "pendingXhr"] {
        assert_eq!(integer(field(&snapshot, name)?)?, 0, "{name}");
    }
    assert_eq!(text(&tab.evaluate("document.getElementById('tea').className").await?)?, "open");
    Ok(tab)
}

async fn wheel(tab: &CrawlerTab, delta: i32, y: u32, document: &[u8]) -> Result<Vec<u8>> {
    let input = format!(r#"{{"type":"mouseWheel","x":80,"y":300,"deltaX":0,"deltaY":{delta}}}"#);
    tab.command("Input.dispatchMouseEvent", json::from_str(&input)?).await?;
    let visible = screenshot_at(tab, 800, 600, 785, y).await?;
    assert!(full_document(tab).await? == document, "wheel scroll changed document capture at y={y}");
    Ok(visible)
}

async fn receipts(tab: &CrawlerTab, server: &LocalHttpServer) -> Result<Vec<u8>> {
    tab.navigate(&server.url("/history"), "complete", Duration::from_secs(5)).await?;
    assert_eq!(text(&tab.evaluate("document.title").await?)?, "Receipts");
    assert_eq!(text(&tab.evaluate("document.getElementById('orders').textContent").await?)?, "Tea orders: 2");
    screenshot(tab, 800, 600).await
}

async fn order_below_fold(
    tab: &CrawlerTab, server: &LocalHttpServer, orders: &mpsc::Receiver<mpsc::SyncSender<Response>>,
) -> Result<()> {
    let (sent, received) = mpsc::sync_channel(3);
    let network = tab.add_handler("Network.responseReceived", Box::new(move |event| {
        if let Err(error) = sent.try_send(event) { eprintln!("unexpected menu resource {error}"); }
    }));
    tab.navigate(&server.url("/menu/long"), "complete", Duration::from_secs(5)).await?;
    let page = long_menu();
    for (kind, path, bytes) in [
        ("Document", "/menu/long", page.as_bytes()),
        ("Stylesheet", "/menu/menu.css", STYLE.as_bytes()),
        ("Script", "/menu/menu.js", SCRIPT.as_bytes()),
    ] {
        let response = received.recv_timeout(Duration::from_secs(5))?;
        assert_eq!(text(field(&response, "type")?)?, kind);
        assert_eq!(text(field(field(&response, "response")?, "url")?)?, server.url(path));
        let id = text(field(&response, "requestId")?)?;
        assert_eq!(tab.response_body(id, 4096).await?, bytes, "{path}");
    }
    drop(network);
    let top = screenshot_at(tab, 800, 600, 785, 0).await?;
    let full = full_document(tab).await?;
    let document = tab.command("DOM.getDocument", json::from_str(r#"{"depth":0}"#)?).await?;
    let root = field(field(&document, "root")?, "nodeId")?;
    let query = format!(r##"{{"nodeId":{},"selector":"#tea"}}"##, json::to_string(root));
    let target = tab.command("DOM.querySelector", json::from_str(&query)?).await?;
    let target = json::to_string(&target);
    tab.command("DOM.scrollIntoViewIfNeeded", json::from_str(&target)?).await?;
    let quads = tab.command("DOM.getContentQuads", json::from_str(&target)?).await?;
    assert_eq!(json::to_string(field(&quads, "quads")?), "[[0,280,160,280,160,320,0,320]]");
    let revealed = screenshot_at(tab, 800, 600, 785, 440).await?;
    assert!(full_document(tab).await? == full, "viewport offset changed the full page");
    assert!(revealed != top, "order was never revealed");
    assert!(wheel(tab, -440, 0, &full).await? == top, "wheel did not restore the top");
    assert!(wheel(tab, 440, 440, &full).await? == revealed, "wheel did not reveal the order");
    let (finished, responses) = mpsc::sync_channel(1);
    let _handler = tab.add_handler("Network.loadingFinished", Box::new(move |event| {
        if let Err(error) = finished.try_send(event) { eprintln!("unexpected completion {error}"); }
    }));
    tab.human_click(20., 290.).await?;
    let release = orders.recv_timeout(Duration::from_secs(5))?;
    check_order(tab, Order::Ordering).await?;
    let pending = screenshot_at(tab, 800, 600, 785, 440).await?;
    assert!(pending != revealed);
    release.send(Response::ok("text/plain", "in stock"))?;
    let completed = responses.recv_timeout(Duration::from_secs(5))?;
    let id = text(field(&completed, "requestId")?)?;
    assert_eq!(tab.response_body(id, 4096).await?, b"in stock");
    check_order(tab, Order::Served).await?;
    let complete = full_document(tab).await?;
    assert!(complete != full && full_document(tab).await? == complete);
    let served = screenshot_at(tab, 800, 600, 785, 440).await?;
    assert!(served != pending && served != revealed);
    assert!(png_height(&complete)? > png_height(&full)?, "stock label did not extend the menu");
    assert!(wheel(tab, -440, 0, &complete).await? != top, "scrollbar missed new menu height");
    assert!(wheel(tab, 440, 440, &complete).await? == served, "wheel did not restore the served order");
    Ok(())
}

#[test]
fn crawler_captures_independent_pages_and_releases_them() -> Result<()> {
    crawl(BrowserInstrumentation::Passive)
}

#[test]
fn crawler_tracks_requests_across_instrumented_pages() -> Result<()> {
    crawl(BrowserInstrumentation::InstrumentedCapture)
}

#[test]
fn concurrent_tabs_keep_request_and_fragment_ownership_after_cancellation() -> Result<()> {
    check_tab_ownership(NavigationOverlap::Independent)
}

#[test]
fn simultaneously_started_tab_navigations_both_reach_the_server() -> Result<()> {
    check_tab_ownership(NavigationOverlap::Required)
}

#[derive(Clone, Copy)]
enum NavigationOverlap { Independent, Required }

fn check_tab_ownership(overlap: NavigationOverlap) -> Result<()> {
    let (held, requests) = mpsc::sync_channel(1);
    let arrivals = Arc::new((Mutex::new(std::collections::BTreeSet::new()), Condvar::new()));
    let fixture_arrivals = Arc::clone(&arrivals);
    let server = LocalHttpServer::bind_handler(move |request: &Request| match request.target.as_str() {
        "/first" | "/second" => {
            if matches!(overlap, NavigationOverlap::Required) {
                let (paths, changed) = &*arrivals;
                let mut paths = paths.lock().expect("fixture arrivals");
                paths.insert(request.target.clone());
                changed.notify_all();
                let (paths, _) = changed.wait_timeout_while(paths, Duration::from_secs(5), |paths| paths.len() < 2).expect("arrival wait");
                if paths.len() < 2 {
                    eprintln!("concurrent navigation timed out after {paths:?}");
                    return Response::not_found();
                }
            }
            match request.target.as_str() {
                "/first" => Response::ok("text/html", "<!doctype html><title>First</title><p>first body</p>"),
                _ => Response::ok("text/html", "<!doctype html><title>Second</title><p>second body</p>"),
            }
        }
        "/held" => {
            let (release, response) = mpsc::sync_channel(1);
            if held.send(release).is_err() { return Response::not_found(); }
            response.recv_timeout(Duration::from_secs(8)).unwrap_or_else(|_| Response::not_found())
        }
        _ => Response::not_found(),
    });
    if matches!(overlap, NavigationOverlap::Required) {
        std::thread::scope(|scope| -> Result<()> {
            let first = scope.spawn(|| fixture_request(&server, "/first"));
            let second = scope.spawn(|| fixture_request(&server, "/second"));
            assert!(first.join().map_err(|_| "first fixture client panicked")??.contains("first body"));
            assert!(second.join().map_err(|_| "second fixture client panicked")??.contains("second body"));
            Ok(())
        })?;
        fixture_arrivals.0.lock().expect("fixture arrivals").clear();
    }
    let (mut browser, url) = Browser::launch()?;
    async_io::block_on(async {
        let session = CrawlerSession::connect_external_with_instrumentation(
            url, false, BrowserInstrumentation::Passive,
        ).await?;
        let first = session.new_tab(TabOptions::default()).await?;
        let second = session.new_tab(TabOptions::default()).await?;
        let (first_sent, first_events) = mpsc::sync_channel(8);
        let (second_sent, second_events) = mpsc::sync_channel(8);
        let (request_sent, request_events) = mpsc::sync_channel(8);
        let (failure_sent, failure_events) = mpsc::sync_channel(8);
        let _first_response = first.add_handler("Network.responseReceived", Box::new(move |event| {
            if let Err(error) = first_sent.try_send(event) { eprintln!("unexpected first response {error}"); }
        }));
        let _second_response = second.add_handler("Network.responseReceived", Box::new(move |event| {
            if let Err(error) = second_sent.try_send(event) { eprintln!("unexpected second response {error}"); }
        }));
        let _request = first.add_handler("Network.requestWillBeSent", Box::new(move |event| {
            if let Err(error) = request_sent.try_send(event) { eprintln!("unexpected request {error}"); }
        }));
        let _failure = first.add_handler("Network.loadingFailed", Box::new(move |event| {
            if let Err(error) = failure_sent.try_send(event) { eprintln!("unexpected failure {error}"); }
        }));
        let first_url = format!("{}#alpha", server.url("/first"));
        let second_url = format!("{}#beta", server.url("/second"));
        for result in shadowdriver::rt::join_all([(first.clone(), first_url), (second.clone(), second_url)]
            .into_iter().map(|(tab, url)| async move { tab.navigate(&url, "complete", Duration::from_secs(5)).await })).await {
            result?;
        }
        let first_event = first_events.recv_timeout(Duration::from_secs(5))?;
        let second_event = second_events.recv_timeout(Duration::from_secs(5))?;
        assert_eq!(text(field(field(&first_event, "response")?, "url")?)?, server.url("/first"));
        assert_eq!(text(field(field(&second_event, "response")?, "url")?)?, server.url("/second"));
        let first_id = text(field(&first_event, "requestId")?)?;
        let second_id = text(field(&second_event, "requestId")?)?;
        assert_ne!(first_id, second_id);
        assert_eq!(first.response_body(first_id, 4096).await?, b"<!doctype html><title>First</title><p>first body</p>");
        assert_eq!(second.response_body(second_id, 4096).await?, b"<!doctype html><title>Second</title><p>second body</p>");
        assert!(first.response_body(second_id, 4096).await.is_err());
        assert!(second.response_body(first_id, 4096).await.is_err());
        assert_eq!(text(&first.evaluate("document.title + '|' + location.hash + '|' + document.body.textContent").await?)?, "First|#alpha|first body");
        assert_eq!(text(&second.evaluate("document.title + '|' + location.hash + '|' + document.body.textContent").await?)?, "Second|#beta|second body");
        first.evaluate("fetch('/held').catch(() => {}); 'started'").await?;
        let release = requests.recv_timeout(Duration::from_secs(5))?;
        let mut held_id = None;
        for _ in 0..8 {
            let event = request_events.recv_timeout(Duration::from_secs(5))?;
            if text(field(field(&event, "request")?, "url")?)? == server.url("/held") {
                held_id = Some(text(field(&event, "requestId")?)?.to_owned());
                break;
            }
        }
        let held_id = held_id.ok_or("missing held request")?;
        first.navigate("data:text/html,<title>Replacement</title>", "complete", Duration::from_secs(5)).await?;
        let failed = failure_events.recv_timeout(Duration::from_secs(5))?;
        assert_eq!(text(field(&failed, "requestId")?)?, held_id);
        assert!(matches!(field(&failed, "canceled")?, Value::Bool(true)));
        release.send(Response::ok("text/plain", "late"))?;
        assert_eq!(text(&first.evaluate("document.title").await?)?, "Replacement");
        assert_eq!(text(&second.evaluate("document.title + '|' + location.hash + '|' + document.body.textContent").await?)?, "Second|#beta|second body");
        first.close().await?;
        assert_eq!(text(&second.evaluate("document.title + location.hash").await?)?, "Second#beta");
        assert_eq!(second.response_body(second_id, 4096).await?, b"<!doctype html><title>Second</title><p>second body</p>");
        second.close().await?;
        browser.sample(0)?;
        session.command("Browser.close", json::from_str("{}")?).await?;
        session.close(false).await;
        browser.exited()?;
        Ok::<(), Box<dyn Error>>(())
    })?;
    Ok(())
}

fn fixture_request(server: &LocalHttpServer, path: &str) -> std::io::Result<String> {
    let address = server.url(path);
    let address = address.strip_prefix("http://").ok_or_else(|| std::io::Error::other("fixture URL is not HTTP"))?;
    let authority = address.split('/').next().ok_or_else(|| std::io::Error::other("missing fixture authority"))?;
    let mut stream = std::net::TcpStream::connect(authority)?;
    stream.set_read_timeout(Some(Duration::from_secs(7)))?;
    write!(stream, "GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n")?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    Ok(response)
}

fn order_server() -> (LocalHttpServer, mpsc::Receiver<mpsc::SyncSender<Response>>) {
    let (order, ordered) = mpsc::sync_channel(1);
    let server = LocalHttpServer::bind_handler(move |request: &Request| match request.target.as_str() {
        "/menu" if request.method == "GET" => Response::ok("text/html", menu())
            .with_header("Set-Cookie", "order=tea; Path=/stock; HttpOnly; SameSite=Strict"),
        "/history" if request.method == "GET" => Response::ok("text/html", HISTORY),
        "/menu/long" if request.method == "GET" => Response::ok("text/html", long_menu()),
        "/menu/menu.css" if request.method == "GET" => Response::ok("text/css", STYLE),
        "/menu/menu.js" if request.method == "GET" => Response::ok("text/javascript", SCRIPT),
        "/stock?item=tea" if request.method == "GET" => {
            let mut cookies = request.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("cookie"));
            if !matches!(cookies.next(), Some((_, value)) if value == "order=tea") || cookies.next().is_some() {
                return Response::not_found();
            }
            let (reply, wait) = mpsc::sync_channel(1);
            if order.try_send(reply).is_err() { return Response::not_found(); }
            wait.recv_timeout(Duration::from_secs(8)).unwrap_or_else(|_| Response::not_found())
        }
        _ => Response::not_found(),
    });
    (server, ordered)
}

fn crawl(instrumentation: BrowserInstrumentation) -> Result<()> {
    let tracked = u32::from(instrumentation == BrowserInstrumentation::InstrumentedCapture);
    let (server, ordered) = order_server();
    let (mut browser, url) = Browser::launch()?;
    async_io::block_on(async {
        let session = CrawlerSession::connect_external_with_instrumentation(
            url.clone(), false, instrumentation,
        ).await?;
        browser.sample(0)?;
        let first = open(&session, &server, instrumentation).await?;
        let identity = session.provenance().await?;
        assert!(identity.product.starts_with("Manganese/"), "product {}", identity.product);
        assert_eq!(identity.js_version, "Vanadium");
        assert_eq!(identity.user_agent, text(&first.evaluate("navigator.userAgent").await?)?);
        assert!(identity.observed_extension_ids.is_empty(), "extensions {:?}", identity.observed_extension_ids);
        let expected = capture(&first, Order::Open).await?;
        assert_eq!(integer(&first.evaluate("localStorage.length").await?)?, 0);
        let menu = first.command("Network.getCookies", json::from_str("{}")?).await?;
        assert_eq!(json::to_string(field(&menu, "cookies")?), "[]");
        let lookup = format!(r#"{{"urls":["{}"]}}"#, server.url("/stock?item=tea"));
        let stock = first.command("Network.getCookies", json::from_str(&lookup)?).await?;
        let Value::Array(cookies) = field(&stock, "cookies")? else { return Err("expected cookies".into()); };
        assert_eq!(cookies.len(), 1);
        assert_eq!(text(field(&cookies[0], "name")?)?, "order");
        assert_eq!(text(field(&cookies[0], "path")?)?, "/stock");
        assert!(matches!(field(&cookies[0], "httpOnly")?, Value::Bool(true)));
        browser.sample(1)?;
        let mut tabs = vec![first];
        for _ in 1..10 {
            let page = open(&session, &server, instrumentation).await?;
            assert!(capture(&page, Order::Open).await? == expected, "different pixels in a fresh tab");
            tabs.push(page);
        }
        browser.sample(10)?;
        let (finished, responses) = mpsc::sync_channel(1);
        let stock = tabs[0].add_handler("Network.loadingFinished", Box::new(move |event| {
            if let Err(error) = finished.try_send(event) { eprintln!("unexpected completion {error}"); }
        }));
        tabs[0].human_click(20., 10.).await?;
        let release = ordered.recv_timeout(Duration::from_secs(5))?;
        assert_eq!(pending_xhr(&tabs[0]).await?, tracked);
        assert_eq!(pending_xhr(&tabs[9]).await?, 0);
        let pending = capture(&tabs[0], Order::Ordering).await?;
        assert_eq!(text(&tabs[9].evaluate("document.cookie").await?)?, "basket=tea");
        assert!(pending != expected, "click did not repaint");
        assert!(tabs[9].set_viewport(480, 300).await?);
        assert!(screenshot(&tabs[9], 480, 300).await? != expected);
        assert!(capture(&tabs[0], Order::Ordering).await? == pending, "viewport changed on another tab");
        tabs[9].clear_viewport().await?;
        assert!(capture(&tabs[9], Order::Open).await? == expected, "viewport or order state leaked");
        release.send(Response::ok("text/plain; charset=utf-8", "in stock"))?;
        let completed = responses.recv_timeout(Duration::from_secs(5))?;
        let id = text(field(&completed, "requestId")?)?;
        assert_eq!(tabs[0].response_body(id, 4096).await?, b"in stock");

        assert_eq!(text(&tabs[0].evaluate("document.getElementById('tea').className").await?)?, "served");
        assert_eq!(pending_xhr(&tabs[0]).await?, 0);
        let served = capture(&tabs[0], Order::Served).await?;
        assert_eq!(text(&tabs[9].evaluate("localStorage.getItem('tea')").await?)?, "1");
        assert_eq!(text(&tabs[9].evaluate("document.cookie").await?)?, "");
        assert!(served != pending && served != expected, "order response did not repaint");
        for other in &tabs[1..] {
            assert!(capture(other, Order::Open).await? == expected, "response leaked between tabs");
        }
        drop(stock);

        let (failed, failures) = mpsc::sync_channel(2);
        let handlers: Vec<_> = tabs[1..4].iter().map(|tab| {
            let failed = failed.clone();
            tab.add_handler("Network.loadingFailed", Box::new(move |event| {
                if let Err(error) = failed.try_send(event) { eprintln!("unexpected failure {error}"); }
            }))
        }).collect();
        tabs[1].human_click(20., 10.).await?;
        let release = ordered.recv_timeout(Duration::from_secs(5))?;
        let mut denied = Response::ok("text/plain", "");
        denied.status = 302;
        denied.headers.push(("Location".into(), "http://127.0.0.1:1/foreign".into()));
        release.send(denied)?;
        let failure = failures.recv_timeout(Duration::from_secs(5))?;
        assert_eq!(text(field(&failure, "type")?)?, "XHR");
        assert_eq!(text(field(&failure, "errorText")?)?, "net::ERR_BLOCKED_BY_CLIENT");
        assert!(matches!(field(&failure, "canceled")?, Value::Bool(false)));
        let unavailable = capture(&tabs[1], Order::Unavailable).await?;
        assert!(unavailable != served && unavailable != pending && unavailable != expected);

        tabs[2].human_click(20., 10.).await?;
        let release = ordered.recv_timeout(Duration::from_secs(5))?;
        assert!(capture(&tabs[2], Order::Ordering).await? == pending);
        tabs[2].navigate("data:text/html,<title>Replacement</title>", "complete", Duration::from_secs(5)).await?;
        let canceled = failures.recv_timeout(Duration::from_secs(5))?;
        assert_eq!(text(field(&canceled, "type")?)?, "XHR");
        assert_eq!(text(field(&canceled, "errorText")?)?, "net::ERR_ABORTED");
        assert!(matches!(field(&canceled, "canceled")?, Value::Bool(true)));
        release.send(Response::ok("text/plain", "in stock"))?;
        assert_eq!(text(&tabs[2].evaluate("document.title").await?)?, "Replacement");
        assert_eq!(text(&tabs[2].evaluate("typeof tea").await?)?, "undefined");

        tabs[3].human_click(20., 10.).await?;
        let release = ordered.recv_timeout(Duration::from_secs(5))?;
        assert_eq!(pending_xhr(&tabs[3]).await?, tracked);
        assert!(capture(&tabs[3], Order::Ordering).await? == pending);
        tabs[3].human_click(20., 10.).await?;
        let aborted = failures.recv_timeout(Duration::from_secs(5))?;
        assert_eq!(text(field(&aborted, "type")?)?, "XHR");
        assert_eq!(text(field(&aborted, "errorText")?)?, "net::ERR_ABORTED");
        assert!(matches!(field(&aborted, "canceled")?, Value::Bool(true)));
        browser.sample(10)?;
        release.send(Response::ok("text/plain", "in stock")
            .with_header("Set-Cookie", "order=stale; Path=/stock; HttpOnly; SameSite=Strict"))?;
        assert_eq!(pending_xhr(&tabs[3]).await?, 0);
        assert!(capture(&tabs[3], Order::Open).await? == expected);
        let current = tabs[3].command("Network.getCookies", json::from_str(&lookup)?).await?;
        let Value::Array(cookies) = field(&current, "cookies")? else { return Err("expected cookies".into()); };
        assert_eq!(cookies.len(), 1);
        assert_eq!(text(field(&cookies[0], "value")?)?, "tea");
        drop(handlers);

        assert_eq!(text(&tabs[0].evaluate("localStorage.getItem('tea')").await?)?, "1");
        order_below_fold(&tabs[9], &server, &ordered).await?;
        assert_eq!(text(&tabs[0].evaluate("localStorage.getItem('tea')").await?)?, "2");
        assert!(capture(&tabs[0], Order::Served).await? == served, "scroll leaked into another tab");
        for tab in tabs { tab.close().await?; }
        session.close(false).await;
        browser.sample(0)?;
        let reconnected = CrawlerSession::connect_external_with_instrumentation(
            url, false, instrumentation,
        ).await?;
        let page = open(&reconnected, &server, instrumentation).await?;
        assert_eq!(reconnected.provenance().await?.user_agent, identity.user_agent);
        assert!(capture(&page, Order::Open).await? == expected, "capture after reconnect differed");
        let history = receipts(&page, &server).await?;
        assert!(history != expected, "order history did not paint");
        page.close().await?;
        reconnected.command("Browser.close", json::from_str("{}")?).await?;
        reconnected.close(false).await;
        browser.exited()?;

        let (mut restarted, endpoint) = Browser::launch()?;
        let restored = CrawlerSession::connect_external_with_instrumentation(
            endpoint, false, instrumentation,
        ).await?;
        let page = open(&restored, &server, instrumentation).await?;
        assert!(receipts(&page, &server).await? == history, "order history changed after restart");
        page.close().await?;
        let requests = server.requests();
        for record in &requests {
            let mut agents = record.request.headers.iter().filter(|(key, _)| key.eq_ignore_ascii_case("User-Agent"));
            assert_eq!(agents.next().map(|(_, value)| value.as_str()), Some(identity.user_agent.as_str()));
            assert!(agents.next().is_none(), "duplicate User-Agent for {}", record.request.target);
        }
        let paths: Vec<_> = requests.iter().map(|record| record.request.target.as_str()).collect();
        let mut expected_paths = vec!["/menu"; 10];
        expected_paths.extend(["/stock?item=tea"; 4]);
        expected_paths.extend(["/menu/long", "/menu/menu.css", "/menu/menu.js", "/stock?item=tea", "/menu"]);
        expected_paths.extend(["/history", "/menu", "/history"]);
        assert_eq!(paths, expected_paths);
        restored.command("Browser.close", json::from_str("{}")?).await?;
        restored.close(false).await;
        restarted.exited()
    })
}
