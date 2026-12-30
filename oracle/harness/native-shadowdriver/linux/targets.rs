use super::{CrawlerSession, CrawlerTab, TabOptions, field_str, get_field, json};
use std::sync::mpsc;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(5);

fn watch(tab: &CrawlerTab, method: &str) -> (super::CrawlerEventHandlerGuard, mpsc::Receiver<json::Value>) {
    let (send, receive) = mpsc::sync_channel(2);
    let guard = tab.add_handler(method, Box::new(move |event| {
        if send.try_send(event).is_err() { eprintln!("excess or late target event"); }
    }));
    (guard, receive)
}

#[test]
#[ignore = "requires the isolated frame-routing server"]
fn evaluate_and_detach() -> Result<(), Box<dyn std::error::Error>> {
    async_io::block_on(async {
        let session = CrawlerSession::connect_external(std::env::var("TARGET_ENDPOINT")?, false).await?;
        let tab = session.new_tab(TabOptions { apply_stealth: false, ..Default::default() }).await?;
        let (_attached, workers) = watch(&tab, "Target.attachedToTarget");
        let (_detached, detached) = watch(&tab, "Target.detachedFromTarget");
        let (_removed, removed) = watch(&tab, "Page.frameDetached");
        tab.command("Page.enable", json::from_str("{}")?).await?;
        let attach = r#"{"autoAttach":true,"flatten":true,"waitForDebuggerOnStart":true,"filter":[{"type":"worker"},{"exclude":true}]}"#;
        tab.command("Target.setAutoAttach", json::from_str(attach)?).await?;
        let base = std::env::var("TARGET_ORIGIN")?;
        let url = format!("{base}/index.html");
        tab.command("Page.navigate", json::from_str(&format!(r#"{{"url":{}}}"#, json::to_string(&url)))?).await?;
        let event = workers.recv_timeout(WAIT)?;
        let info = get_field(&event, "targetInfo");
        assert_eq!(field_str(info, "type"), Some("worker"));
        assert_eq!(field_str(info, "url").ok_or("worker URL")?, format!("{base}/worker.js"));
        let worker = field_str(&event, "sessionId").ok_or("worker session")?;
        let target = field_str(info, "targetId").ok_or("worker target")?;
        assert!(!target.is_empty() && !worker.is_empty());
        let connection = &session.inner.conn;
        for method in ["Runtime.enable", "Runtime.runIfWaitingForDebugger"] {
            connection.command(Some(worker), method, json::from_str("{}")?, WAIT).await.map_err(|error| error.to_string())?;
        }
        let expression = json::from_str(r#"{"expression":"self.location.pathname","returnByValue":true}"#)?;
        let result = connection.command(Some(worker), "Runtime.evaluate", expression, WAIT).await.map_err(|error| error.to_string())?;
        assert_eq!(field_str(get_field(&result, "result"), "value"), Some("/worker.js"));
        tab.document_ready(WAIT).await?;
        let tree = tab.command("Page.getFrameTree", json::from_str("{}")?).await?;
        let root = get_field(&tree, "frameTree");
        let json::Value::Array(children) = get_field(root, "childFrames") else { return Err("no child".into()); };
        assert_eq!(children.len(), 1);
        let child = get_field(&children[0], "frame");
        let frame = field_str(child, "id").ok_or("child ID")?;
        let parent = field_str(get_field(root, "frame"), "id").ok_or("root ID")?;
        assert!(!frame.is_empty() && !parent.is_empty());
        assert_ne!(frame, parent);
        assert_eq!(field_str(child, "parentId"), Some(parent));
        assert_eq!(field_str(child, "url").ok_or("frame URL")?, format!("{base}/child.html"));
        assert!(matches!(tab.evaluate("frames[0].eval('document.title')").await?, json::Value::String(value) if value == "child frame"));
        tab.evaluate("coverageWorker.terminate(); document.querySelector('iframe').remove(); true").await?;
        let gone = detached.recv_timeout(WAIT)?;
        assert_eq!(field_str(&gone, "sessionId"), Some(worker));
        assert_eq!(field_str(&gone, "targetId"), Some(target));
        let removal = removed.recv_timeout(WAIT).map_err(|_| "missing Page.frameDetached")?;
        assert_eq!(field_str(&removal, "frameId"), Some(frame));
        assert_eq!(field_str(&removal, "reason"), Some("remove"));
        let tree = tab.command("Page.getFrameTree", json::from_str("{}")?).await?;
        let root = get_field(&tree, "frameTree");
        assert_eq!(field_str(get_field(root, "frame"), "id"), Some(parent));
        assert!(matches!(get_field(root, "childFrames"), json::Value::Null));
        assert!(matches!(tab.evaluate("document.title").await?, json::Value::String(value) if value == "frame routing fixture"));
        for events in [&workers, &removed, &detached] {
            assert!(matches!(events.try_recv(), Err(mpsc::TryRecvError::Empty)));
        }
        tab.close().await?;
        session.command("Browser.close", json::from_str("{}")?).await?;
        session.close(false).await;
        Ok(())
    })
}
