use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use miniserde::json;
use shadowdriver::{
    BrowserBackend, BrowserCommonOptions, BrowserIdentityMode, BrowserInstrumentation,
    BrowserOptions, ChromiumBackendOptions, CrawlerSession, NativeCompatibilityMode, Pool, VisualStabilityMode,
};

use super::support::http::{LocalHttpServer, Response};
use super::{Browser, Result};

fn options(url: String) -> BrowserOptions {
    BrowserOptions {
        common: BrowserCommonOptions {
            instrumentation: BrowserInstrumentation::InstrumentedCapture,
            native_compatibility: NativeCompatibilityMode::Disabled,
            identity_mode: BrowserIdentityMode::Emulated,
            headless: true,
            workers: 4,
            settle: Duration::ZERO,
            render_timeout: Duration::from_secs(60),
            scroll: false,
            locale: "en-US".to_string(),
            timezone_id: "America/Los_Angeles".to_string(),
            load_deferred_before_frames: true,
            document_start_hooks: vec![
                "(() => { window.__shadowdriverHook = 'document-start'; })()".to_string(),
            ],
            pre_capture_hooks: vec![
                "(() => { document.documentElement.dataset.shadowdriverHook = window.__shadowdriverHook || 'missing'; })()".to_string(),
            ],
            http_only: true,
            collect_assets: true,
            body_concurrency_per_tab: 2,
            ignored_target_url_prefixes: Vec::new(),
            tab_jitter: Duration::ZERO,
            visual_stability: VisualStabilityMode::StrictScreenshot,
            visual_stability_tolerance_bytes: 0,
        },
        backend: ChromiumBackendOptions {
            backend: Some(BrowserBackend::Native),
            binary: PathBuf::new(),
            profile_dir: std::env::var_os("MANGANESE_TEST_PROFILE").expect("private profile").into(),
            control_url: Some(url),
            fresh_browser: false,
            extensions: Vec::new(),
            stealth: false,
            debug_trace_dir: None,
            user_agent: "shadowdriver-test/1.0".to_string(),
            startup_environment: None,
        },
    }
}

#[test]
fn concurrent_render_pool() -> Result<()> {
    let server = LocalHttpServer::bind_handler(|request| match request.target.split('?').next() {
        Some("/") => Response::ok("text/html", include_bytes!("../fixtures/tabs/index.html").as_slice()),
        Some("/frame.html") => Response::ok("text/html", include_bytes!("../fixtures/tabs/frame.html").as_slice()),
        _ => Response::not_found(),
    });
    let (mut browser, url) = Browser::launch()?;
    async_io::block_on(async {
        let pool = Arc::new(Pool::new(options(url.clone())).await?);
        let results = shadowdriver::rt::join_all((0..4).map(|tab| {
            let pool = Arc::clone(&pool);
            let url = format!("{}?tab={tab}", server.url("/"));
            async move { pool.render(&url).await }
        })).await;
        let mut generation = None;
        for (tab, result) in results.into_iter().enumerate() {
            let result = result?;
            if let Some(first) = generation {
                assert_eq!(result.browser_generation, first);
            } else {
                generation = Some(result.browser_generation);
            }
            assert!(result.html.contains("shadowdriver tab fixture"));
            assert!(result.html.contains(&format!("data-tab=\"{tab}\"")));
            assert_eq!(result.title, "tab fixture");
            assert!(result.html.contains("data-shadowdriver-hook=\"document-start\""));
            let readiness = &result.readiness;
            assert_eq!(readiness.visual_capture_count, 2);
            assert!(readiness.visual_stable && readiness.visual_layout_stable);
            assert!(readiness.visual_layout_width > 0 && readiness.visual_layout_height > 0);
            assert_eq!(readiness.visual_hashes.len(), 2);
            assert!(readiness.target_count >= 1, "{readiness:?}");
            assert!(readiness.frame_target_count >= 1, "{readiness:?}");
        }
        let generation = generation.ok_or("no render results")?;
        let provenance = pool.provenance_for_generation(generation).ok_or("no render provenance")?;
        assert_eq!(provenance.generation, generation);
        pool.terminate().await;
        let session = CrawlerSession::connect_external(url, false).await?;
        session.command("Browser.close", json::from_str("{}")?).await?;
        session.close(false).await;
        browser.exited()
    })
}
