use std::sync::OnceLock;

use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use adblock::url_parser::ResolvesDomain;
use manganese_url::{RegistryPolicy, registrable_domain, same_domain_or_host};

#[doc(inline)]
pub use adblock::resources::{AddResourceError, PermissionMask, Resource};

struct DomainResolver;

impl ResolvesDomain for DomainResolver {
    fn get_host_domain(&self, host: &str) -> (usize, usize) {
        let domain = registrable_domain(host, RegistryPolicy::IncludePrivate).unwrap_or(host);
        (host.len() - domain.len(), host.len())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolverAlreadyInstalled;

impl std::fmt::Display for ResolverAlreadyInstalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("another adblock domain resolver was already installed")
    }
}

impl std::error::Error for ResolverAlreadyInstalled {}

pub struct Engine(adblock::Engine);

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine").finish_non_exhaustive()
    }
}

impl Engine {
    /// Compiles standard filter lists. Invalid or unsupported rules are ignored by adblock-rust.
    /// Each source has its own scriptlet permission mask.
    ///
    /// # Errors
    /// Returns an error if another adblock domain resolver was installed first.
    pub fn compile<'a>(sources: impl IntoIterator<Item = (&'a str, PermissionMask)>) -> Result<Self, ResolverAlreadyInstalled> {
        static INSTALLED: OnceLock<bool> = OnceLock::new();
        if !*INSTALLED.get_or_init(|| adblock::url_parser::set_domain_resolver(Box::new(DomainResolver)).is_ok()) {
            return Err(ResolverAlreadyInstalled);
        }
        let mut filters = FilterSet::new(false);
        for (source, permissions) in sources {
            filters.add_filter_list(source.to_owned(), ParseOptions { permissions, ..Default::default() });
        }
        Ok(Self(adblock::Engine::new_with_filter_set(filters)))
    }

    /// Installs resources only after every resource is validated.
    ///
    /// # Errors
    /// Returns the first invalid resource error and keeps the previous resources.
    pub fn use_resources(&mut self, resources: impl IntoIterator<Item = Resource>) -> Result<(), AddResourceError> {
        let mut storage = adblock::resources::InMemoryResourceStorage::default();
        for resource in resources {
            storage.add_resource(resource)?;
        }
        self.0.use_resource_storage(storage);
        Ok(())
    }

    /// The URLs and hosts must already be canonicalized by the browser's URL parser.
    /// The document host is the document URL selected by the browser for this request.
    /// Policy, site exceptions and non-HTTP document handling are the caller’s responsibility.
    pub fn matches(&self, context: RequestContext<'_>) -> Match {
        let third_party = !same_domain_or_host(context.hostname, context.document_hostname, RegistryPolicy::IncludePrivate);
        let request = Request::preparsed(context.url, context.hostname, context.document_hostname, context.resource_type.as_str(), third_party, context.method);
        let result = self.0.check_network_request_subset(&request, false, false);
        Match {
            blocked: result.should_block(),
            important: result.important,
            exception: result.exception.is_some(),
            redirect: result.redirect,
            rewritten_url: result.rewritten_url,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ResourceType {
    MainFrame, SubFrame, Script, Image, Stylesheet, Font, Media, Object,
    XmlHttpRequest, WebSocket, Ping, CspReport, Other,
}

impl ResourceType {
    fn as_str(self) -> &'static str {
        match self {
            Self::MainFrame => "main_frame", Self::SubFrame => "sub_frame",
            Self::Script => "script", Self::Image => "image", Self::Stylesheet => "stylesheet",
            Self::Font => "font", Self::Media => "media", Self::Object => "object",
            Self::XmlHttpRequest => "xmlhttprequest", Self::WebSocket => "websocket",
            Self::Ping => "ping", Self::CspReport => "csp_report", Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RequestContext<'a> {
    pub url: &'a str,
    pub hostname: &'a str,
    pub document_hostname: &'a str,
    pub resource_type: ResourceType,
    pub method: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Match {
    pub blocked: bool,
    pub important: bool,
    pub exception: bool,
    pub redirect: Option<String>,
    pub rewritten_url: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(rules: &str) -> Engine {
        Engine::compile([(rules, PermissionMask::default())]).unwrap()
    }

    fn check(engine: &Engine, url: &str, hostname: &str, document_hostname: &str, resource_type: ResourceType) -> Match {
        engine.matches(RequestContext { url, hostname, document_hostname, resource_type, method: "GET" })
    }

    #[test]
    fn blocks_matching_type_and_honors_exceptions() {
        let engine = engine("||ads.example^$script\n@@||ads.example/allowed.js$script,domain=site.example\n");
        let url = "https://ads.example/ad.js";
        assert!(check(&engine, url, "ads.example", "site.example", ResourceType::Script).blocked);
        assert!(!check(&engine, url, "ads.example", "site.example", ResourceType::Image).blocked);
        let allowed = check(&engine, "https://ads.example/allowed.js", "ads.example", "site.example", ResourceType::Script);
        assert!(!allowed.blocked && allowed.exception);
        assert!(check(&engine, "https://ads.example/allowed.js", "ads.example", "other.example", ResourceType::Script).blocked);
    }

    #[test]
    fn third_party_uses_private_registries_and_host_fallback() {
        let engine = engine("*$third-party,script");
        for (host, doc, blocked) in [("a.example.co.uk", "b.example.co.uk", false), ("a.blogspot.com", "b.blogspot.com", true), ("127.0.0.1", "127.0.0.1", false), ("127.0.0.1", "127.0.0.2", true)] {
            assert_eq!(check(&engine, &format!("https://{host}/x.js"), host, doc, ResourceType::Script).blocked, blocked);
        }
    }

    #[test]
    fn document_and_subdocument_rules_are_distinct() {
        let engine = engine("||frames.example^$subdocument\n@@||frames.example/safe$subdocument,domain=site.example");
        assert!(!check(&engine, "https://frames.example/", "frames.example", "site.example", ResourceType::MainFrame).blocked);
        assert!(check(&engine, "https://frames.example/", "frames.example", "site.example", ResourceType::SubFrame).blocked);
        let safe = check(&engine, "https://frames.example/safe", "frames.example", "site.example", ResourceType::SubFrame);
        assert!(!safe.blocked && safe.exception);
    }

    #[test]
    fn removeparam_returns_the_actual_rewritten_url() {
        let engine = engine("*$removeparam=tracking");
        let matched = check(&engine, "https://site.example/?tracking=1&keep=2", "site.example", "site.example", ResourceType::MainFrame);
        assert!(!matched.blocked);
        assert_eq!(matched.rewritten_url.as_deref(), Some("https://site.example/?keep=2"));
    }
    #[test]
    fn redirect_uses_loaded_resource_and_exceptions_still_apply() {
        use adblock::resources::{MimeType, ResourceType as RedirectResourceType};
        let mut engine = engine("||ads.example^$script,redirect=noop.js\n@@||ads.example/allowed.js$script,domain=site.example");
        engine.use_resources([Resource {
            name: "noop.js".to_owned(), aliases: vec![],
            kind: RedirectResourceType::Mime(MimeType::ApplicationJavascript),
            content: "dm9pZCAwOw==".to_owned(), dependencies: vec![],
            permission: PermissionMask::default(),
        }]).unwrap();
        assert!(engine.use_resources([Resource {
            name: "broken.js".to_owned(), aliases: vec![],
            kind: RedirectResourceType::Mime(MimeType::ApplicationJavascript),
            content: "not base64".to_owned(), dependencies: vec![],
            permission: PermissionMask::default(),
        }]).is_err());
        let blocked = check(&engine, "https://ads.example/ad.js", "ads.example", "site.example", ResourceType::Script);
        assert!(blocked.blocked);
        assert_eq!(blocked.redirect.as_deref(), Some("data:application/javascript;base64,dm9pZCAwOw=="));
        let allowed = check(&engine, "https://ads.example/allowed.js", "ads.example", "site.example", ResourceType::Script);
        assert!(!allowed.blocked && allowed.exception);
        assert_eq!(allowed.redirect.as_deref(), Some("data:application/javascript;base64,dm9pZCAwOw=="));
    }

}
