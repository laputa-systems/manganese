//! Additional Linux consumer paths. The pinned SDK integration tests run separately.
use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use shadowdriver::{
    BackendErrorKind, BrowserError, BrowserIdentityMode, ChromiumSessionOptions, CrawlerError,
    CrawlerSession, NativeCompatibilityMode, RenderRequest, VisualStabilityMode,
};

#[path = "grab/mirror_policy.rs"]
mod mirror_policy;
mod support;

use support::chromium::{browser_test_lock, render_pool, temp_profile_dir};
use support::http::{LocalHttpServer, Response};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

async fn close_render_tab(session: &CrawlerSession, url: &str) -> Result<String, Box<dyn Error>> {
    use miniserde::json::{Object, Value};

    let Value::Object(mut result) = session.command("Target.getTargets", Value::Object(Object::new())).await? else {
        return Err("missing target response".into());
    };
    let Some(Value::Array(targets)) = result.remove("targetInfos") else {
        return Err("missing target list".into());
    };
    let mut matching = targets.iter().filter_map(|target| {
        let Value::Object(info) = target else { return None };
        let Some(Value::String(address)) = info.get("url") else { return None };
        let Some(Value::String(kind)) = info.get("type") else { return None };
        let Some(Value::String(id)) = info.get("targetId") else { return None };
        (address == url && kind == "page").then_some(id)
    });
    let id = matching.next().ok_or("missing render tab")?;
    assert!(matching.next().is_none());
    let mut params = Object::new();
    params.insert("targetId".into(), Value::String(id.clone()));
    let response = session.command("Target.closeTarget", Value::Object(params)).await?;
    assert!(matches!(response, Value::Object(ref result) if matches!(result.get("success"), Some(Value::Bool(true)))));
    Ok(id.clone())
}

#[test]
#[ignore = "requires the staged browser"]
fn closing_a_render_tab_retries_the_page_without_replacing_the_browser() -> Result<(), Box<dyn Error>> {
    let _lock = browser_test_lock();
    let (started, page) = async_channel::bounded(1);
    let server = LocalHttpServer::bind_handler(move |request| {
        let response = match request.target.as_str() {
            "/home" => Response::ok("text/html", "<body>still available</body>"),
            "/checkout" => Response::ok("text/html", "<body>order ready<script>fetch('/started')</script></body>"),
            "/started" => {
                started.try_send(()).unwrap();
                Response::ok("text/plain", "ok")
            }
            _ => return Response::not_found(),
        };
        response.with_header("Cache-Control", "no-store")
    });
    let root = temp_profile_dir("manganese-tab-retry");
    let marker = root.join("profile/devtools-port");
    async_io::block_on(async {
        let pool = render_pool(root, Duration::from_millis(500), false, VisualStabilityMode::Disabled).await?;
        let first = pool.render(&server.url("/home")).await?;
        let port: u16 = std::fs::read_to_string(marker)?.trim().parse()?;
        let session = CrawlerSession::connect_external(format!("http://127.0.0.1:{port}"), false).await?;
        let url = server.url("/checkout");
        let mut closed = std::collections::HashSet::new();
        // The pinned SDK allows three attempts per page.
        for total in [1, 3] {
            let interrupt = async {
                for _ in 0..total {
                    futures_lite::future::or(async { page.recv().await.map_err(|_| "server closed") }, async {
                        async_io::Timer::after(Duration::from_secs(5)).await;
                        Err("render never started")
                    }).await?;
                    assert!(closed.insert(close_render_tab(&session, &url).await?));
                }
                Ok::<_, Box<dyn Error>>(())
            };
            let (capture, interrupted) = futures_lite::future::zip(Box::pin(pool.render(&url)), interrupt).await;
            interrupted?;
            if total == 1 {
                let retry = capture?;
                assert_eq!(retry.browser_generation, first.browser_generation);
                assert!(retry.html.contains("order ready"));
                page.try_recv()?;
            } else {
                let Err(error) = capture else { return Err("expected retry exhaustion".into()) };
                assert!(matches!(&error, BrowserError::Protocol { message, .. } if message.contains("was detached")), "{error}");
                assert!(error.is_transient_render_error() && !error.is_infrastructure(), "{error}");
            }
        }
        session.close(false).await;
        let last = pool.render(&server.url("/home")).await?;
        pool.terminate().await;
        assert_eq!(last.browser_generation, first.browser_generation);
        assert!(last.html.contains("still available"));
        assert_eq!(server.requests().iter().filter(|entry| entry.request.target == "/checkout").count(), 5);
        Ok(())
    })
}

