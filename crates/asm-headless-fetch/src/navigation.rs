use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use devtools_endpoint::endpoint::{Endpoint, NavigationReceiver, NavigationResult};
use devtools_endpoint::launch;
use devtools_endpoint::registry::{IdSource, RandomIds};
use runtime::Deadline;
use smol::channel::{Receiver, Sender};
use tls_client::BrowserTls;

use crate::{CancellableHttpsRequest, Cdp, ConnectionCounter, FetchError, NetworkResponse, NetLog, https_request_cancellable};

enum FirstNavigationResult {
    Stopped,
    Head(i32),
    Finished(crate::HttpsResponseFetch),
}

/// The received result of a page's most recent completed navigation.
#[derive(Debug)]
pub struct NavigationCompletion {
    /// The top-level frame targeted by the command.
    pub frame_id: String,
    /// The identifier allocated for this navigation.
    pub loader_id: String,
    /// The verified response or the typed request failure.
    pub outcome: Result<NetworkResponse, FetchError>,
}

/// An endpoint whose page-navigation mailbox is consumed by verified HTTPS requests.
pub struct NavigationService {
    endpoint: Endpoint,
    completed: Arc<Mutex<Option<NavigationCompletion>>>,
    stop: Option<Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for NavigationService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("NavigationService").field("address", &self.endpoint.local_addr()).finish_non_exhaustive()
    }
}

impl NavigationService {
    /// Starts the endpoint and its single, bounded-mailbox navigation consumer.
    /// The TLS factory runs on the consumer thread, where the verifier is owned.
    ///
    /// # Errors
    /// Returns an I/O error if the endpoint or its consumer thread cannot start.
    pub fn start(address: SocketAddr, relay: SocketAddr, counter: Arc<ConnectionCounter>, tls: impl FnOnce() -> BrowserTls + Send + 'static) -> io::Result<Self> {
        let (endpoint, receiver) = Endpoint::start_with_navigation(address, launch::config(), launch::random_registry())?;
        let completed = Arc::new(Mutex::new(None));
        let results = Arc::clone(&completed);
        let (stop, stopped) = smol::channel::bounded(1);
        let (ready, initialized) = std::sync::mpsc::sync_channel(1);
        let worker = std::thread::Builder::new().name("page-navigation".into()).spawn(move || {
            let tls = tls();
            let _ = ready.send(());
            smol::block_on(consume(receiver, stopped, relay, counter, tls, results));
        })?;
        if initialized.recv().is_err() {
            let _ = worker.join();
            return Err(io::Error::other("the navigation worker failed to initialize"));
        }
        Ok(Self { endpoint, completed, stop: Some(stop), worker: Some(worker) })
    }

    /// Returns the endpoint serving HTTP discovery and WebSocket sessions.
    pub fn endpoint(&self) -> &Endpoint { &self.endpoint }

    /// Takes the most recent completion if it belongs to `frame_id`.
    /// A later completion replaces an earlier one, including for another frame.
    pub fn take_completion(&self, frame_id: &str) -> Option<NavigationCompletion> {
        let mut completed = self.completed.lock().expect("navigation completions are not poisoned");
        if completed.as_ref().is_some_and(|result| result.frame_id == frame_id) { completed.take() } else { None }
    }
}

impl Drop for NavigationService {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(worker) = self.worker.take() {
            if let Err(error) = worker.join() {
                eprintln!("navigation worker failed: {error:?}");
            }
        }
    }
}

async fn consume(
    receiver: NavigationReceiver, stop: Receiver<()>, relay: SocketAddr,
    counter: Arc<ConnectionCounter>, tls: BrowserTls,
    completed: Arc<Mutex<Option<NavigationCompletion>>>,
) {
    let mut ids = RandomIds;
    loop {
        let next = smol::future::or(async { let _ = stop.recv().await; None }, receiver.recv()).await;
        let Some(command) = next else { return; };
        let frame_id = command.target_id().to_owned();
        let loader_id = ids.target_id();
        let url = command.url().to_owned();
        let (_trigger, deadline) = Deadline::controlled();
        let log = NetLog::disabled();
        let (head_tx, head_rx) = smol::channel::bounded(1);
        let cdp = Cdp::with_response_head(head_tx);
        let mut request = Box::pin(https_request_cancellable(relay, Arc::clone(&counter),
            CancellableHttpsRequest::Navigation(&url), &tls, deadline, &log, &cdp));
        let first = smol::future::or(async { let _ = stop.recv().await; FirstNavigationResult::Stopped },
            smol::future::or(async { FirstNavigationResult::Head(head_rx.recv().await.expect("the request owns the head sender")) },
                async { FirstNavigationResult::Finished(request.as_mut().await) })).await;
        let result = match first {
            FirstNavigationResult::Stopped => return,
            FirstNavigationResult::Head(_status) => {
                if !command.respond(NavigationResult { frame_id: frame_id.clone(), loader_id: Some(loader_id.clone()), error_text: None, is_download: false }) {
                    continue;
                }
                let result = smol::future::or(async { let _ = stop.recv().await; None }, async { Some(request.await) }).await;
                let Some(result) = result else { return; };
                result
            }
            FirstNavigationResult::Finished(result) => {
                let error_text = if head_rx.try_recv().is_ok() { None } else {
                    result.outcome.as_ref().err().map(|error| crate::cdp::error_text(error.net_error().unwrap_or(crate::cdp::ERR_FAILED)))
                };
                command.respond(NavigationResult { frame_id: frame_id.clone(), loader_id: Some(loader_id.clone()), error_text, is_download: false });
                result
            }
        };
        *completed.lock().expect("navigation completions are not poisoned") = Some(NavigationCompletion {
            frame_id, loader_id, outcome: result.outcome,
        });
    }
}
