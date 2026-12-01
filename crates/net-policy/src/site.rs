//! Origins, schemeful sites and `SiteForCookies`: the same-site and
//! third-party judgments the cookie policy reads. A scheme the URL library
//! does not know as standard yields an opaque origin, exactly as
//! `url::Origin::Create` does before an embedder registers it.

use url_parser::Url;

use manganese_url::{RegistryPolicy, registrable_domain};

const STANDARD_SCHEMES: [&str; 7] = ["http", "https", "file", "ftp", "ws", "wss", "filesystem"];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    Opaque,
    Tuple { scheme: String, host: String, port: u16 },
}

impl Origin {
    #[must_use]
    pub fn of(url: &Url) -> Self {
        if !STANDARD_SCHEMES.contains(&url.scheme()) {
            return Origin::Opaque;
        }
        Origin::Tuple {
            scheme: url.scheme().to_owned(),
            host: url.host_str().unwrap_or("").to_owned(),
            port: url.port_or_known_default().unwrap_or(0),
        }
    }

    #[must_use]
    pub fn scheme(&self) -> &str {
        match self {
            Origin::Opaque => "",
            Origin::Tuple { scheme, .. } => scheme,
        }
    }

    #[must_use]
    pub fn host(&self) -> &str {
        match self {
            Origin::Opaque => "",
            Origin::Tuple { host, .. } => host,
        }
    }

    #[must_use]
    pub fn url(&self) -> Option<Url> {
        match self {
            Origin::Opaque => None,
            Origin::Tuple { scheme, host, .. } => Url::parse(&format!("{scheme}://{host}/")).ok(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemefulSite(Origin);

impl SchemefulSite {
    #[must_use]
    pub fn of(origin: &Origin) -> Option<Self> {
        let Origin::Tuple { scheme, host, .. } = origin else {
            return None;
        };
        let port = default_port(scheme);
        let registrable = if is_standard_scheme_with_network_host(scheme) {
            registrable_domain(host, RegistryPolicy::IncludePrivate).unwrap_or("")
        } else {
            ""
        };
        let host = if registrable.is_empty() { host.clone() } else { registrable.to_owned() };
        Some(SchemefulSite(Origin::Tuple { scheme: scheme.clone(), host, port }))
    }

    #[must_use]
    pub fn of_url(url: &Url) -> Option<Self> {
        SchemefulSite::of(&Origin::of(url))
    }

    pub fn convert_websocket_to_http(&mut self) {
        if let Origin::Tuple { scheme, port, .. } = &mut self.0 {
            match scheme.as_str() {
                "ws" => {
                    *scheme = "http".to_owned();
                    *port = 80;
                }
                "wss" => {
                    *scheme = "https".to_owned();
                    *port = 443;
                }
                _ => {}
            }
        }
    }

    #[must_use]
    pub fn scheme(&self) -> &str {
        self.0.scheme()
    }

    #[must_use]
    pub fn host(&self) -> &str {
        self.0.host()
    }
}

#[derive(Clone, Debug, Default)]
pub struct SiteForCookies {
    site: Option<SchemefulSite>,
    schemefully_same: bool,
}

impl SiteForCookies {
    #[must_use]
    pub fn from_url(url: &Url) -> Self {
        match SchemefulSite::of_url(url) {
            Some(mut site) => {
                site.convert_websocket_to_http();
                SiteForCookies { site: Some(site), schemefully_same: true }
            }
            None => SiteForCookies::default(),
        }
    }

    #[must_use]
    pub fn is_null(&self) -> bool {
        self.site.is_none() || !self.schemefully_same
    }

    #[must_use]
    pub fn representative_url(&self) -> Option<Url> {
        if self.is_null() {
            return None;
        }
        let site = self.site.as_ref()?;
        Url::parse(&format!("{}://{}/", site.scheme(), site.host())).ok()
    }

    #[must_use]
    pub fn is_first_party(&self, url: &Url) -> bool {
        if self.is_null() {
            return false;
        }
        let Some(mut other) = SchemefulSite::of_url(url) else {
            return false;
        };
        other.convert_websocket_to_http();
        self.site.as_ref().is_some_and(|site| *site == other)
    }
}

#[must_use]
pub fn same_site(a: &Url, b: &Url) -> bool {
    let a = Origin::of(a);
    let b = Origin::of(b);
    let (Origin::Tuple { scheme: scheme_a, host: host_a, .. }, Origin::Tuple { scheme: scheme_b, host: host_b, .. }) = (&a, &b) else {
        return a == b;
    };
    if scheme_a != scheme_b {
        return false;
    }
    if host_a == host_b {
        return true;
    }
    if !is_standard_scheme_with_network_host(scheme_a) {
        return false;
    }
    let b_site = registrable_domain(host_b, RegistryPolicy::IncludePrivate).unwrap_or("");
    if b_site.is_empty() {
        return false;
    }
    let a_site = registrable_domain(host_a, RegistryPolicy::IncludePrivate).unwrap_or("");
    a_site == b_site
}

#[must_use]
pub fn default_port(scheme: &str) -> u16 {
    match scheme {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        "ftp" => 21,
        _ => 0,
    }
}

fn is_standard_scheme_with_network_host(scheme: &str) -> bool {
    matches!(scheme, "http" | "https" | "ws" | "wss" | "ftp" | "file")
}

#[must_use]
pub fn cookie_origin_url(domain: &str, secure: bool) -> Option<Url> {
    let host = domain.strip_prefix('.').unwrap_or(domain);
    if host.is_empty() {
        return None;
    }
    Url::parse(&format!("{}://{host}/", if secure { "https" } else { "http" })).ok()
}

#[must_use]
pub fn is_domain_match(domain: &str, host: &str) -> bool {
    if host == domain {
        return true;
    }
    if domain.is_empty() || !domain.starts_with('.') {
        return false;
    }
    if &domain[1..] == host {
        return true;
    }
    host.len() > domain.len() && host.ends_with(domain)
}

#[must_use]
pub fn change_websocket_scheme_to_http(url: &Url) -> Option<Url> {
    let spec = url.as_str();
    let rest = spec.strip_prefix("wss://").map(|rest| ("https", rest))
        .or_else(|| spec.strip_prefix("ws://").map(|rest| ("http", rest)));
    match rest {
        Some((scheme, rest)) => Url::parse(&format!("{scheme}://{rest}")).ok(),
        None => None,
    }
}
