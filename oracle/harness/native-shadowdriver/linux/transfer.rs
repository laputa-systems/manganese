use super::{Browser, CrawlerSession, CrawlerTab, Duration, Result, TabOptions, field, fs, integer, json, text};
use std::path::Path;
use std::time::Instant;

enum Destination { Occupied, Available }

async fn upload(tab: &CrawlerTab) -> Result<()> {
    let tree = tab.command("DOM.getDocument", json::from_str("{}")?).await?;
    let root = integer(field(field(&tree, "root")?, "nodeId")?)?;
    let query = format!(r##"{{"nodeId":{root},"selector":"#upload"}}"##);
    let element = tab.command("DOM.querySelector", json::from_str(&query)?).await?;
    let node = integer(field(&element, "nodeId")?)?;
    let select = format!(r#"{{"nodeId":{node},"files":["/tmp/input.bin"]}}"#);
    tab.command("DOM.setFileInputFiles", json::from_str(&select)?).await?;
    let result = tab.evaluate(r#"(async () => {
        const file = document.querySelector('#upload').files[0];
        const response = await fetch('/upload', {method:'POST', body:file});
        return [file.name,file.size,response.status,await response.text()].join('|');
    })()"#).await?;
    assert_eq!(text(&result)?, "input.bin|150000|201|150000");
    Ok(())
}

async fn download(session: &CrawlerSession, tab: &CrawlerTab, url: &str, destination: Destination) -> Result<()> {
    let (start, starts) = std::sync::mpsc::sync_channel(1);
    let (progress, updates) = std::sync::mpsc::sync_channel(16);
    let _started = session.add_handler("Browser.downloadWillBegin", Box::new(move |event| {
        if let Err(error) = start.try_send(event) { eprintln!("unexpected download start {error}"); }
    }));
    let _updated = session.add_handler("Browser.downloadProgress", Box::new(move |event| {
        if let Err(error) = progress.try_send(event) { eprintln!("unexpected download progress {error}"); }
    }));
    let reply = tab.command("Page.navigate", json::from_str(&format!(r#"{{"url":{}}}"#, json::to_string(url)))?).await?;
    let begin = starts.recv_timeout(Duration::from_secs(5))?;
    assert_eq!(text(field(&begin, "suggestedFilename")?)?, "receipt.bin");
    let guid = text(field(&begin, "guid")?)?;
    assert!(!guid.is_empty());
    let (terminal, expected) = match destination {
        Destination::Occupied => ("canceled", 0),
        Destination::Available => ("completed", 256),
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    for _ in 0..16 {
        let event = updates.recv_timeout(deadline.saturating_duration_since(Instant::now()))?;
        assert_eq!(text(field(&event, "guid")?)?, guid);
        let state = text(field(&event, "state")?)?;
        if state == "inProgress" { continue; }
        assert_eq!(state, terminal, "{reply:?}");
        assert_eq!(integer(field(&event, "receivedBytes")?)?, expected);
        return Ok(());
    }
    Err("missing terminal download event".into())
}

#[test]
#[ignore = "requires the private transfer sandbox"]
fn reconnect_and_transfer() -> Result<()> {
    let (mut browser, endpoint) = Browser::launch()?;
    let url = std::env::var("TRANSFER_URL")?;
    let file = Path::new("/home/browser/Downloads/receipt.bin");
    let payload: Vec<u8> = (0..=255).cycle().take(150000).collect();
    fs::write("/tmp/input.bin", &payload)?;
    async_io::block_on(async {
        for repeat in [false, true] {
            let session = CrawlerSession::connect_external(endpoint.clone(), false).await?;
            let tab = session.new_tab(TabOptions { apply_stealth: false, ..Default::default() }).await?;
            tab.navigate(&url, "complete", Duration::from_secs(5)).await?;
            upload(&tab).await?;
            let policy = r#"{"behavior":"allow","downloadPath":"/home/browser/Downloads","eventsEnabled":true}"#;
            session.command("Browser.setDownloadBehavior", json::from_str(policy)?).await?;
            let attachment = format!("{}file", url.strip_suffix("menu").ok_or("unexpected fixture URL")?);
            if !repeat {
                fs::create_dir(file)?;
                fs::write(file.join("sentinel"), b"occupied")?;
                download(&session, &tab, &attachment, Destination::Occupied).await?;
                assert_eq!(fs::read(file.join("sentinel"))?, b"occupied");
                fs::remove_file(file.join("sentinel"))?;
                fs::remove_dir(file)?;
            }
            download(&session, &tab, &attachment, Destination::Available).await?;
            assert_eq!(fs::read(file)?, &payload[..256]);
            fs::remove_file(file)?;
            assert_eq!(fs::read_dir("/home/browser/Downloads")?.count(), 0);
            tab.close().await?;
            browser.sample(0)?;
            if repeat {
                session.command("Browser.close", json::from_str("{}")?).await?;
            }
            session.close(false).await;
        }
        Ok::<(), Box<dyn std::error::Error>>(())
    })?;
    browser.exited()
}
