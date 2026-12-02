use crate::coding;

pub(crate) const SUPPORTED_VERSION: i64 = 1;
const GLOBAL_METADATA: u8 = 0x00;
const SCOPE_METADATA: u8 = 0x01;
const METADATA_VERSION_FIELD: u64 = 1;
const SCOPE_LOCKS_FIELD: u64 = 1;

pub(crate) fn metadata_key() -> Vec<u8> {
    let mut key = coding::scopes_prefix();
    key.push(GLOBAL_METADATA);
    key
}

pub(crate) fn scope_metadata_prefix() -> Vec<u8> {
    let mut key = coding::scopes_prefix();
    key.push(SCOPE_METADATA);
    key
}

pub(crate) fn encode_metadata(version: i64) -> Vec<u8> {
    let mut encoded = vec![(METADATA_VERSION_FIELD << 3) as u8];
    coding::encode_var_int(version, &mut encoded);
    encoded
}

enum Field {
    Varint(u64),
    LengthDelimited(Vec<u8>),
    Fixed,
}

fn proto_varint(slice: &mut &[u8]) -> Option<u64> {
    let mut value: u64 = 0;
    for shift in (0..64).step_by(7) {
        let byte = coding::decode_byte(slice)?;
        if shift == 63 && byte > 1 { return None; }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn proto_fields(mut message: &[u8]) -> Option<Vec<(u64, Field)>> {
    let mut fields = Vec::new();
    while !message.is_empty() {
        let tag = proto_varint(&mut message)?;
        let field = match tag & 7 {
            0 => Field::Varint(proto_varint(&mut message)?),
            1 => {
                message = message.get(8..)?;
                Field::Fixed
            }
            2 => {
                let length = usize::try_from(proto_varint(&mut message)?).ok()?;
                let value = message.get(..length)?.to_vec();
                message = message.get(length..)?;
                Field::LengthDelimited(value)
            }
            5 => {
                message = message.get(4..)?;
                Field::Fixed
            }
            _ => return None,
        };
        fields.push((tag >> 3, field));
    }
    Some(fields)
}

/// The version a `LevelDBScopesMetadata` message records; proto3 omits a zero version.
pub(crate) fn decode_metadata_version(message: &[u8]) -> Option<i64> {
    let mut version = 0;
    for (number, field) in proto_fields(message)? {
        if number == METADATA_VERSION_FIELD {
            let Field::Varint(value) = field else { return None };
            version = value as i64;
        } else {
            return None;
        }
    }
    Some(version)
}

/// Whether a `LevelDBScopesScopeMetadata` message still holds locks, which marks a scope that
/// has not committed and must be reverted from its undo log.
pub(crate) fn scope_holds_locks(message: &[u8]) -> Option<bool> {
    let mut holds_locks = false;
    let mut ignored = false;
    for (number, field) in proto_fields(message)? {
        match (number, field) {
            (SCOPE_LOCKS_FIELD, Field::LengthDelimited(lock)) => {
                let mut has_key = false;
                for (number, field) in proto_fields(&lock)? {
                    match (number, field) {
                        (1, Field::Varint(_)) => (),
                        (2, Field::LengthDelimited(key)) if !has_key => {
                            has_key = true;
                            let fields = bytes_fields(&key)?;
                            if fields.len() != 1 || fields[0].0 != 1 || fields[0].1.is_empty() { return None; }
                        }
                        _ => return None,
                    }
                }
                if !has_key { return None; }
                holds_locks = true;
            }
            (2, Field::Varint(value)) if !ignored && value <= 1 => ignored = true,
            _ => return None,
        }
    }
    Some(holds_locks)
}

pub(crate) fn decode_scope_number(key: &[u8]) -> Option<i64> {
    let mut rest = key.strip_prefix(scope_metadata_prefix().as_slice())?;
    let scope = coding::decode_var_int(&mut rest)?;
    if scope < 0 || !rest.is_empty() { return None; }
    let mut canonical = Vec::new();
    coding::encode_var_int(scope, &mut canonical);
    (canonical == key[scope_metadata_prefix().len()..]).then_some(scope)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UndoTask {
    Put(Vec<u8>, Vec<u8>),
    Delete(Vec<u8>),
    DeleteRange(Vec<u8>, Vec<u8>),
}

pub(crate) fn tasks_prefix(scope: i64) -> Vec<u8> {
    let mut key = coding::scopes_prefix();
    key.push(2);
    coding::encode_var_int(scope, &mut key);
    key
}

pub(crate) fn undo_prefix(scope: i64) -> Vec<u8> {
    let mut key = tasks_prefix(scope);
    key.push(0);
    key
}

pub(crate) fn valid_task_key(key: &[u8], prefix: &[u8]) -> bool {
    key.strip_prefix(prefix).is_some_and(|suffix| suffix.len() == 8 && suffix[0] < 0x80)
}

fn bytes_fields(mut message: &[u8]) -> Option<Vec<(u64, Vec<u8>)>> {
    let mut fields = Vec::new();
    while !message.is_empty() {
        let tag = proto_varint(&mut message)?;
        if tag & 7 != 2 || tag >> 3 == 0 {
            return None;
        }
        let len = usize::try_from(proto_varint(&mut message)?).ok()?;
        let value = message.get(..len)?.to_vec();
        message = message.get(len..)?;
        fields.push((tag >> 3, value));
    }
    Some(fields)
}

pub(crate) fn decode_undo(message: &[u8]) -> Option<UndoTask> {
    let fields = bytes_fields(message)?;
    let [(operation, body)] = fields.as_slice() else { return None };
    let fields = bytes_fields(body)?;
    let mut first = None;
    let mut second = None;
    for (field, value) in fields {
        match field {
            1 if first.is_none() => first = Some(value),
            2 if second.is_none() => second = Some(value),
            _ => return None,
        }
    }
    let has_second = second.is_some();
    let first = first.unwrap_or_default();
    let second = second.unwrap_or_default();
    if first.is_empty() || first.starts_with(&coding::scopes_prefix()) {
        return None;
    }
    match operation {
        1 => Some(UndoTask::Put(first, second)),
        2 if !has_second => Some(UndoTask::Delete(first)),
        3 if !second.is_empty() && !second.starts_with(&coding::scopes_prefix()) => Some(UndoTask::DeleteRange(first, second)),
        _ => None,
    }
}
