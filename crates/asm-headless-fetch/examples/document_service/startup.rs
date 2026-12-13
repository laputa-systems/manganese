use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::net::{Ipv4Addr, SocketAddr};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::process::Command;

use asm_headless_fetch::network_role::NetworkRole;
use asm_headless_fetch::{NavigationProfile, StartupTraceConfig};
use net_policy::hsts::HstsPreloads;

const RELAY: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 1080);
const DEBUGGER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 9221);

#[derive(Debug)]
pub(super) enum Launch {
    Browser(Browser),
    Network(SocketAddr),
    #[cfg(feature = "blink-renderer")]
    Renderer { script: super::renderer::Role },
}

#[derive(Debug)]
pub(super) struct Browser {
    pub trust_anchor: PathBuf,
    pub debugger: SocketAddr,
    pub restore: bool,
    pub cookie_witness: bool,
    pub startup_trace: Option<StartupTraceConfig>,
    pub start_url: Option<url::Url>,
    profile: PathBuf,
    cache: PathBuf,
    adblock_seed: Option<PathBuf>,
    relay: SocketAddr,
}

#[derive(Debug)]
pub(super) struct Environment {
    pub trace_network: bool,
    hsts_preload: Option<PathBuf>,
}

impl Launch {
    pub(super) fn parse(mut arguments: impl Iterator<Item = OsString>) -> io::Result<Self> {
        let first = arguments.next().ok_or_else(|| invalid("expected the fixture trust anchor path"))?;
        #[cfg(feature = "blink-renderer")]
        if first == "--renderer-role" || first == "--type=renderer" {
            let script = match arguments.next() {
                None => true,
                Some(value) if value == "--disable-javascript" => false,
                _ => return Err(invalid("unexpected renderer argument")),
            };
            if arguments.next().is_some() { return Err(invalid("unexpected renderer argument")); }
            let script = if first == "--renderer-role" {
                super::renderer::Role::Launcher(script)
            } else {
                super::renderer::Role::Renderer(script)
            };
            return Ok(Self::Renderer { script });
        }
        if first == "--network-role" {
            let relay = match arguments.next() {
                None => RELAY,
                Some(argument) => parse_relay(argument.to_str().and_then(|value| value.strip_prefix("--proxy-server="))
                    .ok_or_else(|| invalid("unexpected network role argument"))?)?,
            };
            if arguments.next().is_some() { return Err(invalid("unexpected network role argument")); }
            return Ok(Self::Network(relay));
        }
        require_path(&first)?;
        let mut browser = Browser {
            trust_anchor: first.into(),
            profile: "/profile".into(),
            cache: "/tmp/cache".into(),
            debugger: DEBUGGER,
            restore: false,
            cookie_witness: false,
            startup_trace: None,
            start_url: None,
            adblock_seed: None,
            relay: RELAY,
        };
        let mut categories = None;
        let mut duration = None;
        let mut format = None;
        let mut file = None;
        let mut switches_ended = false;
        for argument in arguments {
            let bytes = argument.as_bytes();
            if !switches_ended && bytes == b"--" {
                switches_ended = true;
                continue;
            }
            if switches_ended || bytes.len() < 2 || bytes[0] != b'-' {
                if let Some(url) = argument.to_str().map(start_url).transpose()?.flatten() {
                    browser.start_url = Some(url);
                } else {
                    require_path(&argument)?;
                    if browser.adblock_seed.replace(argument.into()).is_some() {
                        return Err(invalid("expected at most one adblock seed directory"));
                    }
                }
                continue;
            }
            let (name, value) = match bytes.iter().position(|&byte| byte == b'=') {
                Some(separator) => (&bytes[..separator], OsStr::from_bytes(&bytes[separator + 1..])),
                None => (bytes, OsStr::new("")),
            };
            // Chromium's command line accepts one dash or two before a switch name on Linux.
            let name = name.strip_prefix(b"--").unwrap_or(&name[1..]);
            let text = || value.to_str().ok_or_else(|| invalid("expected a UTF-8 switch value"));
            match name {
                b"restore-last-session" => browser.restore = true,
                b"cookie-cross-site-witness" => browser.cookie_witness = true,
                b"user-data-dir" => browser.profile = directory(value)?,
                b"disk-cache-dir" => browser.cache = directory(value)?,
                b"remote-debugging-port" => browser.debugger.set_port(text()?.parse::<NonZeroU16>()
                    .map_err(|_| invalid("expected a nonzero DevTools port"))?.get()),
                b"proxy-server" => browser.relay = parse_relay(text()?)?,
                b"proxy-bypass-list" if value != "<-loopback>" => {
                    return Err(invalid("every destination goes through the relay; expected <-loopback>"));
                }
                b"ozone-platform" if value == "wayland" => return Err(invalid("this browser cannot open a window")),
                b"trace-startup" => categories = Some(text()?.to_owned()),
                b"trace-startup-duration" => duration = Some(text()?.to_owned()),
                b"trace-startup-format" => format = Some(text()?.to_owned()),
                b"trace-startup-file" => file = Some(text()?.to_owned()),
                _ => (),
            }
        }
        if browser.restore && browser.start_url.as_ref().is_some_and(|url| url.as_str() != "about:blank") {
            return Err(invalid("cannot restore the last session and open a start URL"));
        }
        browser.startup_trace = categories.map(|categories| {
            StartupTraceConfig::from_switches(&categories, duration.as_deref(), format.as_deref(), file.as_deref())
        }).transpose()?;
        Ok(Self::Browser(browser))
    }
}

