use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use asm_headless_fetch::{ConnectionCounter, NavigationProfile, NavigationService, fixture_tls, rsa_fixture_tls};
use asm_headless_fetch::network_role::{self, NetworkRole};

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing witness mode"))?;
    let relay = args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing relay address"))?
        .parse::<SocketAddr>().map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    match mode.as_str() {
        "--network-role" if args.next().is_none() => network_role::serve(relay, fixture_tls()),
        "--network-role-rsa" if args.next().is_none() => network_role::serve(relay, rsa_fixture_tls()),
        "--browser-local" | "--browser-process" | "--download-profile-local" | "--download-profile-process" => {
            let directory = PathBuf::from(args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing profile path"))?);
            let location = PathBuf::from(args.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing cache or download path"))?);
            let manual_resume = match args.next().as_deref() {
                None => false,
                Some("--manual-resume") if mode.starts_with("--download-profile-") && args.next().is_none() => true,
                _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "unexpected browser argument")),
            };
            let endpoint = SocketAddr::from(([127, 0, 0, 1], 0));
            let local = || Arc::new(ConnectionCounter::default());
            let process = || -> io::Result<NetworkRole> {
                let mut command = Command::new(std::env::current_exe()?);
                command.arg("--network-role").arg(relay.to_string());
                NetworkRole::spawn(command)
            };
            let profile = NavigationProfile { directory, disk_cache_root: None, adblock_seed: None, hsts_preloads: None };
            let service = match mode.as_str() {
                "--browser-local" => NavigationService::start_with_profile_storage(endpoint, relay, local(), fixture_tls,
                    NavigationProfile { disk_cache_root: Some(location), ..profile }),
                "--browser-process" => NavigationService::start_with_profile_and_network_role(endpoint,
                    NavigationProfile { disk_cache_root: Some(location), ..profile }, process()?),
                "--download-profile-local" => NavigationService::start_with_profile_and_download_directory(endpoint, relay, local(), fixture_tls,
                    profile.directory, location),
                "--download-profile-process" => NavigationService::start_process_with_profile(endpoint, process()?, profile, location),
                _ => unreachable!("the witness mode was matched"),
            }?;
            println!("http://{}", service.endpoint().local_addr());
            io::stdout().flush()?;
            if manual_resume {
                let mut guid = String::new();
                io::stdin().read_line(&mut guid)?;
                match smol::block_on(service.resume_download(guid.trim())) {
                    Ok(()) => println!("resumed"),
                    Err(error) => println!("resume rejected: {error}"),
                }
                io::stdout().flush()?;
            }
            service.wait_for_shutdown()
        }
        _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid witness invocation")),
    }
}
