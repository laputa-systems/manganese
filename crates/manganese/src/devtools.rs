mod inspector;

use std::cell::RefCell;
use std::future::poll_fn;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use devtools_endpoint::cdp::{Identity, UserAgentOverride};
use devtools_endpoint::endpoint::{
    CommittedDocument, Endpoint, EventPublisher, MAX_ACTIVE_SUBRESOURCES, NavigationCommand, NavigationReceiver, NavigationResult,
    PageCommand, RendererClient, RendererCommand, monotonic_timestamp,
};
use devtools_endpoint::handler::Session;
use devtools_endpoint::launch;
use devtools_endpoint::registry::{IdSource, RandomIds, Registry, Target, TargetKind, UniqueContextId};
use smol::channel::Receiver;
use smol::stream::Stream;

use crate::browser::{Evaluation, Page};
use crate::cli::BLANK;
use crate::identity::PageIdentity;
use crate::interrupt;

const MAX_PAGES: usize = 16;
const DEFAULT_WIDTH: u32 = 800;
const DEFAULT_HEIGHT: u32 = 600;

struct Tab {
    page: Page,
    agent: Option<Arc<UserAgentOverride>>,
    pending: Vec<Pending>,
    frame: String,
    loader: String,
    document: CommittedDocument,
    commands: Pin<Box<Receiver<RendererCommand>>>,
    context: i32,
    exception_id: u32,
    unique: UniqueContextId,
    runtime: Vec<RendererClient>,
    dom: inspector::Dom,
    width: u32,
    height: u32,
}

struct Pending {
    serial: std::num::NonZeroU64,
    transfer: Pin<Box<dyn std::future::Future<Output = io::Result<crate::network::Load>>>>,
}

impl Tab {
    fn sync_identity(&mut self, events: &EventPublisher, proposal: Option<&RendererCommand>) -> io::Result<()> {
        let selected = events.selected_user_agent(&self.frame, proposal);
        match (&self.agent, &selected) {
            (None, None) => return Ok(()),
            (Some(old), Some(new)) if Arc::ptr_eq(old, new) => return Ok(()),
            _ => {}
        }
        let identity = PageIdentity::resolve(selected.as_deref()).map_err(io::Error::other)?;
        self.page.set_identity(identity)?;
        self.agent = selected;
        Ok(())
    }

    fn poll_requests(&mut self, events: &EventPublisher) -> io::Result<()> {
        if self.document.is_closed() { return Ok(()); }
        let result = self.update_requests(events);
        if let Err(changes) = self.report_changes() {
            if let Err(request) = result {
                eprintln!("manganese: failed to update requests before reporting DOM changes: {request}");
            }
            return Err(changes);
        }
        result
    }

    fn update_requests(&mut self, events: &EventPublisher) -> io::Result<()> {
        for slot in (0..self.pending.len()).rev() {
            let serial = self.pending[slot].serial;
            if self.page.request_state(serial)? == web_protocol::RequestState::Aborted {
                self.pending.remove(slot);
                self.page.complete_request(serial, Err(io::ErrorKind::ConnectionAborted.into()))?;
            }
        }
        while self.pending.len() < MAX_ACTIVE_SUBRESOURCES {
            let Some((serial, reference)) = self.page.take_request()? else { break; };
            let transfer = crate::network::xhr(events.clone(), self.frame.clone(), self.loader.clone(),
                self.page.network_document().cloned(), reference);
            self.pending.push(Pending { serial, transfer: Box::pin(transfer) });
        }
        Ok(())
    }

    fn complete(&mut self, slot: usize, result: io::Result<crate::network::Load>, events: &EventPublisher) -> io::Result<()> {
        let pending = self.pending.remove(slot);
        if self.document.is_closed() { return Ok(()); }
        self.sync_identity(events, None)?;
        self.page.complete_request(pending.serial, result)?;
        self.poll_requests(events)
    }
}