#[cfg(feature = "blink-renderer")]
impl Drop for Browser {
    fn drop(&mut self) {
        asm_headless_fetch::NavigationService::close_unused_renderer();
    }
}

impl Browser {
    /// Starts one network process after another with the same trust and authentication settings.
    pub(super) fn network_launcher(&self, anchor: Vec<u8>, managed: Vec<Vec<u8>>, schemes: Option<String>)
        -> impl Fn() -> io::Result<NetworkRole> + Send + Sync + 'static {
        let relay = self.relay;
        move || {
            let mut command = Command::new(asm_headless_fetch::role_executable()?);
            command.arg("--network-role").arg(format!("--proxy-server=socks5://{relay}")).env_clear();
            NetworkRole::spawn_with_managed_ca_certificates(command, &anchor, &managed, schemes.as_deref())
        }
    }

    pub(super) fn navigation_profile(&self, environment: Environment) -> Result<NavigationProfile, Box<dyn std::error::Error>> {
        let hsts_preloads = environment.hsts_preload.map(|path| {
            Ok::<_, Box<dyn std::error::Error>>(HstsPreloads::from_hydrogen_snapshot(&std::fs::read(path)?)?)
        }).transpose()?;
        #[cfg(feature = "blink-renderer")]
        asm_headless_fetch::NavigationService::prepare_renderer()?;
        Ok(NavigationProfile {
            directory: self.profile.clone(),
            disk_cache_root: Some(self.cache.clone()),
            adblock_seed: self.adblock_seed.clone(),
            hsts_preloads,
        })
    }
}

impl Environment {
    pub(super) fn read() -> io::Result<Self> {
        let trace_network = match std::env::var_os("MANGANESE_NETWORK_TRACE").as_deref() {
            None => false,
            Some(value) if value == "0" => false,
            Some(value) if value == "1" => true,
            Some(_) => return Err(invalid("MANGANESE_NETWORK_TRACE must be 0 or 1")),
        };
        Ok(Self { trace_network, hsts_preload: std::env::var_os("MANGANESE_HSTS_PRELOAD").map(PathBuf::from) })
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn require_path(value: &OsStr) -> io::Result<()> {
    if value.is_empty() || value.as_encoded_bytes().starts_with(b"-") {
        return Err(invalid(format!("unexpected launch argument {value:?}")));
    }
    Ok(())
}

/// The page to open for a positional argument that is a URL, or `None` for a path.
fn start_url(argument: &str) -> io::Result<Option<url::Url>> {
    let Ok(url) = url::Url::parse(argument) else { return Ok(None) };
    match url.scheme() {
        "http" | "https" => Ok(Some(url)),
        _ if argument == "about:blank" => Ok(Some(url)),
        scheme => Err(invalid(format!("cannot open a {scheme} start URL"))),
    }
}

fn directory(value: &OsStr) -> io::Result<PathBuf> {
    let path = Path::new(value);
    if !path.is_absolute() { return Err(invalid("expected an absolute browser directory")); }
    Ok(path.into())
}

fn parse_relay(value: &str) -> io::Result<SocketAddr> {
    let relay: SocketAddr = value.strip_prefix("socks5://").and_then(|address| address.parse().ok())
        .ok_or_else(|| invalid("expected a numeric SOCKS5 relay address"))?;
    if !relay.ip().is_loopback() || relay.port() == 0 {
        return Err(invalid("expected a loopback SOCKS5 relay with a nonzero port"));
    }
    Ok(relay)
}
