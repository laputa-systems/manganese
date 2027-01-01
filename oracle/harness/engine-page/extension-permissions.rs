//! Optional HTTPS access for one installed package. Only the browser holds grants.
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use smol::channel::{Sender, WeakSender};
use web_protocol::ExtensionHostAction;

use super::ExtensionPackage;

const EVERY_SITE: &str = "https://*/*";
const MAX_GRANTED: usize = 4096;

// AK::Span and the match-pattern ABI in LibWebCommon/Rust/src/web_extensions/ffi.rs.
#[repr(C)]
struct Span<T> {
    data: *const T,
    size: usize,
}

unsafe extern "C" {
    fn web_extensions_create_match_pattern_set(patterns: Span<Span<u8>>) -> *mut c_void;
    fn web_extensions_match_pattern_set_grants_host_of(set: *const c_void, url: Span<u8>) -> bool;
    fn web_extensions_free_match_pattern_set(set: *mut c_void);
}

/// A worker may observe the lifetime of a grant but cannot keep it alive.
pub(crate) struct HostGrant(Weak<str>);

impl HostGrant {
    pub(crate) fn revoked(&self) -> bool { self.0.strong_count() == 0 }
}

struct HostMatch {
    text: Arc<str>,
    patterns: NonNull<c_void>,
}

impl HostMatch {
    fn parse(mut text: String) -> Option<Self> {
        if text != EVERY_SITE {
            let url = super::pattern(&text).ok()?;
            if url.scheme() != "https" { return None; }
            text.make_ascii_lowercase();
        }
        let entry = Span { data: text.as_ptr(), size: text.len() };
        // SAFETY: The entry and its UTF-8 bytes are live for the call. Ladybird owns the parsed copy.
        let ptr = unsafe { web_extensions_create_match_pattern_set(Span { data: &entry, size: 1 }) };
        Some(Self { text: text.into(), patterns: NonNull::new(ptr)? })
    }

    fn grants(&self, url: &url_parser::Url) -> bool {
        let bytes = url.as_str().as_bytes();
        // SAFETY: We own the set until drop. The serialized URL outlives this synchronous call.
        unsafe {
            web_extensions_match_pattern_set_grants_host_of(self.patterns.as_ptr(),
                Span { data: bytes.as_ptr(), size: bytes.len() })
        }
    }

    fn covers(&self, other: &Self) -> bool {
        self.text.as_ref() == EVERY_SITE || self.text == other.text
    }
}

impl Drop for HostMatch {
    fn drop(&mut self) {
        // SAFETY: This pointer was created by LibWebCommon and is freed once by its sole owner.
        unsafe { web_extensions_free_match_pattern_set(self.patterns.as_ptr()) }
    }
}

#[derive(Default)]
pub(super) struct OptionalHosts {
    granted: Vec<HostMatch>,
    pending: Option<WeakSender<bool>>,
}

impl ExtensionPackage {
    pub(crate) fn host_grant(&self, url: &url_parser::Url) -> Option<HostGrant> {
        self.hosts.as_ref()?.borrow().granted.iter().find(|grant| grant.grants(url))
            .map(|grant| HostGrant(Arc::downgrade(&grant.text)))
    }

    pub(crate) fn host_permission(&self, action: ExtensionHostAction, text: String) -> bool {
        let Some(hosts) = &self.hosts else { return false; };
        let Some(pattern) = HostMatch::parse(text) else { return false; };
        let mut hosts = hosts.borrow_mut();
        match action {
            ExtensionHostAction::Contains => hosts.granted.iter().any(|grant| grant.covers(&pattern)),
            ExtensionHostAction::Remove => {
                // Revocation also cancels any unanswered prompt for this package.
                if let Some(reply) = hosts.pending.take().and_then(|sender| sender.upgrade()) {
                    reply.close();
                }
                hosts.granted.retain(|grant| !pattern.covers(grant));
                true
            }
            ExtensionHostAction::Request => false,
        }
    }

    pub(crate) fn request_host(self: &Rc<Self>, text: String, answer: Sender<bool>) -> Option<HostPrompt> {
        let mut hosts = self.hosts.as_ref()?.borrow_mut();
        let pattern = HostMatch::parse(text)?;
        if hosts.granted.iter().any(|grant| grant.covers(&pattern)) {
            let _ = answer.try_send(true);
            return None;
        }
        if hosts.granted.len() >= MAX_GRANTED
            || hosts.pending.as_ref().and_then(WeakSender::upgrade).is_some_and(|reply| !reply.is_closed())
        {
            return None;
        }
        hosts.pending = Some(answer.downgrade());
        Some(HostPrompt { package: self.clone(), pattern, answer })
    }
}

pub(crate) struct HostPrompt {
    package: Rc<ExtensionPackage>,
    pattern: HostMatch,
    answer: Sender<bool>,
}

impl HostPrompt {
    pub(crate) fn extension(&self) -> &str { &self.package.id }

