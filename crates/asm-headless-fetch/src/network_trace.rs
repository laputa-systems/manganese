use std::io;

use diagnostics::{Collector, Context, Field, OwnedValue, Record, Value};
use rustix::time::{ClockId, clock_gettime};
use serde::{Deserialize, Serialize};
use serde_json_lenient::json;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) enum WorkerPhase {
    FactoryStarted,
    Started,
    ResponseHead,
    Finished,
    Failed,
    Cancelled,
}

impl WorkerPhase {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::FactoryStarted => "network.factory_started",
            Self::Started => "network.request_started",
            Self::ResponseHead => "network.response_head",
            Self::Finished => "network.request_finished",
            Self::Failed => "network.request_failed",
            Self::Cancelled => "network.request_cancelled",
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Stamp {
    thread: u64,
    time_ns: u64,
}

impl Stamp {
    pub(crate) fn now() -> Option<Self> {
        let time = clock_gettime(ClockId::Monotonic);
        let seconds = u64::try_from(time.tv_sec).ok()?;
        let nanos = u64::try_from(time.tv_nsec).ok()?;
        let time_ns = seconds.checked_mul(1_000_000_000)?.checked_add(nanos)?;
        let thread = u64::try_from(rustix::thread::gettid().as_raw_pid()).ok()?;
        Some(Self { thread, time_ns })
    }

    pub(crate) fn thread(&self) -> u64 { self.thread }

    pub(crate) fn time_ns(&self) -> u64 { self.time_ns }

    pub(crate) fn record(self, collector: &Collector, process: u32, request: u64, name: &str) {
        let _ = collector.event(Context { process, thread: self.thread, time_ns: self.time_ns }, name,
            &[Field::new("request", Value::Unsigned(request))]);
    }
}

/// Renders one request milestone as a Chrome JSON instant event.
///
/// # Errors
/// Returns an error unless the record carries exactly its numeric request ID.
pub fn chrome_request_event(record: &Record, category: &str) -> io::Result<serde_json_lenient::Value> {
    let [field] = record.fields.as_slice() else { return Err(io::Error::other("expected the network trace request ID")); };
    let OwnedValue::Unsigned(request) = field.value else { return Err(io::Error::other("expected a numeric network trace request ID")); };
    Ok(json!({"name": record.name, "cat": category, "ph": "I", "s": "t",
        "pid": record.context.process, "tid": record.context.thread, "ts": record.context.time_ns / 1000,
        "args": {"request": request}}))
}

pub(crate) fn browser_mark(collector: &Collector, request: u64, name: &str) {
    if let Some(stamp) = Stamp::now() { stamp.record(collector, std::process::id(), request, name); }
}
