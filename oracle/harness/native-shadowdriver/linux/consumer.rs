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
use support::http::LocalHttpServer;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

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
