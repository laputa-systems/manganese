//! Synchronous completion values from a classic script in the page's main world.
use std::ffi::{c_int, c_void};
use std::num::NonZeroU64;
use web_protocol::{Failure, FromPage, InspectorValue as Value, MAX_STRING, MAX_VALUE_BYTES,
    MAX_VALUE_NODES, Primitive, ToPage, Utf16, ValueFailure, decode_value, encode_value};

use super::{Browser, Host, Reply, ResultOf};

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
    pub(super) fn inspect(&mut self, id: NonZeroU64, source: &str, by_value: bool) -> Result<Reply, Failure> {
        let mut output = Output::Empty;
        // SAFETY: the worker owns the live document. The callback cannot reenter
        // the VM. Its exclusive output and the borrowed source outlive the call.
        let status = unsafe {
            lb_inspect(self.page, source.as_ptr(), source.len(), std::ptr::from_mut(&mut output).cast(), receive)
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
            4 => return Err(Failure::Exception),
            _ => return Err(Failure::Internal),
        }
        let value = match output {
            Output::Undefined => Primitive::Undefined,
            Output::Scalar(Value::Null) => Primitive::Null,
            Output::Scalar(Value::Boolean(value)) => Primitive::Boolean(value),
            Output::Scalar(Value::Number(value)) => Primitive::Number(value.to_bits()),
            Output::Scalar(Value::String(text)) => {
                let bytes = Utf16::String.encode(&text).map_err(|_| Failure::Limit)?;
                let value = Primitive::String { bytes: bytes.len() as u32 };
                return Ok((FromPage::Evaluated { id, value }, Some(bytes)));
            }
            Output::Object { fields, .. } => {
                if !by_value { return unsupported(); }
                let Ok(data) = encode_value(&Value::Object(fields)) else { return unsupported(); };
                return Ok((FromPage::ByValue { id, bytes: data.len() as u32 }, Some(data)));
            }
            _ => return Err(Failure::Internal),
        };
        Ok((FromPage::Evaluated { id, value }, None))
    }
}

impl Browser {
    fn by_value(&mut self, script: &str) -> ResultOf<Reply> {
        let text = Utf16::Script.encode(&script.encode_utf16().collect::<Vec<_>>())?;
        let request = ToPage::EvaluateByValue { id: self.next_id, bytes: text.len().try_into()? };
        self.exchange(request, Some(&text))
    }

    pub(super) fn check_inspection(&mut self) -> ResultOf<()> {
        let response = self.by_value(r#"let n=0; ({b: true, i: ++n, "": null, "\ud800": "\udf00"})"#)?;
        let (FromPage::ByValue { .. }, Some(body)) = response else { return Err("no object".into()); };
        let expected = Value::Object(vec![
            (vec![b'b' as u16], Value::Boolean(true)), (vec![b'i' as u16], Value::Number(1.)),
            (vec![], Value::Null), (vec![0xd800], Value::String(vec![0xdf00])),
        ]);
        if decode_value(&body)? != expected { return Err("wrong object".into()); }
        for script in ["({x: true, get y() { n++; return 0 }})", "new Proxy({}, {ownKeys() {n++;return []}})"] {
            let reply = self.by_value(script)?;
            if !matches!(reply, (FromPage::ValueError { reason: ValueFailure::Unsupported, .. }, None)) {
                return Err("accepted non-data result".into());
            }
        }
        let (FromPage::Evaluated { value: Primitive::Number(bits), .. }, None) = self.by_value("n")?
            else { return Err("missing number".into()); };
        if bits != 1f64.to_bits() { return Err("inspection executed script".into()); }
        println!("ByValue: verified data properties, UTF-16 and single execution");
        Ok(())
    }
}
