use std::io::{self, Write};
use std::net::SocketAddr;
use std::process::Command;
use std::sync::Arc;

use asm_headless_fetch::{ConnectionCounter, NavigationProfile, NavigationService, fixture_tls};
use asm_headless_fetch::network_role::{self, NetworkRole};

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing witness mode"))?;
    let relay = args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing relay address"))?
        .parse::<SocketAddr>().map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    match mode.as_str() {
        "--network-role" if args.next().is_none() => network_role::serve(relay, fixture_tls()),
        "--browser-local" | "--browser-process" => {
            let directory = args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing profile path"))?;
            let disk = args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing cache path"))?;
            if args.next().is_some() { return Err(io::Error::new(io::ErrorKind::InvalidInput, "unexpected browser argument")); }
            let profile = NavigationProfile { directory: directory.into(), disk_cache_root: Some(disk.into()), adblock_seed: None, hsts_preloads: None };
            let endpoint = SocketAddr::from(([127, 0, 0, 1], 0));
            let service = if mode == "--browser-local" {
                NavigationService::start_with_profile_storage(endpoint, relay, Arc::new(ConnectionCounter::default()), fixture_tls, profile)
            } else {
                let mut child = Command::new(std::env::current_exe()?);
                child.arg("--network-role").arg(relay.to_string());
                NavigationService::start_with_profile_and_network_role(endpoint, profile, NetworkRole::spawn(child)?)
            }?;
            println!("http://{}", service.endpoint().local_addr());
            io::stdout().flush()?;
            service.wait_for_shutdown()
        }
        _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid witness invocation")),
    }
}