    pub(crate) fn label(&self) -> &str {
        if self.pattern.text.as_ref() == EVERY_SITE { "ALL HTTPS SITES" } else { &self.pattern.text }
    }

    pub(crate) fn cancelled(&self) -> bool { self.answer.is_closed() }

    pub(crate) fn approve(self, current: &Rc<ExtensionPackage>) {
        if !Rc::ptr_eq(&self.package, current) || self.cancelled() { return; }
        let Some(hosts) = &current.hosts else { return; };
        let mut hosts = hosts.borrow_mut();
        hosts.pending = None;
        if self.answer.try_send(true).is_ok() {
            hosts.granted.push(self.pattern);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smol::channel::bounded;
    use url_parser::Url;
    use ExtensionHostAction::{Contains, Remove, Request};

    const EXACT: &str = "https://notes.example/*";

    fn package(declared: bool) -> Rc<ExtensionPackage> {
        Rc::new(ExtensionPackage {
            allow_wasm: false,
            id: "a".repeat(32),
            storage: None,
            listeners: Default::default(),
            hosts: declared.then(Default::default),
            pages: Default::default(),
            assets: Default::default(),
        })
    }

    fn allow(package: &Rc<ExtensionPackage>, pattern: &str) {
        let (answer, receiver) = bounded(1);
        let prompt = package.request_host(pattern.into(), answer).unwrap();
        assert_eq!(prompt.extension(), package.id);
        assert_eq!(prompt.label(), if pattern == EVERY_SITE { "ALL HTTPS SITES" } else { pattern });
        assert!(!package.host_permission(Contains, pattern.into()));
        prompt.approve(package);
        assert!(receiver.try_recv().unwrap());
        assert!(package.host_permission(Contains, pattern.into()));
    }

    #[test]
    fn only_a_live_prompt_for_the_same_package_can_grant_access() {
        let installed = package(true);
        let replaced = package(true);
        assert!(!installed.host_permission(Request, EXACT.into()));
        assert!(package(false).request_host(EXACT.into(), bounded(1).0).is_none());
        assert!(installed.request_host("http://notes.example/*".into(), bounded(1).0).is_none());
        let (answer, pending) = bounded(1);
        let prompt = installed.request_host(EXACT.into(), answer).unwrap();
        assert!(installed.request_host(EVERY_SITE.into(), bounded(1).0).is_none());
        prompt.approve(&replaced);
        assert!(pending.is_closed());
        assert!(!replaced.host_permission(Contains, EXACT.into()));
        let (answer, revoked) = bounded(1);
        let prompt = installed.request_host(EXACT.into(), answer).unwrap();
        assert!(installed.host_permission(Remove, EXACT.into()));
        assert!(prompt.cancelled());
        prompt.approve(&installed);
        assert!(revoked.is_closed());
        assert!(!installed.host_permission(Contains, EXACT.into()));
        let (answer, closed) = bounded(1);
        let prompt = installed.request_host(EXACT.into(), answer).unwrap();
        drop(closed);
        prompt.approve(&installed);
        allow(&installed, EXACT);
        assert!(!replaced.host_permission(Contains, EXACT.into()));
    }

    #[test]
    fn revocation_outlives_regrant_and_covers_only_the_requested_hosts() {
        let installed = package(true);
        let item = Url::parse("https://notes.example:444/item").unwrap();
        let child = Url::parse("https://cdn.notes.example/item").unwrap();
        let http = Url::parse("http://notes.example/item").unwrap();
        assert!(installed.host_grant(&item).is_none());
        allow(&installed, EXACT);
        assert!(installed.host_permission(Contains, "https://Notes.Example/*".into()));
        assert!(!installed.host_permission(Contains, EVERY_SITE.into()));
        assert!(installed.host_grant(&child).is_none());
        assert!(installed.host_grant(&http).is_none());
        let first = installed.host_grant(&item).unwrap();
        assert!(!first.revoked());
        let (answer, already_granted) = bounded(1);
        assert!(installed.request_host(EXACT.into(), answer).is_none());
        assert!(already_granted.try_recv().unwrap());
        assert!(installed.host_permission(Remove, EXACT.into()));
        allow(&installed, EXACT);
        assert!(first.revoked());
        let second = installed.host_grant(&item).unwrap();
        assert!(!second.revoked());
        allow(&installed, EVERY_SITE);
        assert!(installed.host_grant(&http).is_none());
        let subdomain = installed.host_grant(&child).unwrap();
        assert!(installed.host_permission(Remove, EXACT.into()));
        assert!(second.revoked());
        assert!(installed.host_permission(Contains, EXACT.into()));
        assert!(!subdomain.revoked());
        assert!(installed.host_permission(Remove, EVERY_SITE.into()));
        assert!(subdomain.revoked());
        assert!(installed.host_grant(&item).is_none());
        assert!(installed.host_grant(&child).is_none());
    }
}
