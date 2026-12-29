
// Appended to LibWeb's service_worker/clients.rs in the static build.
enum BrowserClients {
    Upstream,
    Extension(Option<(String, String)>),
}

thread_local! {
    static BROWSER_CLIENTS: std::cell::RefCell<BrowserClients> = const {
        std::cell::RefCell::new(BrowserClients::Upstream)
    };
}

#[unsafe(no_mangle)]
extern "C" fn lb_set_offscreen_client(document: ak::Span<'_, u8>, url: ak::Span<'_, u8>) -> bool {
    let (Ok(document), Ok(url)) = (str::from_utf8(document.as_slice()), str::from_utf8(url.as_slice())) else {
        return false;
    };
    if document.is_empty() != url.is_empty() { return false; }
    let live = (!document.is_empty()).then(|| (document.to_owned(), url.to_owned()));
    BROWSER_CLIENTS.set(BrowserClients::Extension(live));
    true
}

fn extension_windows(is_get: bool, id: &str, options: &ClientQueryOptions) -> Option<Vec<ServiceWorkerClientSnapshot>> {
    BROWSER_CLIENTS.with_borrow(|scope| {
        let BrowserClients::Extension(client) = scope else { return None; };
        let Some((document, url)) = client else { return Some(Vec::new()); };
        if !options.include_uncontrolled || !matches!(options.r#type, ClientType::Window | ClientType::All)
            || (is_get && document != id)
        {
            return Some(Vec::new());
        }
        Some(vec![ServiceWorkerClientSnapshot {
            id: document.clone(),
            url: url.clone(),
            r#type: ClientType::Window,
            frame_type: crate::service_worker::client::FrameType::TopLevel,
            visibility_state: crate::dom::document::DocumentVisibilityState::Hidden,
            focused: false,
            ancestor_origins: Vec::new(),
        }])
    })
}

pub(super) fn extension_recipient(id: &str) -> Option<bool> {
    BROWSER_CLIENTS.with_borrow(|scope| match scope {
        BrowserClients::Upstream => None,
        BrowserClients::Extension(client) => Some(client.as_ref().is_some_and(|(document, _)| document == id)),
    })
}
