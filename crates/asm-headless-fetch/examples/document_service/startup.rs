use std::ffi::{OsStr, OsString};
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::process::Command;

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
            adblock_seed: None,
            relay: RELAY,
        };
        let mut categories = None;
        let mut duration = None;
        let mut format = None;
        let mut file = None;
        for argument in arguments {
            match argument.to_str() {
                Some("--restore-last-session") => browser.restore = true,
                Some("--cookie-cross-site-witness") => browser.cookie_witness = true,
                Some(switch) if switch.starts_with("--") => {
                    let (name, value) = switch.split_once('=').unwrap_or((switch, ""));
                    match name {
                        "--user-data-dir" => browser.profile = directory(value)?,
                        "--disk-cache-dir" => browser.cache = directory(value)?,
                        "--remote-debugging-port" => browser.debugger.set_port(value.parse::<NonZeroU16>()
                            .map_err(|_| invalid("expected a nonzero DevTools port"))?.get()),
                        "--proxy-server" => browser.relay = parse_relay(value)?,
                        "--proxy-bypass-list" if value == "<-loopback>" => (),
                        "--trace-startup" => categories = Some(value.to_owned()),
                        "--trace-startup-duration" => duration = Some(value.to_owned()),
                        "--trace-startup-format" => format = Some(value.to_owned()),
                        "--trace-startup-file" => file = Some(value.to_owned()),
                        "--metrics-recording-only" | "--disable-breakpad" if value.is_empty() => (),
                        _ => return Err(invalid(format!("unsupported browser switch {name}"))),
                    }
                }
                _ => {
                    require_path(&argument)?;
                    if browser.adblock_seed.replace(argument.into()).is_some() {
                        return Err(invalid("expected at most one adblock seed directory"));
                    }
                }
            }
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
    pub(super) fn network_command(&self) -> io::Result<Command> {
        let mut command = Command::new(asm_headless_fetch::role_executable()?);
        command.arg("--network-role").arg(format!("--proxy-server=socks5://{}", self.relay)).env_clear();
        Ok(command)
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

fn directory(value: &str) -> io::Result<PathBuf> {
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
