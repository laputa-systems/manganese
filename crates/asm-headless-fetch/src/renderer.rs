use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::time::{Duration, Instant};
use devtools_endpoint::endpoint::{DocumentScript, EventPublisher, RendererClient, RendererCommand, RendererRequest, monotonic_timestamp};
use smol::io::{AsyncReadExt, AsyncWriteExt};
use crate::socket_io::SocketReader;

static INITIAL_RENDERER: std::sync::Mutex<Option<Renderer>> = std::sync::Mutex::new(None);

impl crate::NavigationService {
    /// Start the first document's renderer before exposing the browser endpoint.
    ///
    /// # Errors
    /// Returns an error if the slot is occupied or the sandbox greeting fails.
    pub fn prepare_renderer() -> io::Result<()> {
        let renderer = smol::block_on(Renderer::launch())?;
        let mut initial = INITIAL_RENDERER.lock().map_err(|_| io::Error::other("renderer lock poisoned"))?;
        if initial.is_some() { return Err(io::Error::other("renderer already prepared")); }
        *initial = Some(renderer);
        Ok(())
    }

    /// Close the initial renderer if the browser exits before navigating.
    pub fn close_unused_renderer() {
        let unused = INITIAL_RENDERER.lock().unwrap_or_else(|error| error.into_inner()).take();
        drop(unused);
    }
}

struct Renderer {
    stream: smol::Async<UnixStream>,
    process: services::ProcessGuard,
    clients: Vec<InspectorAttachment>,
    next_client: u32,
}

enum InspectorMessage {
    Response(u32, serde_json_lenient::Value),
    Notification,
}

struct InspectorAttachment {
    id: u32,
    client: RendererClient,
    _closure: smol::Task<()>,
}

enum InspectorActivity {
    Command(RendererCommand),
    Closed,
    Detached(u32),
    Readable,
}

impl Renderer {
    async fn spawn() -> io::Result<Self> {
        let initial = INITIAL_RENDERER.lock().map_err(|_| io::Error::other("renderer lock poisoned"))?.take();
        match initial {
            Some(renderer) => Ok(renderer),
            None => Self::launch().await,
        }
    }

    async fn launch() -> io::Result<Self> {
        let mut command = Command::new(crate::role_executable()?);
        command.arg("--renderer-role").env_clear();
        match std::env::var_os("MANGANESE_JAVASCRIPT").as_deref() {
            Some(value) if value == "0" => { command.arg("--disable-javascript"); }
            Some(value) if value != "1" => return Err(io::Error::other("expected MANGANESE_JAVASCRIPT=0 or 1")),
            _ => (),
        }
        let (channel, process) = services::NetworkProcess::spawn(command)?.into_parts();
        let socket = channel.into_stream();
        rustix::fs::fcntl_setfl(&socket, rustix::fs::fcntl_getfl(&socket)? | rustix::fs::OFlags::NONBLOCK)?;
        let stream = smol::Async::new_nonblocking(socket)?;
        let mut ready = [0];
        smol::future::or(SocketReader(&stream).read_exact(&mut ready), timeout()).await?;
        if ready != [1] { return Err(io::Error::other("invalid renderer sandbox greeting")); }
        Ok(Self { stream, process, clients: Vec::new(), next_client: 0 })
    }

    async fn field(mut stream: &smol::Async<UnixStream>, data: &[u8]) -> io::Result<()> {
        let length = u32::try_from(data.len()).map_err(io::Error::other)?;
        stream.write_all(&length.to_le_bytes()).await?;
        stream.write_all(data).await
    }

    fn attach(&mut self, client: RendererClient, detached: &smol::channel::Sender<u32>) -> io::Result<u32> {
        match self.clients.iter().find(|attachment| client.same_session(&attachment.client)) {
            Some(attachment) => Ok(attachment.id),
            None => {
                let id = self.next_client.checked_add(1).ok_or_else(|| io::Error::other("inspector session ID exhausted"))?;
                self.next_client = id;
                let connected = client.clone();
                let detached = detached.clone();
                let closure = smol::spawn(async move {
                    connected.wait_closed().await;
                    let _ = detached.send(id).await;
                });
                self.clients.push(InspectorAttachment { id, client, _closure: closure });
                Ok(id)
            }
        }
    }

    async fn write_script(mut stream: &smol::Async<UnixStream>, script: &DocumentScript) -> io::Result<()> {
        stream.write_all(&script.identifier.to_le_bytes()).await?;
        stream.write_all(&[u8::from(script.command_line)]).await?;
        Self::field(stream, script.source.as_bytes()).await?;
        Self::field(stream, script.world.as_bytes()).await
    }

