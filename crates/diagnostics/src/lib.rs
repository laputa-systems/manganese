//! Bounded local diagnostic records with caller-supplied correlation.
//!
//! ```
//! use diagnostics::{Collector, Context};
//! # fn main() -> Result<(), diagnostics::RecordError> {
//! let collector = Collector::new(100, 1024);
//! collector.event(Context { process: 1, thread: 2, time_ns: 3 }, "ready", &[])?;
//! assert_eq!(collector.take().records.len(), 1);
//! # Ok(())
//! # }
//! ```

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static NEXT_SPAN: AtomicU64 = AtomicU64::new(1);

/// A timestamp in nanoseconds on a clock shared by all correlated producers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Context {
    pub process: u32,
    pub thread: u64,
    pub time_ns: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpanId {
    process: u32,
    sequence: u64,
}

impl SpanId {
    pub fn from_parts(process: u32, sequence: u64) -> Self { Self { process, sequence } }
    pub fn process(self) -> u32 { self.process }
    pub fn sequence(self) -> u64 { self.sequence }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Level { Error, Warn, Info, Debug, Trace }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Value<'a> { Text(&'a str), Integer(i64), Unsigned(u64), Boolean(bool) }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Field<'a> { pub name: &'a str, pub value: Value<'a> }

impl<'a> Field<'a> {
    pub fn new(name: &'a str, value: Value<'a>) -> Self { Self { name, value } }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OwnedValue { Text(String), Integer(i64), Unsigned(u64), Boolean(bool) }

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwnedField { pub name: String, pub value: OwnedValue }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Event { span: Option<SpanId> },
    SpanBegin { id: SpanId },
    SpanEnd { id: SpanId },
    Log { level: Level },
    Histogram { sample: i64 },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    pub context: Context,
    pub kind: Kind,
    pub name: String,
    pub fields: Vec<OwnedField>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Batch { pub records: Vec<Record>, pub dropped: u64 }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordError { Full, TooLarge, SpanIdsExhausted }

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Full => "diagnostics collector is full",
            Self::TooLarge => "diagnostic record exceeds its payload limit",
            Self::SpanIdsExhausted => "diagnostic span identifiers exhausted",
        })
    }
}

impl std::error::Error for RecordError {}

#[derive(Debug)]
struct State { records: VecDeque<Record>, dropped: u64 }
#[derive(Debug)]
struct Inner { capacity: usize, max_payload_bytes: usize, state: Mutex<State> }

#[derive(Clone, Debug)]
pub struct Collector { inner: Arc<Inner> }

/// A span is closed explicitly; dropping it records no end event.
#[must_use]
#[derive(Debug)]
pub struct Span { collector: Collector, id: SpanId }

impl Collector {
    /// Limits record count and the sum of name, field names, text values and
    /// per-field storage charged to each record. Full collectors drop new records.
    pub fn new(capacity: usize, max_payload_bytes: usize) -> Self {
        Self { inner: Arc::new(Inner { capacity, max_payload_bytes, state: Mutex::new(State { records: VecDeque::new(), dropped: 0 }) }) }
    }

    /// # Errors
    /// Returns an error if the record cannot be collected.
    pub fn event(&self, context: Context, name: &str, fields: &[Field<'_>]) -> Result<(), RecordError> {
        self.record(context, Kind::Event { span: None }, name, fields)
    }

    /// # Errors
    /// Returns an error if the record cannot be collected.
    pub fn event_in_span(&self, context: Context, span: SpanId, name: &str, fields: &[Field<'_>]) -> Result<(), RecordError> {
        self.record(context, Kind::Event { span: Some(span) }, name, fields)
    }

    /// # Errors
    /// Returns an error if the record cannot be collected or identifiers are exhausted.
    pub fn begin_span(&self, context: Context, name: &str, fields: &[Field<'_>]) -> Result<Span, RecordError> {
        let sequence = NEXT_SPAN.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1)).map_err(|_| RecordError::SpanIdsExhausted)?;
        let id = SpanId { process: context.process, sequence };
        self.record(context, Kind::SpanBegin { id }, name, fields)?;
        Ok(Span { collector: self.clone(), id })
    }

    /// # Errors
    /// Returns an error if the record cannot be collected.
    pub fn log(&self, context: Context, level: Level, name: &str, fields: &[Field<'_>]) -> Result<(), RecordError> {
        self.record(context, Kind::Log { level }, name, fields)
    }

    /// # Errors
    /// Returns an error if the record cannot be collected.
    pub fn histogram(&self, context: Context, name: &str, sample: i64) -> Result<(), RecordError> {
        self.record(context, Kind::Histogram { sample }, name, &[])
    }

    /// Removes the current records and resets the count of rejected records.
    pub fn take(&self) -> Batch {
        let mut state = self.inner.state.lock().expect("diagnostics mutex poisoned");
        Batch { records: state.records.drain(..).collect(), dropped: std::mem::take(&mut state.dropped) }
    }

    fn record(&self, context: Context, kind: Kind, name: &str, fields: &[Field<'_>]) -> Result<(), RecordError> {
        let size = fields.iter().try_fold(name.len(), |size, field| {
            let text = match field.value { Value::Text(value) => value.len(), _ => 0 };
            size.checked_add(std::mem::size_of::<OwnedField>())?.checked_add(field.name.len())?.checked_add(text)
        });
        let mut state = self.inner.state.lock().expect("diagnostics mutex poisoned");
        let error = if size.is_none_or(|size| size > self.inner.max_payload_bytes) { Some(RecordError::TooLarge) }
            else if state.records.len() == self.inner.capacity { Some(RecordError::Full) }
            else { None };
        if let Some(error) = error {
            state.dropped = state.dropped.saturating_add(1);
            return Err(error);
        }
        let fields = fields.iter().map(|field| OwnedField {
            name: field.name.to_owned(),
            value: match field.value {
                Value::Text(value) => OwnedValue::Text(value.to_owned()),
                Value::Integer(value) => OwnedValue::Integer(value),
                Value::Unsigned(value) => OwnedValue::Unsigned(value),
                Value::Boolean(value) => OwnedValue::Boolean(value),
            },
        }).collect();
        state.records.push_back(Record { context, kind, name: name.to_owned(), fields });
        Ok(())
    }
}

impl Span {
    pub fn id(&self) -> SpanId { self.id }

    /// # Errors
    /// Returns an error if the end record cannot be collected; the span is consumed.
    pub fn end(self, context: Context, fields: &[Field<'_>]) -> Result<(), RecordError> {
        self.collector.record(context, Kind::SpanEnd { id: self.id }, "", fields)
    }
}