enum Event {
    Response { tab: usize, slot: usize, result: io::Result<crate::network::Load> },
    Page(Option<PageCommand>),
    Inspect(usize, Option<RendererCommand>),
    Checkpoint,
}

async fn next(requests: &NavigationReceiver, tabs: &mut [Tab]) -> Event {
    let inspector = poll_fn(|cx| {
        for (index, tab) in tabs.iter_mut().enumerate() {
            if let Some(document) = tab.page.network_document() { document.expire_idle_connection(); }
            if tab.document.is_closed() { return Poll::Ready(Event::Inspect(index, None)); }
            for (slot, pending) in tab.pending.iter_mut().enumerate() {
                if let Poll::Ready(result) = pending.transfer.as_mut().poll(cx) {
                    return Poll::Ready(Event::Response { tab: index, slot, result });
                }
            }
            if let Poll::Ready(command) = tab.commands.as_mut().poll_next(cx) {
                return Poll::Ready(Event::Inspect(index, command));
            }
        }
        Poll::Pending
    });
    let stop = async {
        smol::Timer::after(Duration::from_millis(50)).await;
        Event::Checkpoint
    };
    smol::future::or(async { Event::Page(requests.recv().await) }, smol::future::or(inspector, stop)).await
}

enum NavigationFailure {
    Stopped,
    Failed(String),
}

impl From<String> for NavigationFailure {
    fn from(message: String) -> Self { Self::Failed(message) }
}

impl NavigationFailure {
    fn message(&self) -> &str {
        match self {
            Self::Stopped => "net::ERR_ABORTED",
            Self::Failed(message) => message,
        }
    }
}

struct Browser {
    cookie_fallback: Option<std::path::PathBuf>,
    network: crate::network::Session,
    storage: Rc<RefCell<crate::storage::Storage>>,
    requests: Rc<NavigationReceiver>,
    tabs: Vec<Tab>,
    events: EventPublisher,
    next_context: i32,
    nodes: inspector::NodeIds,
}

