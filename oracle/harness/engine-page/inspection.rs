//! Classic script results and Promise completions across page and extension worlds.
use std::ffi::{c_int, c_void};
use std::num::NonZeroU64;
use web_protocol::{Failure, FromPage, InspectorValue as Value, MAX_STRING, MAX_VALUE_BYTES,
    MAX_VALUE_DEPTH, MAX_VALUE_NODES, Primitive, Utf16, ValueFailure, encode_value};

#[cfg(feature = "embedded")]
use web_protocol::{CallArgument, CallMode, ObjectKind, ToPage};

use super::{Host, Reply};

#[repr(C)]
struct Field {
    kind: u32,
    number: f64,
    text: *const u16,
    length: usize,
}

type Emit = unsafe extern "C" fn(*mut c_void, *const u16, usize, &Field) -> bool;

#[cfg(feature = "embedded")]
#[repr(C)]
struct Argument {
    object: u64,
    json: *const u16,
    length: usize,
}

#[cfg(feature = "embedded")]
#[repr(u32)]
#[derive(Clone, Copy)]
pub(super) enum Operation { Retain, InvokeRetain, InvokeValue, InvokeAwait }

#[cfg(feature = "embedded")]
#[repr(C)]
struct Invocation {
    operation: Operation,
    receiver: u64,
    arguments: *const Argument,
    count: usize,
}

