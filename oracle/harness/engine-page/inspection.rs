//! Classic script completions and awaited Promise results in the page's main world.
use std::ffi::{c_int, c_void};
use std::num::NonZeroU64;
use web_protocol::{Failure, FromPage, InspectorValue as Value, MAX_STRING, MAX_VALUE_BYTES,
    MAX_VALUE_NODES, Primitive, Utf16, ValueFailure, encode_value};

use super::{Host, Reply};

#[repr(C)]
struct Field {
    kind: u32,
    number: f64,
    text: *const u16,
    length: usize,
}

type Emit = unsafe extern "C" fn(*mut c_void, *const u16, usize, &Field) -> bool;

unsafe extern "C" {
    unsafe fn lb_inspect(page: *mut c_void, source: *const u8, length: usize,
        context: *mut c_void, emit: Emit) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_inspect_dedicated(source: *const u8, length: usize, context: *mut c_void, emit: Emit) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_await(page: *mut c_void, id: u64, source: *const u8, length: usize,
        context: *mut c_void, emit: Emit) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_poll_awaited(page: *mut c_void, id: u64, context: *mut c_void, emit: Emit) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_cancel_awaited(page: *mut c_void, id: u64) -> bool;
}

pub(super) enum Inspection<'a> {
    #[cfg(feature = "embedded")]
    Dedicated(&'a str),
    Immediate { source: &'a str, by_value: bool },
    #[cfg(feature = "embedded")]
    Await(&'a str),
    #[cfg(feature = "embedded")]
    Poll(NonZeroU64),
}

enum Output {
    Empty,
    Undefined,
    Scalar(Value),
    Object { fields: Vec<(Vec<u16>, Value)>, remaining: usize },
}

unsafe extern "C" fn receive(context: *mut c_void, key: *const u16, size: usize, field: &Field) -> bool {
    // SAFETY: inspect lends its local output exclusively for the synchronous callbacks.
    let output = unsafe { &mut *context.cast::<Output>() };
    let root = key.is_null();
    if root != matches!(output, Output::Empty) || size > MAX_VALUE_BYTES / 2 || field.length > MAX_STRING / 2 {
        return false;
    }
    if let Output::Object { fields, remaining } = output {
        if fields.len() >= MAX_VALUE_NODES - 1 { return false; }
        let Some(bytes) = remaining.checked_sub(2 * (size + field.length)) else { return false; };
        *remaining = bytes;
    }
    let value = match field.kind {
        0 if root => { *output = Output::Undefined; return true; }
        1 => Value::Null,
        2 | 3 => Value::Boolean(field.kind == 3),
        4 => Value::Number(field.number),
        5 if !field.text.is_null() => {
            // SAFETY: the script reader lends this bounded span until the callback returns.
            Value::String(unsafe { std::slice::from_raw_parts(field.text, field.length) }.to_vec())
        }
        6 if root => {
            *output = Output::Object { fields: Vec::new(), remaining: MAX_VALUE_BYTES };
            return true;
        }
        _ => return false,
    };
    match output {
        Output::Empty => *output = Output::Scalar(value),
        Output::Object { fields, .. } => {
            // SAFETY: object fields have non-null keys, even for the empty string.
            let name = unsafe { std::slice::from_raw_parts(key, size) };
            fields.push((name.to_vec(), value));
        }
        _ => return false,
    }
    true
}

impl Host {
    #[cfg(feature = "embedded")]
    pub(super) fn cancel_evaluation(&mut self, id: NonZeroU64, evaluation: NonZeroU64) -> Result<Reply, Failure> {
        // SAFETY: the page is live on its owner thread. The ID never identifies a pointer.
        if !unsafe { lb_cancel_awaited(self.page, evaluation.get()) } { return Err(Failure::Unsupported); }
        Ok((FromPage::EvaluationCanceled { id }, None))
    }

    #[cfg(feature = "embedded")]
    pub(crate) fn inspect_worker(id: NonZeroU64, bytes: &[u8]) -> Result<Reply, Failure> {
        let source = Self::script_source(bytes)?;
        Self::read_value(std::ptr::null_mut(), id, Inspection::Dedicated(&source))
    }

    pub(super) fn inspect(&mut self, id: NonZeroU64, operation: Inspection<'_>) -> Result<Reply, Failure> {
        Self::read_value(self.page, id, operation)
    }

    fn read_value(page: *mut c_void, id: NonZeroU64, operation: Inspection<'_>) -> Result<Reply, Failure> {
        let mut output = Output::Empty;
        let context = std::ptr::from_mut(&mut output).cast();
        let by_value = !matches!(operation, Inspection::Immediate { by_value: false, .. });
        // SAFETY: the worker owns the live document. The callback cannot reenter
        // the VM. Each call lends only its local output and any source bytes.
        // A pending evaluation retains a JS root, never the source or sink.
        let status = unsafe {
            match operation {
                #[cfg(feature = "embedded")]
                Inspection::Dedicated(source) => lb_inspect_dedicated(source.as_ptr(), source.len(), context, receive),
                Inspection::Immediate { source, .. } =>
                    lb_inspect(page, source.as_ptr(), source.len(), context, receive),
                #[cfg(feature = "embedded")]
                Inspection::Await(source) =>
                    lb_await(page, id.get(), source.as_ptr(), source.len(), context, receive),
                #[cfg(feature = "embedded")]
                Inspection::Poll(evaluation) => lb_poll_awaited(page, evaluation.get(), context, receive),
            }
        };
        let unsupported = || {
            if by_value {
                Ok((FromPage::ValueError { id, reason: ValueFailure::Unsupported }, None))
            } else {
                Err(Failure::Unsupported)
            }
        };
        match status {
            0 => {}
            2 => return unsupported(),
            #[cfg(feature = "embedded")]
            3 if matches!(output, Output::Empty) && !matches!(operation, Inspection::Immediate { .. }) =>
                return Ok((FromPage::EvaluationPending { id }, None)),
            4 => return Err(Failure::Exception),
            5 if !matches!(operation, Inspection::Immediate { .. }) => {}
            6 => return Err(Failure::Limit),
            _ => return Err(Failure::Internal),
        }
        let reply = |value, data| {
            let result = if status == 5 { FromPage::Thrown { id, value } } else { FromPage::Evaluated { id, value } };
            Ok((result, data))
        };
        let value = match output {
            Output::Undefined => Primitive::Undefined,
            Output::Scalar(Value::Null) => Primitive::Null,
            Output::Scalar(Value::Boolean(value)) => Primitive::Boolean(value),
            Output::Scalar(Value::Number(value)) => Primitive::Number(value.to_bits()),
            Output::Scalar(Value::String(text)) => {
                let bytes = Utf16::String.encode(&text).map_err(|_| Failure::Limit)?;
                let value = Primitive::String { bytes: bytes.len() as u32 };
                return reply(value, Some(bytes));
            }
            Output::Object { fields, .. } => {
                if !by_value || status == 5 { return unsupported(); }
                let Ok(data) = encode_value(&Value::Object(fields)) else { return unsupported(); };
                return Ok((FromPage::ByValue { id, bytes: data.len() as u32 }, Some(data)));
            }
            _ => return Err(Failure::Internal),
        };
        reply(value, None)
    }
}
