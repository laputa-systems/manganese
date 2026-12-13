//! The startup trace a launcher requests with `--trace-startup`, written once as Chrome JSON
//! when its duration expires or the browser shuts down, whichever comes first.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use devtools_endpoint::launch;
use diagnostics::{Batch, Collector};
use serde_json_lenient::{Value, json};

use crate::browser_log;
use crate::network_trace::{Stamp, chrome_request_event};

const UNPARSEABLE_DURATION: Duration = Duration::from_secs(5);
const STARTUP: &str = "startup";
const REQUESTS: &str = "toplevel";

/// Category names to record. An empty list records every category.
#[derive(Debug, PartialEq, Eq)]
struct Categories(Vec<String>);

impl Categories {
    fn parse(list: &str) -> io::Result<Self> {
        list.split(',').filter(|name| !name.is_empty()).map(|name| {
            if name.starts_with('-') || name.contains(['*', '?']) {
                return Err(invalid(format!("unsupported trace category pattern {name}")));
            }
            Ok(name.to_owned())
        }).collect::<io::Result<_>>().map(Self)
    }

    fn records(&self, category: &str) -> bool {
        self.0.is_empty() || self.0.iter().any(|name| name == category)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct StartupTraceConfig {
    categories: Categories,
    /// `None` records until shutdown.
    duration: Option<Duration>,
    file: PathBuf,
}

impl StartupTraceConfig {
    /// Reads the values of `--trace-startup` and its `-duration`, `-format` and `-file` switches.
    ///
    /// # Errors
    /// Rejects category patterns, a missing file and any format other than `json`.
    pub fn from_switches(categories: &str, duration: Option<&str>, format: Option<&str>, file: Option<&str>) -> io::Result<Self> {
        if format != Some("json") {
            return Err(invalid("the startup trace requires --trace-startup-format=json"));
        }
        let file = file.filter(|file| !file.is_empty())
            .ok_or_else(|| invalid("the startup trace requires --trace-startup-file"))?;
        let duration = match duration.map(str::parse::<i64>) {
            None => None,
            Some(Ok(seconds)) => u64::try_from(seconds).ok().filter(|&seconds| seconds != 0).map(Duration::from_secs),
            Some(Err(_)) => Some(UNPARSEABLE_DURATION),
        };
        Ok(Self { categories: Categories::parse(categories)?, duration, file: file.into() })
    }
}

#[derive(Debug)]
struct Milestone {
    name: &'static str,
    thread: u64,
    start_ns: u64,
    /// `None` marks an instant.
    duration_ns: Option<u64>,
}

/// Browser startup milestones gathered before the trace writer starts.
#[derive(Debug)]
pub struct StartupTrace {
    config: StartupTraceConfig,
    began: Instant,
    milestones: Vec<Milestone>,
}

impl StartupTrace {
    pub fn begin(config: StartupTraceConfig) -> Self {
        let milestones = Stamp::now().map(|stamp| Milestone { name: "Startup.BrowserMainEntryPoint",
            thread: stamp.thread(), start_ns: stamp.time_ns(), duration_ns: None }).into_iter().collect();
        Self { config, began: Instant::now(), milestones }
    }

    /// Times one startup step on the calling thread.
    pub fn span<T>(&mut self, name: &'static str, step: impl FnOnce() -> T) -> T {
        let before = Stamp::now();
        let result = step();
        if let (Some(before), Some(after)) = (before, Stamp::now()) {
            self.milestones.push(Milestone { name, thread: before.thread(), start_ns: before.time_ns(),
                duration_ns: Some(after.time_ns().saturating_sub(before.time_ns())) });
        }
        result
    }

    /// Writes the trace from its own thread, so a busy or idle browser cannot delay it.
    /// `requests` supplies the request milestones of the browser and its network process.
    ///
    /// # Errors
    /// Returns an error if the writer thread cannot start.
    pub fn start_writer(self, network_process: u32, requests: Collector) -> io::Result<StartupTraceWriter> {
        let (close, closed) = mpsc::channel::<Abandon>();
        let thread = std::thread::Builder::new().name("startup-trace".into()).spawn(move || {
            let abandoned = match self.config.duration.and_then(|duration| self.began.checked_add(duration)) {
                Some(deadline) => closed.recv_timeout(deadline.saturating_duration_since(Instant::now())).is_ok(),
                None => closed.recv().is_ok(),
            };
            if !abandoned { self.write(network_process, requests.take()); }
        })?;
        Ok(StartupTraceWriter { open: Some((close, thread)) })
    }

    fn write(&self, network_process: u32, requests: Batch) {
        let path = &self.config.file;
        let written = self.render(std::process::id(), network_process, &requests)
            .and_then(|trace| replace_file(path, &trace));
        if let Err(error) = written {
            browser_log::error(format_args!("Startup tracing failed: couldn't open file: {} ({error})", path.display()));
        }
    }

    fn render(&self, browser: u32, network: u32, requests: &Batch) -> io::Result<Vec<u8>> {
        let mut events = vec![
            metadata("process_name", browser, "Browser"),
            metadata("thread_name", browser, "CrBrowserMain"),
        ];
        let mut timed = Vec::new();
        if self.config.categories.records(STARTUP) {
            for milestone in &self.milestones {
                let mut event = json!({"name": milestone.name, "cat": STARTUP, "ph": "I", "s": "t",
                    "pid": browser, "tid": milestone.thread, "ts": milestone.start_ns / 1000, "args": {}});
                if let Some(duration) = milestone.duration_ns {
                    event["ph"] = Value::from("X");
                    event["dur"] = Value::from(duration / 1000);
                    if let Some(fields) = event.as_object_mut() { fields.remove("s"); }
                }
                timed.push((milestone.start_ns, event));
            }
        }
        if self.config.categories.records(REQUESTS) {
            events.push(metadata("process_name", network, "Service: network.mojom.NetworkService"));
            events.push(metadata("thread_name", network, "network.CrUtilityMain"));
            for record in &requests.records {
                timed.push((record.context.time_ns, chrome_request_event(record, REQUESTS)?));
            }
        }
        timed.sort_by_key(|&(time, _)| time);
        events.extend(timed.into_iter().map(|(_, event)| event));
        let identity = launch::identity();
        Ok(serde_json_lenient::to_vec(&json!({"traceEvents": events, "metadata": {
            "clock-domain": "LINUX_CLOCK_MONOTONIC",
            "revision": identity.revision,
            "user-agent": identity.user_agent,
            "dropped-records": requests.dropped,
        }}))?)
    }
}

#[derive(Debug)]
struct Abandon;

/// Dropping this writes the trace, unless its duration already has, and waits for the file.
#[derive(Debug)]
#[must_use]
pub struct StartupTraceWriter {
    open: Option<(mpsc::Sender<Abandon>, JoinHandle<()>)>,
}

impl StartupTraceWriter {
    /// Ends collection without writing a trace that its duration has not already written.
    pub fn abandon(self) {
        if let Some((close, _)) = &self.open {
            // A writer that already finished has nothing left to abandon.
            let _ = close.send(Abandon);
        }
    }
}

impl Drop for StartupTraceWriter {
    fn drop(&mut self) {
        if let Some((close, thread)) = self.open.take() {
            drop(close);
            if thread.join().is_err() {
                browser_log::error(format_args!("Startup tracing failed: the trace writer panicked"));
            }
        }
    }
}

fn metadata(name: &str, process: u32, value: &str) -> Value {
    json!({"name": name, "cat": "__metadata", "ph": "M", "pid": process, "tid": process, "ts": 0, "args": {"name": value}})
}

/// Readers never observe a partial file, and an existing link is replaced instead of followed.
fn replace_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    let name = path.file_name().ok_or_else(|| invalid("the trace path has no file name"))?;
    let mut temporary = OsString::from(".");
    temporary.push(name);
    temporary.push(format!(".{}.tmp", std::process::id()));
    let temporary = path.with_file_name(temporary);
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
    let written = file.write_all(contents).and_then(|()| std::fs::rename(&temporary, path));
    if written.is_err() { let _ = std::fs::remove_file(&temporary); }
    written
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(duration: Option<&str>) -> StartupTraceConfig {
        StartupTraceConfig::from_switches("startup,toplevel", duration, Some("json"), Some("/trace.json")).unwrap()
    }

    #[test]
    fn duration_values_follow_the_reference_browser() {
        assert_eq!(config(None).duration, None);
        assert_eq!(config(Some("0")).duration, None);
        assert_eq!(config(Some("-3")).duration, None);
        assert_eq!(config(Some("2")).duration, Some(Duration::from_secs(2)));
        assert_eq!(config(Some("soon")).duration, Some(Duration::from_secs(5)));
    }

    #[test]
    fn unsupported_requests_are_rejected_instead_of_recorded_differently() {
        for (categories, format, file) in [("startup", None, Some("/t")), ("startup", Some("proto"), Some("/t")),
            ("startup", Some("json"), None), ("-toplevel", Some("json"), Some("/t")), ("star*", Some("json"), Some("/t"))] {
            let error = StartupTraceConfig::from_switches(categories, None, format, file).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{categories} {format:?} {file:?}");
        }
    }

    #[test]
    fn a_requested_category_list_drops_every_other_category() {
        let only_startup = Categories::parse("startup").unwrap();
        assert!(only_startup.records(STARTUP));
        assert!(!only_startup.records(REQUESTS));
        assert!(Categories::parse("").unwrap().records(REQUESTS));
    }
}
