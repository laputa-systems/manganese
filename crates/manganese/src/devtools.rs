mod inspector;

use std::future::poll_fn;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::rc::Rc;
use std::task::Poll;
use std::time::Duration;

use devtools_endpoint::cdp::Identity;
use devtools_endpoint::endpoint::{
    CommittedDocument, Endpoint, EventPublisher, NavigationCommand, NavigationReceiver, NavigationResult,
    PageCommand, RendererClient, RendererCommand, monotonic_timestamp,
};
use devtools_endpoint::handler::Session;
use devtools_endpoint::launch;
use devtools_endpoint::registry::{IdSource, RandomIds, Registry, Target, TargetKind};
use smol::channel::Receiver;
use smol::stream::Stream;

use crate::browser::{Evaluation, Page};
use crate::interrupt;

const MAX_PAGES: usize = 16;
const BLANK: &str = "about:blank";

struct Tab {
    page: Page,
    frame: String,
    loader: String,
    document: CommittedDocument,
    commands: Pin<Box<Receiver<RendererCommand>>>,
    context: i32,
    exception_id: u32,
    unique: String,
    runtime: Vec<RendererClient>,
    width: u32,
    height: u32,
}

enum Event {
    Page(Option<PageCommand>),
    Inspect(usize, Option<RendererCommand>),
    Checkpoint,
}

async fn next(requests: &NavigationReceiver, tabs: &mut [Tab]) -> Event {
    let inspector = poll_fn(|cx| {
        for (index, tab) in tabs.iter_mut().enumerate() {
            if tab.document.is_closed() { return Poll::Ready(Event::Inspect(index, None)); }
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

struct Browser {
    requests: Rc<NavigationReceiver>,
    tabs: Vec<Tab>,
    events: EventPublisher,
    next_context: i32,
}

impl Browser {
    fn commit(&mut self, command: &NavigationCommand) -> Result<String, String> {
        let frame = command.target_id();
        let existing = self.tabs.iter().position(|tab| tab.frame == frame);
        if self.tabs.len() >= MAX_PAGES && existing.is_none() { return Err("Page limit reached".into()); }
        if command.target_lifetime().is_closed() { return Err("net::ERR_ABORTED".into()); }
        if command.reload_script().is_some() || !self.events.document_scripts(frame).is_empty() {
            return Err("Document-start scripts are unavailable".into());
        }
        let url = command.url();
        let html = crate::resources::document(url)?;
        let target = crate::browser::Target { tab: command.target_lifetime(), browser: self.requests.clone() };
        let (mut page, _) = Page::load("/".into(), &html, Some(target)).map_err(|error| error.to_string())?;
        let ready = monotonic_timestamp();
        let title = page.title().map_err(|error| error.to_string())?;
        let context = self.next_context;
        self.next_context = context.checked_add(1).ok_or("Execution context limit reached")?;
        let loader = RandomIds.target_id();
        let (send, recv) = smol::channel::bounded(32);
        if !command.commit_loader(url, None, &loader) { return Err("net::ERR_ABORTED".into()); }
        let document = self.events.committed_document(frame, &loader).ok_or("net::ERR_ABORTED")?;
        let mut tab = Tab {
            frame: frame.to_owned(), loader: loader.clone(), page, document,
            commands: Box::pin(recv), context, exception_id: 0, unique: RandomIds.target_id(), runtime: Vec::new(),
            width: 800, height: 600,
        };
        if let Some(index) = existing {
            let old = self.tabs.swap_remove(index);
            tab.runtime = old.runtime;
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
        if !self.events.rendered(frame, &loader, send, [ready, monotonic_timestamp()], title) {
            return Err("net::ERR_ABORTED".into());
        }
        self.tabs.push(tab);
        Ok(loader)
    }

    fn navigate(&mut self, mut command: NavigationCommand) -> Result<(), String> {
        command.start();
        let result = self.commit(&command);
        let frame_id = command.target_id().to_owned();
        let reply = NavigationResult {
            frame_id, loader_id: result.as_ref().ok().cloned(),
            error_text: result.as_ref().err().cloned(), is_download: false,
        };
        command.respond(reply);
        result.map(drop)
    }

    async fn run(mut self, endpoint: &Endpoint) -> io::Result<()> {
        endpoint.navigate_initial_pages()?;
        let Some(PageCommand::Navigate(initial)) = self.requests.recv().await else {
            return Err(io::Error::other("missing startup page"));
        };
        self.navigate(initial).map_err(io::Error::other)?;
        eprintln!("DevTools listening on {}", endpoint.browser_url());
        loop {
            interrupt::checkpoint()?;
            match next(&self.requests, &mut self.tabs).await {
                Event::Page(None) => return Ok(()),
                Event::Page(Some(PageCommand::StopLoading(stop))) => { stop.respond(); }
                Event::Page(Some(PageCommand::Navigate(command))) => {
                    if let Err(reason) = self.navigate(command) {
                        eprintln!("manganese: navigation failed: {reason}");
                    }
                }
                Event::Inspect(index, Some(command)) => {
                    self.tabs[index].inspect(command);
                    self.tabs.rotate_left(index + 1);
                }
                Event::Inspect(index, None) => { self.tabs.swap_remove(index); }
                Event::Checkpoint => {}
            }
        }
    }
}

pub fn serve(port: u16) -> io::Result<()> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut config = launch::embedded_config();
    let product = format!("Manganese/{}", env!("CARGO_PKG_VERSION"));
    config.identity = Identity {
        protocol_version: "1.3".into(), user_agent: product.clone(), product,
        revision: option_env!("MANGANESE_REVISION").unwrap_or("unversioned").into(),
        js_version: "Vanadium".into(),
    };
    let initial = Target::new(&RandomIds.target_id(), TargetKind::Page, BLANK, BLANK);
    let registry = Registry::new(Box::new(RandomIds), None, vec![initial]);
    let (endpoint, requests) = Endpoint::start_browser_with_local_pages(address, config, registry)?;
    let browser = Browser {
        requests: Rc::new(requests), tabs: Vec::new(), events: endpoint.event_publisher(), next_context: 1,
    };
    smol::block_on(browser.run(&endpoint))
}
