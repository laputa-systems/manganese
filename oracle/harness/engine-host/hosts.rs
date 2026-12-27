use std::collections::BTreeSet;
use std::fs;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use miniserde::json::{self, Value};
use shadowdriver::{BrowserInstrumentation, CrawlerSession};

use super::support::http::{LocalHttpServer, Response};
use super::{Browser, Result, field, integer, menu, open, order_server, pending_xhr, resident, screenshot, text};

fn sample(browser: &Browser, tabs: usize) -> Result<()> {
    let mut pending = vec![browser.0.id()];
    let mut pids = BTreeSet::new();
    let mut anon = 0;
    while let Some(pid) = pending.pop() {
        if !pids.insert(pid) {
            continue;
        }
        anon += resident(pid)?[0];
        for task in fs::read_dir(format!("/proc/{pid}/task"))? {
            let path = task?.path().join("children");
            for child in fs::read_to_string(path)?.split_whitespace() {
                pending.push(child.parse()?);
            }
        }
    }
    println!("observed tabs {tabs} processes {} anonymous RSS {anon} KiB", pids.len());
    Ok(())
}

#[test]
fn passive() -> Result<()> {
    compare(BrowserInstrumentation::Passive)
}

#[test]
fn instrumented() -> Result<()> {
    compare(BrowserInstrumentation::InstrumentedCapture)
}

#[test]
fn origins() -> Result<()> {
    let mut servers = Vec::new();
    for _ in 0..10 {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        let server = LocalHttpServer::bind_handler_with_listener(listener, "127.0.0.1", 2, |request| {
            if request.method == "GET" && request.target == "/menu" {
                Response::ok("text/html", menu())
            } else {
                Response::not_found()
            }
        });
        servers.push(server);
    }
    let (mut browser, url) = Browser::launch()?;
    async_io::block_on(async {
        let mode = BrowserInstrumentation::Passive;
        let session = CrawlerSession::connect_external_with_instrumentation(url, false, mode).await?;
        let mut tabs = Vec::new();
        for (index, server) in servers.iter().enumerate() {
            let tab = open(&session, server, mode).await?;
            assert_eq!(text(&tab.evaluate("location.origin").await?)?, server.base_url());
            assert_eq!(integer(&tab.evaluate("localStorage.length").await?)?, 0);
            let put = format!("localStorage.setItem('counter','{index}'); localStorage.length");
            assert_eq!(integer(&tab.evaluate(&put).await?)?, 1);
            screenshot(&tab, 800, 600).await?;
            tabs.push(tab);
        }
        sample(&browser, 10)?;
        for (index, tab) in tabs.iter().enumerate() {
            let actual = tab.evaluate("localStorage.getItem('counter')").await?;
            assert_eq!(text(&actual)?, index.to_string());
        }
        for tab in tabs { tab.close().await?; }
        session.command("Browser.close", json::from_str("{}")?).await?;
        session.close(false).await;
        browser.exited()
    })
}

