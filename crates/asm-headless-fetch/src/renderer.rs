use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::time::{Duration, Instant};
use devtools_endpoint::endpoint::{EventPublisher, RendererCommand, monotonic_timestamp};
use smol::io::{AsyncReadExt, AsyncWriteExt};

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
        let mut stream = smol::Async::new(channel.into_stream())?;
        let mut ready = [0];
        smol::future::or(stream.read_exact(&mut ready), timeout()).await?;
        if ready != [1] { return Err(io::Error::other("invalid renderer sandbox greeting")); }
        Ok(Self { stream, process })
    }

    async fn field(&mut self, data: &[u8]) -> io::Result<()> {
        let length = u32::try_from(data.len()).map_err(io::Error::other)?;
        self.stream.write_all(&length.to_le_bytes()).await?;
        self.stream.write_all(data).await
    }

    async fn dispatch(&mut self, command: &RendererCommand) -> io::Result<Vec<u8>> {
        self.stream.write_all(&command.id.to_le_bytes()).await?;
        self.field(command.method.as_bytes()).await?;
        self.field(&command.message).await?;
        let mut length = [0; 4];
        self.stream.read_exact(&mut length).await?;
        let length = u32::from_le_bytes(length) as usize;
        if !(1..=32 << 20).contains(&length) { return Err(io::Error::other("invalid inspector reply size")); }
        let mut reply = vec![0; length];
        self.stream.read_exact(&mut reply).await?;
        let value: serde_json_lenient::Value = serde_json_lenient::from_slice(&reply).map_err(io::Error::other)?;
        if value["id"].as_i64() != Some(i64::from(command.id)) || value.get("method").is_some() ||
            value.get("sessionId").is_some() || (value.get("result").is_some() == value.get("error").is_some()) {
            return Err(io::Error::other("invalid inspector response"));
        }
        serde_json_lenient::to_vec(&value).map_err(io::Error::other)
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        let _ = self.stream.get_ref().shutdown(Shutdown::Both);
        let deadline = Instant::now() + Duration::from_millis(300);
        while let Ok(None) = self.process.try_wait() {
            if Instant::now() >= deadline { break; }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

pub(crate) async fn commit(executor: &smol::LocalExecutor<'static>, publisher: &EventPublisher,
    network: &crate::navigation::PageNetwork,
    frame: &str, loader: &str, url: &str, response: &crate::NetworkResponse) -> io::Result<Option<smol::Task<()>>> {
    let mut renderer = Renderer::spawn().await?;
    let mime = response.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case(b"content-type"))
        .map(|(_, value)| crate::cdp::media_type(value)).unwrap_or_default();
    let times = smol::future::or(async {
        renderer.stream.write_all(&response.status.to_le_bytes()).await?;
        renderer.field(url.as_bytes()).await?;
        renderer.field(mime.as_bytes()).await?;
        renderer.field(&response.body).await?;
        let mut times = [0.0; 2];
        for (expected, time) in [1, 2].into_iter().zip(&mut times) {
            let mut kind = [0];
            loop {
                renderer.stream.read_exact(&mut kind).await?;
                let mime = match kind[0] {
                    3 => "text/css",
                    4 => "image/png",
                    _ => break,
                };
                let mut length = [0; 2];
                renderer.stream.read_exact(&mut length).await?;
                let mut bytes = vec![0; usize::from(u16::from_le_bytes(length))];
                renderer.stream.read_exact(&mut bytes).await?;
                let url = String::from_utf8(bytes).map_err(io::Error::other)?;
                let body = network.renderer_resource(frame, loader, url, mime).await;
                renderer.field(body.as_deref().unwrap_or_default()).await?;
            }
            if kind != [expected] { return Err(io::Error::other("invalid renderer lifecycle")); }
            *time = monotonic_timestamp();
        }
        Ok(times)
    }, timeout()).await?;
    let (commands, requests) = smol::channel::bounded(16);
    if !publisher.rendered(frame, loader, commands, times) { return Ok(None); }
    Ok(Some(executor.spawn(async move {
        while let Ok(command) = requests.recv().await {
            match smol::future::or(renderer.dispatch(&command), timeout()).await {
                Ok(reply) => command.respond(&reply),
                Err(error) => {
                    eprintln!("renderer dispatch failed: {error}");
                    break;
                }
            }
        }
    })))
}

async fn timeout<T>() -> io::Result<T> {
    smol::Timer::after(Duration::from_secs(10)).await;
    Err(io::Error::from(io::ErrorKind::TimedOut))
}
