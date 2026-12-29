//! Each permitted package owns at most one hidden page. It participates in
//! runtime messaging but never enters the tab strip or the target registry.

use std::collections::HashMap;
use std::io;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Instant;

use devtools_endpoint::registry::{IdSource, RandomIds};
use web_protocol::{MAX_WORKER_MESSAGE, OffscreenRequest};

use super::{Browser, Page, PageIdentity, PageRequest, background, inspector};

#[derive(Default)]
pub(super) struct Documents {
    live: HashMap<String, Hidden>,
    last_download: i32,
}

struct Hidden {
    page: Page,
    mailbox: background::Mailbox,
    window: Rc<background::ClientWindow>,
    inbox: smol::channel::Receiver<background::ClientPost>,
    context: String,
    _lifetime: smol::channel::Sender<()>,
}

pub(super) struct ArchiveReply {
    client: std::rc::Weak<background::ClientWindow>,
    worker: smol::channel::Sender<String>,
    number: i32,
}

impl ArchiveReply {
    pub(super) fn open(&self) -> bool {
        !self.worker.is_closed() && self.client.upgrade().is_some_and(|client| !client.retired())
    }

    pub(super) fn complete(self) {
        let _ = self.worker.try_send(self.number.to_string());
    }
}

impl Documents {
    pub(super) fn handle(&mut self, browser: &mut Browser, id: &str, request: OffscreenRequest,
                         reply: smol::channel::Sender<String>, standalone: bool) -> Option<()> {
        let extension = browser.extensions.iter().find(|extension| extension.id == id)?;
        let runtime = extension.offscreen.as_ref()?;
        let answer = match request {
            OffscreenRequest::Contexts => {
                self.live.get(id).map_or_else(|| "[]".into(), |document| document.context.clone())
            }
            OffscreenRequest::Close => {
                self.live.remove(id)?.page.stop().ok()?;
                "null".into()
            }
            OffscreenRequest::Download { address, filename } => {
                if !extension.downloads || !address.starts_with(&format!("blob:chrome-extension://{id}/")) {
                    return None;
                }
                let next = self.last_download.checked_add(1)?;
                let document = self.live.get_mut(id)?;
                let bytes = document.page.extension_blob(address.clone()).ok()?;
                let offer = crate::downloads::Offer::archive(address, filename, bytes).ok()?;
                if standalone {
                    let receipt = ArchiveReply { client: Rc::downgrade(&document.window), worker: reply, number: next };
                    browser.confirm_archive(id, offer, receipt)?;
                    self.last_download = next;
                    return Some(());
                }
                offer.deliver_archive(&browser.events, document.window.client.document.as_str()).ok()??;
                self.last_download = next;
                next.to_string()
            }
            OffscreenRequest::Create(url) => {
                if self.live.contains_key(id) { return None; }
                let (lifetime, tab) = browser.events.hidden_document(id, &url)?;
                let mut mailbox = background::Mailbox::default();
                let (package, html, _) = extension.document(&url, &mut mailbox)?;
                let mut address = String::new();
                devtools_endpoint::json::protocol_string(&url, &mut address);
                let document_id = RandomIds.browser_id();
                let context = format!(
                    r#"[{{"contextType":"OFFSCREEN_DOCUMENT","contextId":"{}","documentId":"{document_id}","documentUrl":{address},"documentOrigin":"chrome-extension://{id}","tabId":-1,"windowId":-1,"frameId":0,"incognito":false}}]"#,
                    RandomIds.browser_id()
                );
                if context.len() > MAX_WORKER_MESSAGE { return None; }
                let client = web_protocol::OffscreenClient { document: document_id.try_into().ok()?, url: url.clone() };
                let (window, inbox) = package.listeners.expose(client);
                let target = crate::browser::Target {
                    browser: browser.requests.clone(), events: browser.events.clone(), tab,
                    locks: crate::web_locks::Client::new(browser.storage.borrow().locks.clone()),
                    storage: browser.storage.clone(),
                    session: Rc::new(std::cell::RefCell::new(crate::storage::Storage::for_tab())),
                    document: crate::browser::Document::Extension(package),
                    loading: None, referrer: None, external_messages: false,
                };
                let navigator = PageIdentity::resolve(None).ok()?.navigator;
                let settings = inspector::Overrides::default().selected();
                let (mut page, _) = Page::load(&url, "/".into(), &html, Some((target, navigator, &settings)),
                    &[(None, runtime.clone())]).ok()?;
                page.committed();
                let mut hidden = Hidden { page, mailbox, window, inbox, context, _lifetime: lifetime };
                hidden.drain().ok()?;
                self.live.insert(id.to_owned(), hidden);
                "null".into()
            }
        };
        reply.try_send(answer).ok()
    }

    pub(super) fn pump(&mut self) {
        self.live.retain(|_, document| {
            if document.window.retired() { return false; }
            if let Err(error) = document.pump() {
                eprintln!("manganese: offscreen document stopped: {error}");
                return false;
            }
            true
        });
    }
}

impl Hidden {
    fn pump(&mut self) -> io::Result<()> {
        // The browser checkpoint drives this bounded mailbox even without tab input.
        if let Ok(post) = self.inbox.try_recv() {
            post.dispatch(&mut self.page)?;
        } else if let Poll::Ready(reply) = self.mailbox.poll(&mut Context::from_waker(Waker::noop())) {
            self.page.extension_reply(reply)?;
        } else if !self.page.wake.is_some_and(|at| at <= Instant::now()) {
            return Ok(());
        }
        self.drain()
    }

    fn drain(&mut self) -> io::Result<()> {
        for _ in 0..crate::network::dedicated::MAX_QUEUED {
            match self.page.take_request()? {
                None => return Ok(()),
                Some(PageRequest::Extension(message)) => self.mailbox.submit(message, None)?,
                Some(PageRequest::Worker {
                    serial: std::num::NonZeroU64::MIN, action: web_protocol::WorkerAction::Message(message),
                }) => self.window.reply(message)?,
                Some(_) => return Err(io::ErrorKind::PermissionDenied.into()),
            }
        }
        Err(io::ErrorKind::InvalidData.into())
    }
}