fn compare(mode: BrowserInstrumentation) -> Result<()> {
    let (server, ordered) = order_server();
    let (mut browser, url) = Browser::launch()?;
    async_io::block_on(async {
        let session = CrawlerSession::connect_external_with_instrumentation(url, false, mode).await?;
        sample(&browser, 0)?;
        let first = open(&session, &server, mode).await?;
        let identity = session.provenance().await?;
        println!("observed {} {}", identity.product, identity.js_version);
        assert_eq!(identity.user_agent, text(&first.evaluate("navigator.userAgent").await?)?);
        assert_eq!(integer(&first.evaluate("localStorage.length").await?)?, 0);
        let expected = screenshot(&first, 800, 600).await?;
        let lookup = format!(r#"{{"urls":["{}"]}}"#, server.url("/stock?item=tea"));
        let reply = first.command("Network.getCookies", json::from_str(&lookup)?).await?;
        let Value::Array(cookies) = field(&reply, "cookies")? else { return Err("expected cookies".into()); };
        assert_eq!(cookies.len(), 1);
        assert_eq!(text(field(&cookies[0], "name")?)?, "order");
        assert_eq!(text(field(&cookies[0], "path")?)?, "/stock");
        assert!(matches!(field(&cookies[0], "httpOnly")?, Value::Bool(true)));
        sample(&browser, 1)?;
        let mut tabs = vec![first];
        for _ in 1..10 {
            let tab = open(&session, &server, mode).await?;
            assert!(screenshot(&tab, 800, 600).await? == expected, "different pixels in a fresh tab");
            tabs.push(tab);
        }
        sample(&browser, 10)?;
        let (finished, responses) = mpsc::sync_channel(1);
        let listener = tabs[0].add_handler("Network.loadingFinished", Box::new(move |event| {
            if let Err(error) = finished.try_send(event) { eprintln!("unexpected completion {error}"); }
        }));
        tabs[0].human_click(20., 10.).await?;
        let release = ordered.recv_timeout(Duration::from_secs(5))?;
        assert_eq!(pending_xhr(&tabs[0]).await?, u32::from(mode == BrowserInstrumentation::InstrumentedCapture));
        assert_eq!(pending_xhr(&tabs[9]).await?, 0);
        assert_eq!(text(&tabs[9].evaluate("document.cookie").await?)?, "basket=tea");
        let pending = screenshot(&tabs[0], 800, 600).await?;
        assert!(pending != expected, "click did not repaint");
        assert!(tabs[9].set_viewport(480, 300).await?);
        assert!(screenshot(&tabs[9], 480, 300).await? != expected);
        assert!(screenshot(&tabs[0], 800, 600).await? == pending, "viewport changed on another tab");
        assert!(tabs[9].set_viewport(800, 600).await?);
        release.send(Response::ok("text/plain; charset=utf-8", "in stock"))?;
        let completed = responses.recv_timeout(Duration::from_secs(5))?;
        let id = text(field(&completed, "requestId")?)?;
        assert_eq!(tabs[0].response_body(id, 4096).await?, b"in stock");
        drop(listener);
        let deadline = Instant::now() + Duration::from_secs(3);
        while text(&tabs[0].evaluate("document.getElementById('tea').className").await?)? != "served" {
            if Instant::now() >= deadline { return Err("order was not delivered".into()); }
            async_io::Timer::after(Duration::from_millis(20)).await;
        }
        assert_eq!(pending_xhr(&tabs[0]).await?, 0);
        assert_eq!(text(&tabs[9].evaluate("localStorage.getItem('tea')").await?)?, "1");
        assert_eq!(text(&tabs[9].evaluate("document.cookie").await?)?, "");
        let served = screenshot(&tabs[0], 800, 600).await?;
        assert!(served != pending && served != expected, "response did not repaint");
        for tab in &tabs[1..] {
            assert!(screenshot(tab, 800, 600).await? == expected, "order leaked into another tab");
        }
        for tab in tabs { tab.close().await?; }
        session.command("Browser.close", json::from_str("{}")?).await?;
        session.close(false).await;
        browser.exited()?;

        let (mut restarted, endpoint) = Browser::launch()?;
        let restored = CrawlerSession::connect_external_with_instrumentation(endpoint, false, mode).await?;
        let page = open(&restored, &server, mode).await?;
        assert_eq!(text(&page.evaluate("localStorage.getItem('tea')").await?)?, "1");
        assert!(screenshot(&page, 800, 600).await? == expected, "capture changed after restart");
        page.close().await?;
        restored.command("Browser.close", json::from_str("{}")?).await?;
        restored.close(false).await;
        restarted.exited()?;
        let requests = server.requests();
        let mut paths = vec!["/menu"; 10];
        paths.extend(["/stock?item=tea", "/menu"]);
        assert_eq!(requests.iter().map(|r| r.request.target.as_str()).collect::<Vec<_>>(), paths);
        for record in requests {
            let mut agents = record.request.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("User-Agent"));
            assert_eq!(agents.next().map(|(_, value)| value.as_str()), Some(identity.user_agent.as_str()));
            assert!(agents.next().is_none());
        }
        Ok(())
    })
}
