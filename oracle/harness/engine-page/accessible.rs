//! Convert LibWeb's computed tree to bounded rows without exporting renderer IDs.
use std::collections::BTreeMap;
use std::ffi::{c_int, c_void};
use std::num::NonZeroU64;

use web_protocol::{Failure, FromPage, InspectorValue as Value, MAX_VALUE_BYTES, MAX_VALUE_NODES, encode_value};

use super::{Host, Reply, Span, Tree};

#[repr(C)]
struct Record {
    id: i64,
    parent: i64,
    role: Span,
    name: Span,
    description: Span,
}

type Visit = unsafe extern "C" fn(*mut c_void, &Record) -> bool;

unsafe extern "C" {
    unsafe fn lb_accessibility(page: *mut c_void, context: *mut c_void, visit: Visit) -> c_int;
}

struct Snapshot<'a> {
    tree: &'a Tree,
    positions: BTreeMap<i64, usize>,
    rows: Vec<Value>,
    remaining: usize,
}

unsafe extern "C" fn visit(context: *mut c_void, record: &Record) -> bool {
    // SAFETY: lb_accessibility lends the context exclusively for this callback.
    let snapshot = unsafe { &mut *context.cast::<Snapshot<'_>>() };
    let index = snapshot.rows.len();
    if index >= (MAX_VALUE_NODES - 1) / 6 { return false; }
    let parent = if index == 0 && record.parent == -1 {
        Value::Null
    } else if let Some(position) = snapshot.positions.get(&record.parent) {
        Value::Number(*position as f64)
    } else {
        return false;
    };
    if snapshot.positions.insert(record.id, index).is_some() { return false; }
    let key = snapshot.tree.keys.get(&record.id).map_or(Value::Null, |key| Value::Number(key.get() as f64));
    let mut row = vec![parent, key];
    for field in [&record.role, &record.name, &record.description] {
        if field.size > snapshot.remaining { return false; }
        snapshot.remaining -= field.size;
        let bytes = if field.size == 0 {
            &[][..]
        } else {
            if field.data.is_null() { return false; }
            // SAFETY: the probe keeps each nonempty field live until this callback returns.
            unsafe { std::slice::from_raw_parts(field.data, field.size) }
        };
        let Ok(text) = std::str::from_utf8(bytes) else { return false; };
        row.push(Value::String(text.encode_utf16().collect()));
    }
    snapshot.rows.push(Value::Array(row));
    true
}

impl Host {
    pub(in super::super) fn accessibility(&mut self, id: NonZeroU64) -> Result<Reply, Failure> {
        let mut snapshot = Snapshot {
            tree: &self.tree, positions: BTreeMap::new(), rows: Vec::new(), remaining: MAX_VALUE_BYTES,
        };
        let context = std::ptr::from_mut(&mut snapshot).cast();
        // SAFETY: the page and stack context outlive this synchronous visit on the page thread.
        super::super::check(unsafe { lb_accessibility(self.page, context, visit) }, 0, 0)?;
        if snapshot.rows.is_empty() { return Err(Failure::Internal); }
        let data = encode_value(&Value::Array(snapshot.rows)).map_err(|_| Failure::Limit)?;
        Ok((FromPage::ByValue { id, bytes: data.len() as u32 }, Some(data)))
    }
}