impl Browser {
    async fn commit(&mut self, command: &NavigationCommand) -> Result<String, NavigationFailure> {
        let frame = command.target_id();
        let existing = self.tabs.iter().position(|tab| tab.frame == frame);
        if self.tabs.len() >= MAX_PAGES && existing.is_none() { return Err(NavigationFailure::Failed("Page limit reached".into())); }
        let stop = command.stop_signal();
        if command.target_lifetime().is_closed() || stop.requested() { return Err(NavigationFailure::Stopped); }
        let scripts: Vec<_> = self.events.document_scripts(frame).into_iter()
            .flat_map(|(_, entries)| entries.into_iter().map(|entry| entry.source))
            .chain(command.reload_script().map(str::to_owned))
            .collect();
        let loader = RandomIds.target_id();
        let loading = crate::network::Loading {
            stop, events: self.events.clone(), frame: frame.to_owned(), loader: loader.clone(),
        };
        let mut target = crate::browser::Target {
            tab: command.target_lifetime(), browser: self.requests.clone(), base: None, loading: Some(loading),
            storage: self.storage.clone(), events: self.events.clone(),
        };
        let mut observation = None;
        let requested = command.url();
        let network = requested.split_once(':').is_some_and(|(scheme, _)|
            scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"));
        let identity = if network {
            PageIdentity::navigation(command)
        } else {
            PageIdentity::resolve(command.user_agent_override().as_deref())
        }.map_err(str::to_owned)?;
        let (url, path, html, chain) = if network {
            let mut nav = crate::network::Navigation::start(&self.events, frame, &loader);
            let (load, document) = crate::network::document(
                &self.network, requested, command.cache_policy(), identity.headers, &mut nav, || target.closed(),
            ).await
                .map_err(|e| e.to_string())?;
            observation = Some(nav);
            let url = load.url.as_str().to_owned();
            let path = load.url.path().to_owned();
            target.base = Some(document);
            (url, path, load.body, load.chain)
        } else {
            let body = crate::resources::document(requested).map_err(str::to_owned)?;
            let url = url_parser::Url::parse(requested).map_err(|_| "net::ERR_INVALID_URL".to_owned())?;
            (url.as_str().to_owned(), "/".into(), body, None)
        };
        let (mut page, _) = Page::load(&url, path, &html, Some((target, identity.navigator)), &scripts)
            .map_err(|error| error.to_string())?;
        let ready = monotonic_timestamp();
        let title = page.title().map_err(|error| error.to_string())?;
        let context = self.next_context;
        self.next_context = context.checked_add(1)
            .ok_or_else(|| NavigationFailure::Failed("Execution context limit reached".into()))?;
        let (document, recv) = command.commit_rendered(&url, chain, &loader, title).ok_or(NavigationFailure::Stopped)?;
        page.committed();
        observation.map_or_else(
            || self.events.commit_local_document(frame), crate::network::Navigation::commit,
        );
        let mut tab = Tab {
            agent: command.user_agent_override(),
            frame: frame.to_owned(), loader: loader.clone(), page, document, pending: Vec::new(),
            commands: Box::pin(recv), context, exception_id: 0, unique: UniqueContextId::random(), runtime: Vec::new(),
            width: DEFAULT_WIDTH, height: DEFAULT_HEIGHT, dom: inspector::Dom::new(self.nodes.clone()),
        };
        if let Some(index) = existing {
            let old = self.tabs.swap_remove(index);
            tab.runtime = old.runtime.into_iter().filter(RendererClient::is_active).collect();
            tab.dom.inherit(old.dom);
            for client in &tab.runtime {
                client.notify(br#"{"method":"Runtime.executionContextsCleared","params":{}}"#);
            }
        }
        tab.restore_metrics(&self.events);
        let session = Session::Page(frame.into());
        self.events.publish_page(&session, &format!(
            r#"{{"method":"Page.frameNavigated","params":{{"frame":{},"type":"Navigation"}}}}"#, tab.frame_info(),
        ));
        for client in &tab.runtime { tab.notify_context(client); }
        tab.dom.updated();
        if !self.events.publish_loaded(frame, &loader, [ready, monotonic_timestamp()]) {
            return Err(NavigationFailure::Stopped);
        }
        if let Err(error) = tab.poll_requests(&self.events) {
            eprintln!("manganese: failed to read requests from the new page: {error}");
        }
        self.tabs.push(tab);
        Ok(loader)
    }

    async fn navigate(&mut self, mut command: NavigationCommand) -> Result<(), NavigationFailure> {
        command.start();
        let result = self.commit(&command).await.map_err(|reason| {
            if command.stop_signal().requested() || command.target_lifetime().is_closed() {
                NavigationFailure::Stopped
            } else {
                reason
            }
        });
        let frame_id = command.target_id().to_owned();
        let reply = NavigationResult {
            frame_id, loader_id: result.as_ref().ok().cloned(),
            error_text: result.as_ref().err().map(|error| error.message().to_owned()), is_download: false,
        };
        command.respond(reply);
        result.map(drop)
    }

    async fn run(mut self, endpoint: &Endpoint) -> io::Result<()> {
        endpoint.navigate_initial_pages()?;
        let Some(PageCommand::Navigate(initial)) = self.requests.recv().await else {
            return Err(io::Error::other("missing startup page"));
        };
        match self.navigate(initial).await {
            Ok(()) => {}
            Err(NavigationFailure::Stopped) => return Ok(()),
            Err(NavigationFailure::Failed(reason)) => return Err(io::Error::other(reason)),
        }
        eprintln!("DevTools listening on {}", endpoint.browser_url());
        if let Some(path) = &self.cookie_fallback {
            eprintln!("manganese: cookie persistence unavailable for non-UTF-8 profile path {}; using an ephemeral session", path.display());
        }
        loop {
            interrupt::checkpoint()?;
            match next(&self.requests, &mut self.tabs).await {
                Event::Page(None) => return Ok(()),
                Event::Page(Some(PageCommand::StopLoading(stop))) => { stop.respond(); }
                Event::Page(Some(PageCommand::Navigate(command))) => {
                    if let Err(NavigationFailure::Failed(reason)) = self.navigate(command).await {
                        eprintln!("manganese: navigation failed: {reason}");
                    }
                }
                Event::Response { tab: index, slot, result } => {
                    if let Err(error) = self.tabs[index].complete(slot, result, &self.events) {
                        eprintln!("manganese: failed to deliver a response: {error}");
                    }
                    self.tabs.rotate_left(index + 1);
                }
                Event::Inspect(index, Some(command)) => {
                    if let Err(error) = self.tabs[index].inspect(command, &self.events)
                        && !(error.kind() == io::ErrorKind::ConnectionAborted
                            && (self.requests.is_shutdown() || self.tabs[index].document.is_closed())) {
                        eprintln!("manganese: failed to read page requests: {error}");
                    }
                    self.tabs.rotate_left(index + 1);
                }
                Event::Inspect(index, None) => { self.tabs.swap_remove(index); }
                Event::Checkpoint => {}
            }
        }
    }
}

pub fn serve(port: u16, profile: Option<&std::path::Path>, user_agent: devtools_endpoint::cdp::UserAgentPolicy) -> io::Result<()> {
    let storage = Rc::new(RefCell::new(crate::storage::Storage::open(profile)?));
    let (network, cookies_fallback) = match storage.borrow().cookies_file() {
        Some(path) if path.to_str().is_some() => (crate::network::Session::open(&path)?, None),
        Some(path) => (crate::network::Session::new(), Some(path)),
        None => (crate::network::Session::new(), None),
    };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut config = launch::embedded_config();
    config.user_agent_policy = user_agent;
    let product = format!("Manganese/{}", env!("CARGO_PKG_VERSION"));
    config.identity = Identity {
        protocol_version: "1.3".into(), user_agent: launch::HEADLESS_USER_AGENT.into(), product,
        revision: option_env!("MANGANESE_REVISION").unwrap_or("unversioned").into(),
        js_version: "Vanadium".into(),
    };
    let initial = Target::new(&RandomIds.target_id(), TargetKind::Page, BLANK, BLANK);
    let registry = Registry::new(Box::new(RandomIds), None, vec![initial]);
    let (endpoint, requests) = Endpoint::start_browser_with_local_pages(address, config, registry)?;
    let browser = Browser {
        cookie_fallback: cookies_fallback, network: network.clone(), storage: storage.clone(),
        requests: Rc::new(requests), tabs: Vec::new(), events: endpoint.event_publisher(), next_context: 1,
        nodes: inspector::NodeIds::default(),
    };
    let cookies = endpoint.register_cookie_owner()?;
    let cache = endpoint.register_cache_owner()?;
    let local = endpoint.register_local_storage()?;
    let controls = smol::future::or(network.serve(cookies), network.evict(cache));
    let controls = smol::future::or(controls, crate::storage::Storage::serve(&storage, local));
    let result = smol::block_on(smol::future::or(browser.run(&endpoint), controls));
    let cookies_closed = network.close();
    let closed = Rc::into_inner(storage).ok_or_else(|| io::Error::other("local storage outlived the browser"))
        .and_then(|cell| cell.into_inner().close());
    if let Err(error) = result {
        if let Err(secondary) = cookies_closed {
            eprintln!("manganese: failed to close cookies: {secondary}");
        }
        if let Err(secondary) = closed {
            eprintln!("manganese: failed to close local storage: {secondary}");
        }
        return Err(error);
    }
    cookies_closed.and(closed)
}