// A browser killed by this test cannot run its renderer charge destructors.
// The kernel refuses to remove a populated leaf.
async fn reclaim_killed_browser(pid: Pid) -> std::io::Result<()> {
    let Some(pages) = std::env::var_os("MANGANESE_TEST_RENDERERS") else {
        return Ok(());
    };
    let prefix = format!("page-{}-", pid.as_raw_nonzero());
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    for entry in std::fs::read_dir(pages)? {
        let entry = entry?;
        if !entry.file_name().as_encoded_bytes().starts_with(prefix.as_bytes()) {
            continue;
        }
        loop {
            match std::fs::remove_dir(entry.path()) {
                Ok(()) => break,
                Err(error) if error.kind() == std::io::ErrorKind::ResourceBusy && std::time::Instant::now() < deadline => {
                    async_io::Timer::after(Duration::from_millis(10)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires the staged browser"]
fn owned_pool_recovers_from_browser_exit() -> Result<(), Box<dyn Error>> {
    let _lock = browser_test_lock();
    let server = LocalHttpServer::serve_dir(Path::new(FIXTURES).join("document-start"));
    let root = temp_profile_dir("manganese-replacement");
    let profile = root.join("profile");
    let marker = profile.join("browser-pid");
    let port = profile.join("devtools-port");
    async_io::block_on(async {
        let pool = render_pool(root, Duration::from_millis(100), false, VisualStabilityMode::Disabled).await?;
        let first = pool.render(&server.url("/")).await?;
        assert!(first.html.contains("startup observer content"));
        let generation = first.browser_generation;
        let old = pool.provenance_for_generation(generation).ok_or("missing first provenance")?;
        assert_eq!(old.generation, generation);
        assert!(!old.product.is_empty() && !old.capture_build_hash.is_empty());
        let pid = std::fs::read_to_string(&marker)?;
        let id = Pid::from_raw(pid.parse()?).ok_or("invalid browser PID")?;
        let browser = async_io::Async::new_nonblocking(pidfd_open(id, PidfdFlags::NONBLOCK)?)?;
        assert!(shadowdriver::process::browser_pid_alive(&profile));
        assert_eq!(std::fs::read_to_string(&marker)?, pid);
        assert!(port.is_file());
        pidfd_send_signal(browser.get_ref(), Signal::KILL)?;
        futures_lite::future::or(browser.readable(), async {
            async_io::Timer::after(Duration::from_secs(5)).await;
            Err(std::io::ErrorKind::TimedOut.into())
        }).await?;
        reclaim_killed_browser(id).await?;
        let second = pool.render(&server.url("/")).await?;
        assert!(second.html.contains("startup observer content"));
        assert!(second.browser_generation > generation);
        let relaunched = std::fs::read_to_string(&marker)?;
        assert_ne!(relaunched, pid);
        let replacement = Pid::from_raw(relaunched.parse()?).ok_or("invalid replacement PID")?;
        assert!(shadowdriver::process::browser_pid_alive(&profile));
        let prior = pool.provenance_for_generation(generation).ok_or("lost first provenance")?;
        assert_eq!(prior.capture_build_hash, old.capture_build_hash);
        pool.force_terminate();
        reclaim_killed_browser(replacement).await?;
        assert!(!marker.try_exists()? && !port.try_exists()?);
        assert!(matches!(pool.render(&server.url("/")).await, Err(BrowserError::PoolClosed)));
        Ok(())
    })
}

#[test]
#[ignore = "requires the staged browser"]
fn grab_reveals_content_only_with_the_explicit_hook() -> Result<(), Box<dyn Error>> {
    let _lock = browser_test_lock();
    let server = LocalHttpServer::serve_dir(Path::new(FIXTURES).join("reveal-finalization"));
    async_io::block_on(async {
        let pool = render_pool(
            temp_profile_dir("manganese-reveal"), Duration::from_millis(100),
            false, VisualStabilityMode::LayoutOnly,
        ).await?;
        let url = server.url("/index.html");
        let plain = pool.render(&url).await?;
        assert!(plain.html.contains("content without reveal callback"));
        assert!(!plain.html.contains("data-grab-reveal-finalized"));
        assert!(!plain.html.contains("data-grab-static-carousel"));
        let mut policy = pool.default_render_policy();
        let hook = mirror_policy::offline_reveal_hook();
        let id = hook.id.clone();
        policy.hooks.push(hook);
        let result = pool.render_with(RenderRequest::new(url, policy)).await?;
        pool.terminate().await;
        assert!(result.diagnostics.hook_results.iter().any(|h| h.id == id && h.outcome == "success"));
        let html = &result.html;
        let start_tag = |name: &str| -> Option<&str> {
            let index = html.find(&format!("id=\"{name}\""))?;
            let start = html[..index].rfind('<')?;
            let end = index + html[index..].find('>')?;
            Some(&html[start..end])
        };
        assert!(start_tag("content").ok_or("missing content")?.contains("data-grab-reveal-finalized"));
        assert!(html.contains("content without reveal callback"));
        assert!(!start_tag("closed-modal").ok_or("missing modal")?.contains("data-grab-reveal-finalized"));
        assert!(html.contains("data-grab-static-carousel"));
        assert!(html.contains("data-grab-offline-policy=\"reveal-finalization\""));
        let ready = &result.readiness;
        assert!(ready.component_finalizations >= 1);
        assert!(ready.policy_changes.iter().any(|c| c == "reveal:content"));
        assert!(ready.overlay_elements >= 1);
        assert!(ready.hidden_content_samples.iter().any(|s| s == "#content"));
        assert!(ready.hidden_content_bounds.iter().any(|b| b.selector == "#content"));
        assert!(ready.policy_changes.iter().any(|c| c == "carousel:static-gallery"));
        Ok(())
    })
}

#[test]
#[ignore = "requires the staged Linux SDK"]
fn macos_compatibility_is_refused_before_launch_on_linux() -> Result<(), Box<dyn Error>> {
    let _lock = browser_test_lock();
    let binary = PathBuf::from(std::env::var_os("SHADOWDRIVER_CHROMIUM_BINARY").ok_or("missing browser")?);
    let profile = temp_profile_dir("manganese-native-compatibility");
    let mut options = ChromiumSessionOptions::new(binary, profile.clone());
    options.identity_mode = BrowserIdentityMode::BrowserNative;
    options.native_compatibility = NativeCompatibilityMode::Enabled;
    match async_io::block_on(CrawlerSession::ensure_chromium(options)) {
        Err(CrawlerError::Backend(error)) => {
            assert_eq!(error.kind, BackendErrorKind::Startup);
            assert_eq!(error.message, "native compatibility requires macOS BrowserNative identity");
        }
        Err(error) => return Err(error.into()),
        Ok(session) => {
            async_io::block_on(session.close(true));
            return Err("unexpectedly launched macOS compatibility on Linux".into());
        }
    }
    assert!(!profile.join("browser-pid").try_exists()? && !profile.join("devtools-port").try_exists()?);
    Ok(())
}