    async fn dispatch(&mut self, command: &RendererCommand, detached: &smol::channel::Sender<u32>) -> io::Result<Vec<u8>> {
        let owner = self.attach(command.client(), detached)?;
        let send = async {
            let mut stream = &self.stream;
            stream.write_all(&[match command.request { RendererRequest::Protocol { .. } => 0, RendererRequest::AddScript(_) => 2 }]).await?;
            stream.write_all(&owner.to_le_bytes()).await?;
            stream.write_all(&command.id.to_le_bytes()).await?;
            match &command.request {
                RendererRequest::Protocol { method, message } => {
                    Self::field(stream, method.as_bytes()).await?;
                    Self::field(stream, message).await
                }
                RendererRequest::AddScript(script) => Self::write_script(stream, script).await,
            }
        };
        let receive = async {
            loop {
                if let InspectorMessage::Response(client, value) = self.read_inspector().await? {
                    if client != owner || value["id"].as_i64() != Some(i64::from(command.id)) {
                        return Err(io::Error::other("unsolicited inspector response"));
                    }
                    return serde_json_lenient::to_vec(&value).map_err(io::Error::other);
                }
            }
        };
        smol::future::try_zip(send, receive).await.map(|((), reply)| reply)
    }

    async fn read_inspector(&self) -> io::Result<InspectorMessage> {
        let mut stream = SocketReader(&self.stream);
        let mut kind = [0];
        let mut owner = [0; 4];
        let mut length = [0; 4];
        stream.read_exact(&mut kind).await?;
        stream.read_exact(&mut owner).await?;
        stream.read_exact(&mut length).await?;
        let owner = u32::from_le_bytes(owner);
        let length = u32::from_le_bytes(length) as usize;
        if !(1..=32 << 20).contains(&length) { return Err(io::Error::other("invalid inspector message size")); }
        let mut message = vec![0; length];
        stream.read_exact(&mut message).await?;
        let value: serde_json_lenient::Value = serde_json_lenient::from_slice(&message).map_err(io::Error::other)?;
        if value.get("sessionId").is_some() { return Err(io::Error::other("unexpected inspector session ID")); }
        match kind[0] {
            0 if value.get("method").is_none() && (value.get("result").is_some() != value.get("error").is_some()) =>
                Ok(InspectorMessage::Response(owner, value)),
            1 if value["method"].as_str().is_some() && value.get("params").is_none_or(serde_json_lenient::Value::is_object) &&
                value.get("id").is_none() && value.get("result").is_none() && value.get("error").is_none() => {
                if !value["method"].as_str().is_some_and(|method| method.starts_with("Page.")) &&
                    let Some(attachment) = self.clients.iter().find(|attachment| attachment.id == owner) {
                    attachment.client.notify(&serde_json_lenient::to_vec(&value).map_err(io::Error::other)?);
                }
                Ok(InspectorMessage::Notification)
            }
            _ => Err(io::Error::other("invalid inspector message")),
        }
    }