unsafe extern "C" {
    #[cfg(feature = "embedded")]
    unsafe fn lb_inspect_object(page: *mut c_void, id: u64, source: *const u8, length: usize,
        request: &Invocation, context: *mut c_void, emit: Emit) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_release_object(page: *mut c_void, id: u64) -> bool;
    #[cfg(feature = "embedded")]
    unsafe fn lb_create_world(page: *mut c_void, slot: u8) -> bool;
    #[cfg(feature = "embedded")]
    unsafe fn lb_install_extension(page: *mut c_void, slot: u8, source: super::super::Span) -> bool;
    #[cfg(feature = "embedded")]
    unsafe fn lb_inspect_extension(page: *mut c_void, slot: u8, id: u64, source: *const u8, length: usize,
        context: *mut c_void, emit: Emit) -> c_int;
    #[cfg(feature = "embedded")]
    unsafe fn lb_inspect_world(page: *mut c_void, slot: u8, source: *const u8, length: usize,
        context: *mut c_void, emit: Emit) -> c_int;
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

pub(super) enum World {
    Main,
    #[cfg(feature = "embedded")]
    Inspector(web_protocol::WorldSlot),
}

pub(super) enum Inspection<'a> {
    #[cfg(feature = "embedded")]
    Dedicated(&'a str),
    #[cfg(feature = "embedded")]
    Objects {
        source: &'a str,
        receiver: Option<NonZeroU64>,
        arguments: &'a [CallArgument],
        data: &'a [u16],
        operation: Operation,
    },
    Immediate { source: &'a str, by_value: bool, world: World },
    #[cfg(feature = "embedded")]
    Await(&'a str),
    #[cfg(feature = "embedded")]
    Extension(web_protocol::WorldSlot, &'a str),
    #[cfg(feature = "embedded")]
    Poll(NonZeroU64),
}

enum Output {
    Empty,
    Undefined,
    Scalar(Value),
    #[cfg(feature = "embedded")]
    Reference(ObjectKind),
    Collection(Collection),
}

struct Collection {
    current: Value,
    parents: Vec<(Value, Vec<u16>)>,
    remaining: usize,
    nodes: usize,
}

impl Collection {
    fn append(&mut self, name: Vec<u16>, member: Value) -> bool {
        match &mut self.current {
            Value::Array(items) if name.is_empty() => items.push(member),
            Value::Object(fields) => fields.push((name, member)),
            _ => return false,
        }
        true
    }

    fn close(&mut self) -> bool {
        let Some((parent, name)) = self.parents.pop() else { return false; };
        let member = std::mem::replace(&mut self.current, parent);
        self.append(name, member)
    }
}

unsafe extern "C" fn receive(context: *mut c_void, key: *const u16, size: usize, field: &Field) -> bool {
    // SAFETY: inspect lends its local output exclusively for the synchronous callbacks.
    let output = unsafe { &mut *context.cast::<Output>() };
    let root = key.is_null();
    if root != matches!(output, Output::Empty) || size > MAX_VALUE_BYTES / 2 || field.length > MAX_STRING / 2 {
        return false;
    }
    if let Output::Collection(collection) = output {
        if field.kind == 13 { return size == 0 && field.length == 0 && collection.close(); }
        if collection.parents.len() + 1 >= MAX_VALUE_DEPTH || collection.nodes >= MAX_VALUE_NODES { return false; }
        let Some(bytes) = collection.remaining.checked_sub(2 * (size + field.length)) else { return false; };
        collection.remaining = bytes;
        collection.nodes += 1;
    }
    #[cfg(feature = "embedded")]
    if root && (7..=11).contains(&field.kind) {
        *output = Output::Reference(match field.kind {
            7 => ObjectKind::Object,
            8 => ObjectKind::Function,
            9 => ObjectKind::Array,
            10 => ObjectKind::Node,
            11 => ObjectKind::Promise,
            _ => return false,
        });
        return true;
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
        6 => Value::Object(Vec::new()),
        12 => Value::Array(Vec::new()),
        _ => return false,
    };
    let container = matches!(value, Value::Object(_) | Value::Array(_));
    match output {
        Output::Empty if container => {
            *output = Output::Collection(Collection {
                current: value, parents: Vec::new(), remaining: MAX_VALUE_BYTES, nodes: 1,
            });
        }
        Output::Empty => *output = Output::Scalar(value),
        Output::Collection(collection) => {
            // SAFETY: all non-root callbacks lend a key, including empty array and object keys.
            let name = unsafe { std::slice::from_raw_parts(key, size) }.to_vec();
            if !container { return collection.append(name, value); }
            let parent = std::mem::replace(&mut collection.current, value);
            collection.parents.push((parent, name));
        }
        _ => return false,
    }
    true
}

impl Host {
    #[cfg(feature = "embedded")]
    pub(super) fn create_world(&mut self, id: NonZeroU64, slot: web_protocol::WorldSlot) -> Result<Reply, Failure> {
        // SAFETY: the worker owns the live document. LibWeb checks the slot is unused.
        if !unsafe { lb_create_world(self.page, slot.get()) } { return Err(Failure::Unsupported); }
        Ok((FromPage::WorldCreated { id, slot }, None))
    }

    #[cfg(feature = "embedded")]
    pub(super) fn install_extension(&mut self, id: NonZeroU64, slot: web_protocol::WorldSlot, source: &str) -> Result<Reply, Failure> {
        let input = super::super::Span { data: source.as_ptr(), size: source.len() };
        // SAFETY: the worker owns the live document and lends the installer for this synchronous call.
        if !unsafe { lb_install_extension(self.page, slot.get(), input) } { return Err(Failure::Unsupported); }
        Ok((FromPage::WorldCreated { id, slot }, None))
    }

    #[cfg(feature = "embedded")]
    pub(super) fn release_object(&mut self, id: NonZeroU64, object: NonZeroU64) -> Result<Reply, Failure> {
        // SAFETY: the worker owns the live page and passes an opaque request number.
        if !unsafe { lb_release_object(self.page, object.get()) } { return Err(Failure::Unsupported); }
        Ok((FromPage::ObjectReleased { id }, None))
    }

    #[cfg(feature = "embedded")]
    pub(super) fn inspect_object(&mut self, request: &ToPage, bytes: &[u8]) -> Result<Reply, Failure> {
        let (declaration, receiver, arguments, operation) = match request {
            ToPage::Retain { bytes, .. } => (*bytes, None, &[][..], Operation::Retain),
            ToPage::CallFunction { declaration, receiver, arguments, mode, .. } => {
                let op = match mode {
                    CallMode::Handle => Operation::InvokeRetain,
                    CallMode::Value => Operation::InvokeValue,
                    CallMode::AwaitValue => Operation::InvokeAwait,
                };
                (*declaration, *receiver, arguments.as_slice(), op)
            }
            _ => return Err(Failure::Internal),
        };
        let (source, encoded) = bytes.split_at_checked(declaration as usize).ok_or(Failure::Internal)?;
        let source = Self::script_source(source)?;
        let data = Utf16::Script.decode(encoded).map_err(|_| Failure::Internal)?;
        self.inspect(request.id(), Inspection::Objects { source: &source, receiver, arguments, data: &data, operation })
    }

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
        let by_value;
        let status = match operation {
            #[cfg(feature = "embedded")]
            Inspection::Dedicated(source) => {
                by_value = true;
                // SAFETY: the worker owns its VM and lends source and sink for the synchronous call.
                unsafe { lb_inspect_dedicated(source.as_ptr(), source.len(), context, receive) }
            }
            Inspection::Immediate { source, by_value: copy, ref world } => {
                by_value = copy;
                // SAFETY: the document is live and the sink does not call back into the VM.
                unsafe {
                    match world {
                        World::Main => lb_inspect(page, source.as_ptr(), source.len(), context, receive),
                        #[cfg(feature = "embedded")]
                        World::Inspector(slot) => lb_inspect_world(page, slot.get(), source.as_ptr(), source.len(), context, receive),
                    }
                }
            }
            #[cfg(feature = "embedded")]
            Inspection::Extension(slot, source) => {
                by_value = true;
                // SAFETY: the page retains only the Promise root, keyed by the fresh request ID.
                unsafe { lb_inspect_extension(page, slot.get(), id.get(), source.as_ptr(), source.len(), context, receive) }
            }
            #[cfg(feature = "embedded")]
            Inspection::Await(source) => {
                by_value = true;
                // SAFETY: the active page retains only a Promise root after this call.
                unsafe { lb_await(page, id.get(), source.as_ptr(), source.len(), context, receive) }
            }
            #[cfg(feature = "embedded")]
            Inspection::Poll(evaluation) => {
                by_value = true;
                // SAFETY: the page is live. Poll borrows only the local result sink.
                unsafe { lb_poll_awaited(page, evaluation.get(), context, receive) }
            }
            #[cfg(feature = "embedded")]
            Inspection::Objects { source, receiver, arguments, mut data, operation } => {
                by_value = matches!(operation, Operation::InvokeValue | Operation::InvokeAwait);
                let mut values = Vec::with_capacity(arguments.len());
                for argument in arguments {
                    let (object, json) = match *argument {
                        CallArgument::Object(id) => (id.get(), &[][..]),
                        CallArgument::Undefined => (0, &[][..]),
                        CallArgument::Json { bytes } => {
                            let (value, rest) = data.split_at_checked(bytes as usize / 2).ok_or(Failure::Internal)?;
                            data = rest;
                            (0, value)
                        }
                    };
                    values.push(Argument { object, json: json.as_ptr(), length: json.len() });
                }
                if !data.is_empty() { return Err(Failure::Internal); }
                let request = Invocation {
                    operation,
                    receiver: receiver.map_or(0, NonZeroU64::get),
                    arguments: values.as_ptr(),
                    count: values.len(),
                };
                // SAFETY: the worker owns the active page. The source, argument records,
                // aligned JSON slices and result sink all outlive the synchronous call.
                unsafe { lb_inspect_object(page, id.get(), source.as_ptr(), source.len(), &request, context, receive) }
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
            #[cfg(feature = "embedded")]
            Output::Reference(kind) if !by_value && status == 0 => return Ok((FromPage::Retained { id, kind }, None)),
            Output::Undefined => Primitive::Undefined,
            Output::Scalar(Value::Null) => Primitive::Null,
            Output::Scalar(Value::Boolean(value)) => Primitive::Boolean(value),
            Output::Scalar(Value::Number(value)) => Primitive::Number(value.to_bits()),
            Output::Scalar(Value::String(text)) => {
                let bytes = Utf16::String.encode(&text).map_err(|_| Failure::Limit)?;
                let value = Primitive::String { bytes: bytes.len() as u32 };
                return reply(value, Some(bytes));
            }
            Output::Collection(collection) => {
                if !by_value || status == 5 || !collection.parents.is_empty() { return unsupported(); }
                let Ok(data) = encode_value(&collection.current) else { return unsupported(); };
                return Ok((FromPage::ByValue { id, bytes: data.len() as u32 }, Some(data)));
            }
            _ => return Err(Failure::Internal),
        };
        reply(value, None)
    }
}
