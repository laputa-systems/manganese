use std::io;
use std::pin::pin;
use std::time::Duration;

use runtime::Deadline;
use smol::channel::{Receiver, Sender};

use crate::network_role::{DocumentParameters, NetworkHead, NetworkRole, ProcessResponse, RequestError};

const MAX_QUEUED_DOCUMENTS: usize = 32;

pub(crate) struct ProcessDocuments(Sender<Request>);

struct Request {
    url: String,
    parameters: DocumentParameters,
    heads: Sender<NetworkHead>,
    result: Sender<Result<ProcessResponse, RequestError>>,
}

impl ProcessDocuments {
    pub(crate) fn start(executor: &smol::LocalExecutor<'_>, role: NetworkRole) -> (Self, smol::Task<io::Result<()>>) {
        let (send, requests) = smol::channel::bounded(MAX_QUEUED_DOCUMENTS);
        (Self(send), executor.spawn(serve(requests, role)))
    }

    pub(crate) async fn request(&self, url: &str, parameters: DocumentParameters, mut observe: impl FnMut(NetworkHead) -> io::Result<()>)
        -> Result<ProcessResponse, RequestError> {
        let (heads, head) = smol::channel::bounded(1);
        let (result, completed) = smol::channel::bounded(1);
        self.0.send(Request { url: url.into(), parameters, heads, result }).await.map_err(|_| service_closed())?;
        let incoming = smol::future::or(async { Ok(head.recv().await) }, async { Err(completed.recv().await) }).await;
        match incoming {
            Ok(first) => {
                if let Ok(first) = first { observe(first)?; }
                completed.recv().await
            }
            Err(result) => {
                if let Ok(first) = head.try_recv() { observe(first)?; }
                result
            }
        }.map_err(|_| service_closed())?
    }

    pub(crate) fn close(&self) { self.0.close(); }
}

async fn serve(requests: Receiver<Request>, mut role: NetworkRole) -> io::Result<()> {
    while let Ok(Request { url, parameters, heads, result }) = requests.recv().await {
        if result.is_closed() { continue; }
        let (trigger, deadline) = Deadline::controlled();
        let mut fetch = pin!(role.fetch_configured(&url, Some(parameters), deadline, |head| { let _ = heads.try_send(head.clone()); }));
        let first = smol::future::or(async { result.closed().await; None }, async { Some(fetch.as_mut().await) }).await;
        let outcome = if let Some(outcome) = first { outcome } else {
            let _ = trigger.fire(Duration::ZERO);
            fetch.await
        };
        let _ = result.try_send(outcome);
    }
    let status = smol::unblock(move || role.close()).await?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("network process exited with {status}"))) }
}

fn service_closed() -> io::Error { io::Error::new(io::ErrorKind::BrokenPipe, "the network document service closed") }
