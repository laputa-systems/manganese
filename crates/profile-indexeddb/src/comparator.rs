use std::cmp::Ordering;

use leveldb::engine::Cmp;

use crate::coding;
use crate::coding::{KeyPrefix, PrefixKind};

/// The `idb_cmp1` LevelDB comparator. Like Chromium's, it orders keys by their decoded meaning,
/// treats two keys that cannot both be decoded as equal, and never shortens index separators.
#[derive(Clone, Copy, Debug, Default)]
pub struct IdbComparator;

pub const COMPARATOR_NAME: &str = "idb_cmp1";

impl Cmp for IdbComparator {
    fn cmp(&self, a: &[u8], b: &[u8]) -> Ordering {
        compare_keys(a, b)
    }

    fn find_shortest_sep(&self, from: &[u8], _to: &[u8]) -> Vec<u8> {
        from.to_vec()
    }

    fn find_short_succ(&self, key: &[u8]) -> Vec<u8> {
        key.to_vec()
    }

    fn id(&self) -> &'static str {
        COMPARATOR_NAME
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    WholeKey,
    IndexKeyOnly,
}

pub fn compare_keys(a: &[u8], b: &[u8]) -> Ordering {
    compare(a, b, Scope::WholeKey).unwrap_or(Ordering::Equal)
}

pub fn compare_index_keys(a: &[u8], b: &[u8]) -> Ordering {
    compare(a, b, Scope::IndexKeyOnly).unwrap_or(Ordering::Equal)
}