    async fn serve(&mut self, requests: smol::channel::Receiver<RendererCommand>,
        detached: smol::channel::Sender<u32>, closures: smol::channel::Receiver<u32>) -> io::Result<()> {
        loop {
            let activity = smol::future::or(
                smol::future::or(
                    async { closures.recv().await.map(InspectorActivity::Detached).map_err(io::Error::other) },
                    async { Ok(requests.recv().await.map_or(InspectorActivity::Closed, InspectorActivity::Command)) },
                ),
                async { self.stream.readable().await.map(|()| InspectorActivity::Readable) },
            ).await?;
            match activity {
                InspectorActivity::Command(command) => {
                    let reply = smol::future::or(self.dispatch(&command, &detached), timeout()).await?;
                    command.respond(&reply);
                }
                InspectorActivity::Closed => return Ok(()),
                InspectorActivity::Detached(id) => {
                    self.clients.retain(|attachment| attachment.id != id);
                    let send = async {
                        self.stream.write_all(&[1]).await?;
                        self.stream.write_all(&id.to_le_bytes()).await
                    };
                    smol::future::or(send, timeout()).await?;
                }
                InspectorActivity::Readable => {
                    if let InspectorMessage::Response(_, _) = smol::future::or(self.read_inspector(), timeout()).await? {
                        return Err(io::Error::other("unsolicited inspector response"));
                    }
                }
            }
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        let _ = self.stream.get_ref().shutdown(Shutdown::Both);
        let deadline = Instant::now() + Duration::from_millis(300);
        while let Ok(None) = self.process.try_wait() {
            if Instant::now() >= deadline { break; }
            let _ = rustix::thread::nanosleep(&rustix::time::Timespec { tv_sec: 0, tv_nsec: 2_000_000 });
        }
    }
}

pub(crate) async fn commit(executor: &smol::LocalExecutor<'static>, publisher: &EventPublisher,
    network: &crate::navigation::PageNetwork,
    frame: &str, loader: &str, url: &str, response: &crate::NetworkResponse,
    reload_script: Option<String>) -> io::Result<Option<smol::Task<()>>> {
    let frame_id: &[u8; 32] = frame.as_bytes().try_into().map_err(io::Error::other)?;
    let mut renderer = Renderer::spawn().await?;
    let (detached, closures) = smol::channel::bounded(16);
    let mut overrides = Vec::new();
    for (client, message) in publisher.renderer_overrides(frame) {
        overrides.push((renderer.attach(client, &detached)?, message));
    }
    let mut scripts = Vec::new();
    for (client, entries) in publisher.document_scripts(frame) {
        let owner = renderer.attach(client, &detached)?;
        scripts.extend(entries.into_iter().map(|script| (owner, script)));
    }
    if let Some(source) = reload_script {
        scripts.push((0, DocumentScript { identifier: 1, source, world: String::new(), command_line: false }));
    }
    let mime = response.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case(b"content-type"))
        .map(|(_, value)| crate::cdp::media_type(value)).unwrap_or_default();
    let (times, title) = smol::future::or(async {
        renderer.stream.write_all(frame_id).await?;
        renderer.stream.write_all(&response.status.to_le_bytes()).await?;
        Renderer::field(&renderer.stream, loader.as_bytes()).await?;
        Renderer::field(&renderer.stream, url.as_bytes()).await?;
        Renderer::field(&renderer.stream, mime.as_bytes()).await?;
        Renderer::field(&renderer.stream, &response.body).await?;
        let count = u32::try_from(overrides.len()).map_err(io::Error::other)?;
        renderer.stream.write_all(&count.to_le_bytes()).await?;
        for (owner, message) in &overrides {
            renderer.stream.write_all(&owner.to_le_bytes()).await?;
            Renderer::field(&renderer.stream, message).await?;
        }
        let count = u32::try_from(scripts.len()).map_err(io::Error::other)?;
        renderer.stream.write_all(&count.to_le_bytes()).await?;
        for (owner, script) in &scripts {
            renderer.stream.write_all(&owner.to_le_bytes()).await?;
            Renderer::write_script(&renderer.stream, script).await?;
        }
        let mut times = [0.0; 2];
        for (expected, time) in [1, 2].into_iter().zip(&mut times) {
            let mut kind = [0];
            loop {
                SocketReader(&renderer.stream).read_exact(&mut kind).await?;
                let mime = match kind[0] {
                    3 => "text/css",
                    4 => "image/png",
                    _ => break,
                };
                let mut length = [0; 2];
                SocketReader(&renderer.stream).read_exact(&mut length).await?;
                let mut bytes = vec![0; usize::from(u16::from_le_bytes(length))];
                SocketReader(&renderer.stream).read_exact(&mut bytes).await?;
                let url = String::from_utf8(bytes).map_err(io::Error::other)?;
                let body = network.renderer_resource(frame, loader, url, mime).await;
                Renderer::field(&renderer.stream, body.as_deref().unwrap_or_default()).await?;
            }
            if kind != [expected] { return Err(io::Error::other("invalid renderer lifecycle")); }
            *time = monotonic_timestamp();
        }
        let mut length = [0; 4];
        SocketReader(&renderer.stream).read_exact(&mut length).await?;
        let length = u32::from_le_bytes(length) as usize;
        if length > 1 << 20 { return Err(io::Error::other("invalid document title size")); }
        let mut title = vec![0; length];
        SocketReader(&renderer.stream).read_exact(&mut title).await?;
        Ok((times, String::from_utf8(title).map_err(io::Error::other)?))
    }, timeout()).await?;
    let (commands, requests) = smol::channel::bounded(16);
    if !publisher.rendered(frame, loader, commands, times, title) { return Ok(None); }
    Ok(Some(executor.spawn(async move {
        if let Err(error) = renderer.serve(requests, detached, closures).await {
            eprintln!("renderer dispatch failed: {error}");
        }
    })))
}

async fn timeout<T>() -> io::Result<T> {
    smol::Timer::after(Duration::from_secs(10)).await;
    Err(io::Error::from(io::ErrorKind::TimedOut))
}
