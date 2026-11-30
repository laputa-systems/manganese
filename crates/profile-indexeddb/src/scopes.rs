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
    LengthDelimited,
    Fixed,
}

fn proto_varint(slice: &mut &[u8]) -> Option<u64> {
    let mut value: u64 = 0;
    for shift in (0..64).step_by(7) {
        let byte = coding::decode_byte(slice)?;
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
                message = message.get(length..)?;
                Field::LengthDelimited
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
        }
    }
    Some(version)
}

/// Whether a `LevelDBScopesScopeMetadata` message still holds locks, which marks a scope that
/// has not committed and must be reverted from its undo log.
pub(crate) fn scope_holds_locks(message: &[u8]) -> Option<bool> {
    let fields = proto_fields(message)?;
    Some(fields.iter().any(|(number, field)| *number == SCOPE_LOCKS_FIELD && matches!(field, Field::LengthDelimited)))
}

pub(crate) fn decode_scope_number(key: &[u8]) -> Option<i64> {
    let mut rest = key.strip_prefix(scope_metadata_prefix().as_slice())?;
    coding::decode_var_int(&mut rest)
}