fn sign(difference: i64) -> Ordering {
    difference.cmp(&0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
enum KeyType {
    Invalid = 0,
    Array = 1,
    Binary = 2,
    String = 3,
    Date = 4,
    Number = 5,
    Min = 7,
}

fn key_type(type_byte: u8) -> Option<KeyType> {
    match type_byte {
        coding::KEY_NULL_TYPE => Some(KeyType::Invalid),
        coding::KEY_ARRAY_TYPE => Some(KeyType::Array),
        coding::KEY_BINARY_TYPE => Some(KeyType::Binary),
        coding::KEY_STRING_TYPE => Some(KeyType::String),
        coding::KEY_DATE_TYPE => Some(KeyType::Date),
        coding::KEY_NUMBER_TYPE => Some(KeyType::Number),
        coding::KEY_MIN_TYPE => Some(KeyType::Min),
        _ => None,
    }
}

fn compare_length_prefixed(a: &mut &[u8], b: &mut &[u8], unit: usize) -> Option<Ordering> {
    let length_a = coding::decode_var_int(a)?;
    let length_b = coding::decode_var_int(b)?;
    let size_a = usize::try_from(length_a).ok()?.checked_mul(unit)?;
    let size_b = usize::try_from(length_b).ok()?.checked_mul(unit)?;
    if a.len() < size_a || b.len() < size_b {
        return None;
    }
    let (bytes_a, rest_a) = a.split_at(size_a);
    let (bytes_b, rest_b) = b.split_at(size_b);
    *a = rest_a;
    *b = rest_b;
    Some(bytes_a.cmp(bytes_b))
}

/// Compares two encoded keys at the front of each slice and advances both past them. `None`
/// means the bytes could not be compared, which Chromium reports as not `ok`.
pub fn compare_encoded_keys(a: &mut &[u8], b: &mut &[u8]) -> Option<Ordering> {
    let type_a = coding::decode_byte(a)?;
    let type_b = coding::decode_byte(b)?;
    let (kind_a, kind_b) = (key_type(type_a)?, key_type(type_b)?);
    let by_type = sign(kind_b as i64 - kind_a as i64);
    if by_type != Ordering::Equal {
        return Some(by_type);
    }
    match type_a {
        coding::KEY_NULL_TYPE | coding::KEY_MIN_TYPE => Some(Ordering::Equal),
        coding::KEY_ARRAY_TYPE => {
            let length_a = coding::decode_var_int(a)?;
            let length_b = coding::decode_var_int(b)?;
            if length_a < 0 || length_b < 0 {
                return None;
            }
            for _ in 0..length_a.min(length_b) {
                let ordering = compare_encoded_keys(a, b)?;
                if ordering != Ordering::Equal {
                    return Some(ordering);
                }
            }
            Some(sign(i64::from(length_a.wrapping_sub(length_b) as i32)))
        }
        coding::KEY_BINARY_TYPE => compare_length_prefixed(a, b, 1),
        coding::KEY_STRING_TYPE => compare_length_prefixed(a, b, 2),
        coding::KEY_DATE_TYPE | coding::KEY_NUMBER_TYPE => {
            let d = coding::decode_double(a)?;
            let e = coding::decode_double(b)?;
            Some(d.partial_cmp(&e).unwrap_or(Ordering::Equal))
        }
        _ => None,
    }
}

fn compare_index_data_suffix(a: &mut &[u8], b: &mut &[u8], scope: Scope) -> Option<Ordering> {
    let ordering = compare_encoded_keys(a, b)?;
    if ordering != Ordering::Equal || scope == Scope::IndexKeyOnly {
        return Some(ordering);
    }
    let mut sequence_a = -1;
    let mut sequence_b = -1;
    if !a.is_empty() {
        match coding::decode_var_int(a) {
            Some(sequence) => sequence_a = sequence,
            None => return Some(Ordering::Equal),
        }
    }
    if !b.is_empty() {
        match coding::decode_var_int(b) {
            Some(sequence) => sequence_b = sequence,
            None => return Some(Ordering::Equal),
        }
    }
    if a.is_empty() || b.is_empty() {
        return Some(a.len().cmp(&b.len()));
    }
    let ordering = compare_encoded_keys(a, b)?;
    if ordering != Ordering::Equal {
        return Some(ordering);
    }
    Some(sequence_a.cmp(&sequence_b))
}

fn decode_global_with_type(mut key: &[u8], expected_type: u8) -> Option<&[u8]> {
    let prefix = KeyPrefix::decode(&mut key)?;
    if prefix != KeyPrefix::GLOBAL || coding::decode_byte(&mut key)? != expected_type {
        return None;
    }
    Some(key)
}

fn decode_database_with_type(mut key: &[u8], expected_type: u8) -> Option<&[u8]> {
    let prefix = KeyPrefix::decode(&mut key)?;
    if !coding::is_valid_database_id(prefix.database_id) || prefix.object_store_id != 0 || prefix.index_id != 0 {
        return None;
    }
    if coding::decode_byte(&mut key)? != expected_type {
        return None;
    }
    Some(key)
}

fn non_negative_var_int(slice: &mut &[u8]) -> Option<i64> {
    coding::decode_var_int(slice).filter(|value| *value >= 0)
}

fn compare_global_metadata(a: &[u8], b: &[u8], type_byte: u8) -> Option<Ordering> {
    match type_byte {
        coding::DATABASE_FREE_LIST_TYPE => {
            let id_a = non_negative_var_int(&mut decode_global_with_type(a, type_byte)?)?;
            let id_b = non_negative_var_int(&mut decode_global_with_type(b, type_byte)?)?;
            Some(id_a.cmp(&id_b))
        }
        coding::DATABASE_NAME_TYPE => {
            let (origin_a, name_a) = coding::decode_database_name_key(a)?;
            let (origin_b, name_b) = coding::decode_database_name_key(b)?;
            Some(origin_a.cmp(&origin_b).then_with(|| name_a.cmp(&name_b)))
        }
        _ => None,
    }
}

fn compare_database_metadata(a: &[u8], b: &[u8], type_byte: u8) -> Option<Ordering> {
    match type_byte {
        coding::OBJECT_STORE_METADATA_TYPE => {
            let (store_a, type_a) = coding::decode_object_store_metadata_key(a)?;
            let (store_b, type_b) = coding::decode_object_store_metadata_key(b)?;
            Some(store_a.cmp(&store_b).then(type_a.cmp(&type_b)))
        }
        coding::INDEX_METADATA_TYPE => {
            let (store_a, index_a, type_a) = coding::decode_index_metadata_key(a)?;
            let (store_b, index_b, type_b) = coding::decode_index_metadata_key(b)?;
            Some(store_a.cmp(&store_b).then(index_a.cmp(&index_b)).then(type_a.cmp(&type_b)))
        }
        coding::OBJECT_STORE_FREE_LIST_TYPE => {
            let store_a = non_negative_var_int(&mut decode_database_with_type(a, type_byte)?)?;
            let store_b = non_negative_var_int(&mut decode_database_with_type(b, type_byte)?)?;
            Some(store_a.cmp(&store_b))
        }
        coding::INDEX_FREE_LIST_TYPE => {
            let mut rest_a = decode_database_with_type(a, type_byte)?;
            let mut rest_b = decode_database_with_type(b, type_byte)?;
            let store_a = non_negative_var_int(&mut rest_a)?;
            let index_a = non_negative_var_int(&mut rest_a)?;
            let store_b = non_negative_var_int(&mut rest_b)?;
            let index_b = non_negative_var_int(&mut rest_b)?;
            Some(store_a.cmp(&store_b).then(index_a.cmp(&index_b)))
        }
        coding::OBJECT_STORE_NAMES_TYPE => {
            let name_a = coding::decode_string_with_length(&mut decode_database_with_type(a, type_byte)?)?;
            let name_b = coding::decode_string_with_length(&mut decode_database_with_type(b, type_byte)?)?;
            Some(name_a.cmp(&name_b))
        }
        coding::INDEX_NAMES_TYPE => {
            let mut rest_a = decode_database_with_type(a, type_byte)?;
            let mut rest_b = decode_database_with_type(b, type_byte)?;
            let store_a = non_negative_var_int(&mut rest_a)?;
            let name_a = coding::decode_string_with_length(&mut rest_a)?;
            let store_b = non_negative_var_int(&mut rest_b)?;
            let name_b = coding::decode_string_with_length(&mut rest_b)?;
            Some(store_a.cmp(&store_b).then_with(|| name_a.cmp(&name_b)))
        }
        _ => None,
    }
}

fn compare(a: &[u8], b: &[u8], scope: Scope) -> Option<Ordering> {
    let mut slice_a = a;
    let mut slice_b = b;
    let prefix_a = KeyPrefix::decode(&mut slice_a);
    let prefix_b = KeyPrefix::decode(&mut slice_b);
    let (prefix_a, prefix_b) = (prefix_a?, prefix_b?);
    if !prefix_a.can_be_valid() || !prefix_b.can_be_valid() {
        return None;
    }
    let by_prefix = prefix_a
        .database_id
        .cmp(&prefix_b.database_id)
        .then(prefix_a.object_store_id.cmp(&prefix_b.object_store_id))
        .then(prefix_a.index_id.cmp(&prefix_b.index_id));
    if by_prefix != Ordering::Equal {
        return Some(by_prefix);
    }
    let kind = prefix_a.kind()?;
    if slice_a.is_empty() || slice_b.is_empty() {
        return None;
    }
    match kind {
        PrefixKind::GlobalMetadata | PrefixKind::DatabaseMetadata => {
            let type_a = coding::decode_byte(&mut slice_a)?;
            let type_b = coding::decode_byte(&mut slice_b)?;
            let by_type = type_a.cmp(&type_b);
            if by_type != Ordering::Equal {
                return Some(by_type);
            }
            if kind == PrefixKind::GlobalMetadata {
                if type_a < coding::MAX_SIMPLE_GLOBAL_METADATA_TYPE {
                    return Some(Ordering::Equal);
                }
                if type_a == coding::SCOPES_PREFIX_TYPE {
                    return Some(slice_a.cmp(slice_b));
                }
                compare_global_metadata(a, b, type_a)
            } else {
                if type_a < coding::MAX_SIMPLE_DATABASE_METADATA_TYPE {
                    return Some(Ordering::Equal);
                }
                compare_database_metadata(a, b, type_a)
            }
        }
        PrefixKind::ObjectStoreData | PrefixKind::ExistsEntry | PrefixKind::BlobEntry => compare_encoded_keys(&mut slice_a, &mut slice_b),
        PrefixKind::IndexData => compare_index_data_suffix(&mut slice_a, &mut slice_b, scope),
    }
}
