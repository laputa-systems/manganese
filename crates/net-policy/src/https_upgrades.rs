use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::{Duration, Instant};

use url_parser::{Host, Url};

const HTTP_ALLOWANCE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Chromium's default automatic upgrade policy for outermost GET navigations.
#[derive(Default, Debug)]
pub struct HttpsUpgrades {
    http_allowed_until: HashMap<String, Instant>,
}

impl HttpsUpgrades {
    /// Returns the provisional HTTPS destination and extends a live HTTP allowance on reuse.
    pub fn destination(&mut self, url: &Url, now: Instant) -> Option<Url> {
        if url.scheme() != "http" || url.port().is_some() || !url.host().is_some_and(public_host) { return None; }
        let host = url.host_str()?;
        if let Some(expiry) = self.http_allowed_until.get_mut(host) {
            if now < *expiry {
                *expiry = now + HTTP_ALLOWANCE;
                return None;
            }
            self.http_allowed_until.remove(host);
        }
        let mut https = url.clone();
        https.set_scheme("https").ok()?;
        Some(https)
    }

    /// Allows HTTP to a host following a failed provisional HTTPS request.
    pub fn allow_fallback(&mut self, original: &Url, now: Instant) {
        if let Some(host) = original.host_str() {
            self.http_allowed_until.retain(|_, expiry| *expiry > now);
            self.http_allowed_until.insert(host.to_owned(), now + HTTP_ALLOWANCE);
        }
    }
}

fn public_host(host: Host<&str>) -> bool {
    match host {
        Host::Domain(host) => {
            let host = host.strip_suffix('.').unwrap_or(host);
            host.contains('.') && manganese_url::has_icann_registry(host)
        }
        Host::Ipv4(host) => public_ipv4(host),
        Host::Ipv6(host) => public_ipv6(host),
    }
}

fn public_ipv4(host: Ipv4Addr) -> bool {
    !matches!(host.octets(),
        [0 | 10 | 127 | 224..=255, ..] | [100, 64..=127, ..] | [169, 254, ..] |
        [172, 16..=31, ..] | [192, 168, ..] | [192, 0, 0 | 2, _] | [192, 88, 99, _] |
        [198, 18 | 19, ..] | [198, 51, 100, _] | [203, 0, 113, _])
}

fn public_ipv6(host: Ipv6Addr) -> bool {
    matches!(host.octets()[0], 0x20..=0x3f | 0xff) || host.to_ipv4_mapped().is_some_and(public_ipv4)
}
