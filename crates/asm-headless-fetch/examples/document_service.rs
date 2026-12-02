use std::error::Error;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use asm_headless_fetch::{ConnectionCounter, NavigationProfile, NavigationService};
use tls_client::{BrowserTls, CertificatePolicy, TrustEntry, TrustKind};

fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args_os().skip(1);
    let certificate = arguments.next().ok_or("expected the fixture trust anchor path")?;
    let adblock_seed = arguments.next().map(Into::into);
    if arguments.next().is_some() { return Err("expected the trust anchor and optional adblock seed paths".into()); }
    let anchor = TrustEntry {
        kind: TrustKind::Anchor, der: std::fs::read(certificate)?, dns_names: Vec::new(), cidrs: Vec::new(),
    };
    let counter = Arc::new(ConnectionCounter::default());
    let service = NavigationService::start_with_profile_storage(SocketAddr::from((Ipv4Addr::LOCALHOST, 9221)),
        SocketAddr::from((Ipv4Addr::LOCALHOST, 1080)), Arc::clone(&counter),
        move || BrowserTls::new(CertificatePolicy::new(vec![anchor])),
        NavigationProfile { directory: "/profile".into(), disk_cache_root: Some("/tmp/cache".into()), adblock_seed })?;
    service.wait_for_shutdown()?;
    if counter.active() != 0 { return Err("the document service retained a SOCKS connection after shutdown".into()); }
    Ok(())
}
