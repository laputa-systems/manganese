use std::error::Error;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::Command;

use asm_headless_fetch::network_role::{self, NetworkRole};
use asm_headless_fetch::{NavigationProfile, NavigationService};
use net_policy::hsts::HstsPreloads;
use tls_client::{BrowserTls, CertificatePolicy, TrustEntry, TrustKind};

fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next().ok_or("expected the fixture trust anchor path")?;
    if first == "--network-role" {
        let certificate = arguments.next().ok_or("expected the network role's trust anchor path")?;
        if arguments.next().is_some() { return Err("expected one trust anchor path for the network role".into()); }
        network_role::serve(SocketAddr::from((Ipv4Addr::LOCALHOST, 1080)), fixture_tls(Path::new(&certificate))?)?;
        return Ok(());
    }
    let adblock_seed = arguments.next().map(Into::into);
    if arguments.next().is_some() { return Err("expected the trust anchor and optional adblock seed paths".into()); }
    let hsts_preloads = if let Some(path) = std::env::var_os("MANGANESE_HSTS_PRELOAD") {
        Some(HstsPreloads::from_hydrogen_snapshot(&std::fs::read(path)?)?)
    } else { None };
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("--network-role").arg(first);
    let role = NetworkRole::spawn(command)?;
    let service = NavigationService::start_with_profile_and_network_role(SocketAddr::from((Ipv4Addr::LOCALHOST, 9221)),
        NavigationProfile { directory: "/profile".into(), disk_cache_root: Some("/tmp/cache".into()), adblock_seed, hsts_preloads }, role)?;
    service.wait_for_shutdown()?;
    Ok(())
}

fn fixture_tls(certificate: &Path) -> std::io::Result<BrowserTls> {
    let anchor = TrustEntry {
        kind: TrustKind::Anchor, der: std::fs::read(certificate)?, dns_names: Vec::new(), cidrs: Vec::new(),
    };
    Ok(BrowserTls::new(CertificatePolicy::new(vec![anchor])))
}
