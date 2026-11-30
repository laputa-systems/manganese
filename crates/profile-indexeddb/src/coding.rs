//! The primitive codecs and the LevelDB key layout of an IndexedDB backing store.
//!
//! Decoders read from a cursor over a byte slice and advance it past what they consumed. They
//! return `None` for malformed bytes.

use crate::key::KeyPath;

pub const LATEST_SCHEMA_VERSION: i64 = 5;
pub const MINIMUM_INDEX_ID: i64 = 30;

pub(crate) const KEY_NULL_TYPE: u8 = 0;
pub(crate) const KEY_STRING_TYPE: u8 = 1;
pub(crate) const KEY_DATE_TYPE: u8 = 2;
pub(crate) const KEY_NUMBER_TYPE: u8 = 3;
pub(crate) const KEY_ARRAY_TYPE: u8 = 4;
pub(crate) const KEY_MIN_TYPE: u8 = 5;
pub(crate) const KEY_BINARY_TYPE: u8 = 6;

pub(crate) const OBJECT_STORE_DATA_INDEX_ID: i64 = 1;
pub(crate) const EXISTS_ENTRY_INDEX_ID: i64 = 2;
pub(crate) const BLOB_ENTRY_INDEX_ID: i64 = 3;

pub(crate) const SCHEMA_VERSION_TYPE: u8 = 0;
pub(crate) const MAX_DATABASE_ID_TYPE: u8 = 1;
pub(crate) const DATA_VERSION_TYPE: u8 = 2;
pub(crate) const MAX_SIMPLE_GLOBAL_METADATA_TYPE: u8 = 7;
pub(crate) const SCOPES_PREFIX_TYPE: u8 = 50;
pub(crate) const DATABASE_FREE_LIST_TYPE: u8 = 100;
pub(crate) const DATABASE_NAME_TYPE: u8 = 201;

pub(crate) const MAX_SIMPLE_DATABASE_METADATA_TYPE: u8 = 6;
pub(crate) const OBJECT_STORE_METADATA_TYPE: u8 = 50;
pub(crate) const INDEX_METADATA_TYPE: u8 = 100;
pub(crate) const OBJECT_STORE_FREE_LIST_TYPE: u8 = 150;
pub(crate) const INDEX_FREE_LIST_TYPE: u8 = 151;
pub(crate) const OBJECT_STORE_NAMES_TYPE: u8 = 200;
pub(crate) const INDEX_NAMES_TYPE: u8 = 201;

const KEY_PATH_NULL_TYPE: u8 = 0;
const KEY_PATH_STRING_TYPE: u8 = 1;
const KEY_PATH_ARRAY_TYPE: u8 = 2;

const MAX_DATABASE_ID: i64 = i64::MAX;
const MAX_OBJECT_STORE_ID: i64 = i64::MAX;
const MAX_INDEX_ID: i64 = i32::MAX as i64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DatabaseMetadataType {
    OriginName = 0,
    DatabaseName = 1,
    UserStringVersion = 2,
    MaxObjectStoreId = 3,
    UserVersion = 4,
    BlobKeyGeneratorCurrentNumber = 5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ObjectStoreMetadataType {
    Name = 0,
    KeyPath = 1,
    AutoIncrement = 2,
    Evictable = 3,
    LastVersion = 4,
    MaxIndexId = 5,
    HasKeyPath = 6,
    KeyGeneratorCurrentNumber = 7,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum IndexMetadataType {
    Name = 0,
    Unique = 1,
    KeyPath = 2,
    MultiEntry = 3,
}

impl ObjectStoreMetadataType {
    pub(crate) const NAME_BYTE: u8 = ObjectStoreMetadataType::Name as u8;
}

impl IndexMetadataType {
    pub(crate) const NAME_BYTE: u8 = IndexMetadataType::Name as u8;
}

pub fn encode_bool(value: bool, into: &mut Vec<u8>) {
    into.push(u8::from(value));
}

pub fn encode_int(value: i64, into: &mut Vec<u8>) {
    let mut remaining = value as u64;
    loop {
        into.push(remaining as u8);
        remaining >>= 8;
        if remaining == 0 {
            break;
        }
    }
}

/// Appends `value` as a little-endian base-128 varint.
///
/// # Panics
///
/// Panics if `value` is negative, as Chromium's `EncodeVarInt` checks.
pub fn encode_var_int(value: i64, into: &mut Vec<u8>) {
    assert!(value >= 0, "IndexedDB varints encode non-negative values, not {value}");
    let mut remaining = value as u64;
    loop {
        let mut byte = (remaining & 0x7f) as u8;
        remaining >>= 7;
        if remaining != 0 {
            byte |= 0x80;
        }
        into.push(byte);
        if remaining == 0 {
            break;
        }
    }
}

pub fn encode_string(units: &[u16], into: &mut Vec<u8>) {
    for unit in units {
        into.extend_from_slice(&unit.to_be_bytes());
    }
}

pub fn encode_string_with_length(units: &[u16], into: &mut Vec<u8>) {
    encode_var_int(units.len() as i64, into);
    encode_string(units, into);
}

pub fn encode_binary(bytes: &[u8], into: &mut Vec<u8>) {
    encode_var_int(bytes.len() as i64, into);
    into.extend_from_slice(bytes);
}

pub fn encode_double(value: f64, into: &mut Vec<u8>) {
    into.extend_from_slice(&value.to_le_bytes());
}

pub fn decode_byte(slice: &mut &[u8]) -> Option<u8> {
    let (&byte, rest) = slice.split_first()?;
    *slice = rest;
    Some(byte)
}

pub fn decode_bool(slice: &mut &[u8]) -> Option<bool> {
    decode_byte(slice).map(|byte| byte != 0)
}

/// Decodes Chromium's variable-width little-endian `Int`, which takes every remaining byte.
pub fn decode_int(slice: &mut &[u8]) -> Option<i64> {
    if slice.is_empty() {
        return None;
    }
    let mut value: i64 = 0;
    for (index, byte) in slice.iter().enumerate() {
        let shift = index * 8;
        if shift < 64 {
            value |= i64::from(*byte) << shift;
        }
    }
    *slice = &slice[slice.len()..];
    Some(value)
}

pub fn decode_var_int(slice: &mut &[u8]) -> Option<i64> {
    let mut value: u64 = 0;
    let mut shift = 0u32;
    let mut position = 0;
    loop {
        let byte = *slice.get(position)?;
        if shift >= 64 || (shift != 0 && byte == 0) {
            return None;
        }
        let low = u64::from(byte & 0x7f);
        let shifted = low << shift;
        if shifted >> shift != low {
            return None;
        }
        value |= shifted;
        shift += 7;
        position += 1;
        if byte & 0x80 == 0 {
            break;
        }
    }
    *slice = &slice[position..];
    Some(value as i64)
}

/// Decodes UTF-16BE code units from every remaining byte.
pub fn decode_string(slice: &mut &[u8]) -> Option<Vec<u16>> {
    if slice.len() % 2 != 0 {
        return None;
    }
    let units = slice.as_chunks::<2>().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
    *slice = &slice[slice.len()..];
    Some(units)
}

pub fn decode_string_with_length(slice: &mut &[u8]) -> Option<Vec<u16>> {
    if slice.is_empty() {
        return None;
    }
    let length = decode_var_int(slice)?;
    let bytes = usize::try_from(length).ok()?.checked_mul(2)?;
    if slice.len() < bytes {
        return None;
    }
    let (mut encoded, rest) = slice.split_at(bytes);
    *slice = rest;
    decode_string(&mut encoded)
}

pub fn decode_binary(slice: &mut &[u8]) -> Option<Vec<u8>> {
    if slice.is_empty() {
        return None;
    }
    let length = usize::try_from(decode_var_int(slice)?).ok()?;
    if slice.len() < length {
        return None;
    }
    let (bytes, rest) = slice.split_at(length);
    *slice = rest;
    Some(bytes.to_vec())
}

pub fn decode_double(slice: &mut &[u8]) -> Option<f64> {
    let (bytes, rest) = slice.split_first_chunk::<8>()?;
    *slice = rest;
    Some(f64::from_le_bytes(*bytes))
}

pub(crate) fn decode_utf16(units: &[u16]) -> Option<String> {
    String::from_utf16(units).ok()
}

pub(crate) fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrefixKind {
    GlobalMetadata,
    DatabaseMetadata,
    ObjectStoreData,
    ExistsEntry,
    BlobEntry,
    IndexData,
}

/// The «database id, object store id, index id» prefix of every key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyPrefix {
    pub database_id: i64,
    pub object_store_id: i64,
    pub index_id: i64,
}

impl KeyPrefix {
    pub const GLOBAL: KeyPrefix = KeyPrefix { database_id: 0, object_store_id: 0, index_id: 0 };

    pub fn database(database_id: i64) -> KeyPrefix {
        assert!(is_valid_database_id(database_id), "invalid database id {database_id}");
        KeyPrefix { database_id, object_store_id: 0, index_id: 0 }
    }

    pub fn object_store(database_id: i64, object_store_id: i64, index_id: i64) -> KeyPrefix {
        assert!(
            is_valid_database_id(database_id) && is_valid_object_store_id(object_store_id) && index_id > 0,
            "invalid ids {database_id}, {object_store_id}, {index_id}"
        );
        KeyPrefix { database_id, object_store_id, index_id }
    }

    pub fn decode(slice: &mut &[u8]) -> Option<KeyPrefix> {
        let first = decode_byte(slice)?;
        let database_bytes = usize::from((first >> 5) & 0x7) + 1;
        let object_store_bytes = usize::from((first >> 2) & 0x7) + 1;
        let index_bytes = usize::from(first & 0x3) + 1;
        if database_bytes + object_store_bytes + index_bytes > slice.len() {
            return None;
        }
        let mut ids = [0i64; 3];
        for (id, width) in ids.iter_mut().zip([database_bytes, object_store_bytes, index_bytes]) {
            let (mut field, rest) = slice.split_at(width);
            *id = decode_int(&mut field)?;
            *slice = rest;
        }
        Some(KeyPrefix { database_id: ids[0], object_store_id: ids[1], index_id: ids[2] })
    }

    pub fn encode(&self) -> Vec<u8> {
        assert!(self.index_id <= MAX_INDEX_ID, "key prefix index id out of range: {self:?}");
        assert!(self.database_id >= 0 && self.object_store_id >= 0 && self.index_id >= 0, "negative key prefix id: {self:?}");
        let mut database = Vec::new();
        let mut object_store = Vec::new();
        let mut index = Vec::new();
        encode_int(self.database_id, &mut database);
        encode_int(self.object_store_id, &mut object_store);
        encode_int(self.index_id, &mut index);
        let first = ((database.len() - 1) << 5 | (object_store.len() - 1) << 2 | (index.len() - 1)) as u8;
        let mut encoded = vec![first];
        encoded.extend_from_slice(&database);
        encoded.extend_from_slice(&object_store);
        encoded.extend_from_slice(&index);
        encoded
    }

    pub(crate) fn can_be_valid(&self) -> bool {
        self.database_id >= 0 && self.object_store_id >= 0 && self.index_id >= 0
    }

    pub(crate) fn kind(&self) -> Option<PrefixKind> {
        if !self.can_be_valid() {
            return None;
        }
        if self.database_id == 0 {
            return Some(PrefixKind::GlobalMetadata);
        }
        if self.object_store_id == 0 {
            return Some(PrefixKind::DatabaseMetadata);
        }
        match self.index_id {
            OBJECT_STORE_DATA_INDEX_ID => Some(PrefixKind::ObjectStoreData),
            EXISTS_ENTRY_INDEX_ID => Some(PrefixKind::ExistsEntry),
            BLOB_ENTRY_INDEX_ID => Some(PrefixKind::BlobEntry),
            index_id if index_id >= MINIMUM_INDEX_ID => Some(PrefixKind::IndexData),
            _ => None,
        }
    }
}

pub fn is_valid_database_id(database_id: i64) -> bool {
    database_id > 0 && database_id < MAX_DATABASE_ID
}

pub fn is_valid_object_store_id(object_store_id: i64) -> bool {
    object_store_id > 0 && object_store_id < MAX_OBJECT_STORE_ID
}

pub fn is_valid_index_id(index_id: i64) -> bool {
    (MINIMUM_INDEX_ID..MAX_INDEX_ID).contains(&index_id)
}

fn global_metadata_key(type_byte: u8) -> Vec<u8> {
    let mut key = KeyPrefix::GLOBAL.encode();
    key.push(type_byte);
    key
}

pub fn schema_version_key() -> Vec<u8> {
    global_metadata_key(SCHEMA_VERSION_TYPE)
}

pub fn max_database_id_key() -> Vec<u8> {
    global_metadata_key(MAX_DATABASE_ID_TYPE)
}

pub fn data_version_key() -> Vec<u8> {
    global_metadata_key(DATA_VERSION_TYPE)
}

pub fn scopes_prefix() -> Vec<u8> {
    global_metadata_key(SCOPES_PREFIX_TYPE)
}

pub fn database_name_key(origin_identifier: &str, database_name: &str) -> Vec<u8> {
    let mut key = global_metadata_key(DATABASE_NAME_TYPE);
    encode_string_with_length(&utf16(origin_identifier), &mut key);
    encode_string_with_length(&utf16(database_name), &mut key);
    key
}

pub fn database_name_stop_key(origin_identifier: &str) -> Vec<u8> {
    database_name_key(&format!("{origin_identifier}\u{1}"), "")
}

pub fn database_metadata_key(database_id: i64, metadata: DatabaseMetadataType) -> Vec<u8> {
    let mut key = KeyPrefix::database(database_id).encode();
    key.push(metadata as u8);
    key
}

pub fn object_store_metadata_key(database_id: i64, object_store_id: i64, metadata_type: u8) -> Vec<u8> {
    let mut key = KeyPrefix::database(database_id).encode();
    key.push(OBJECT_STORE_METADATA_TYPE);
    encode_var_int(object_store_id, &mut key);
    key.push(metadata_type);
    key
}

pub fn index_metadata_key(database_id: i64, object_store_id: i64, index_id: i64, metadata_type: u8) -> Vec<u8> {
    let mut key = KeyPrefix::database(database_id).encode();
    key.push(INDEX_METADATA_TYPE);
    encode_var_int(object_store_id, &mut key);
    encode_var_int(index_id, &mut key);
    key.push(metadata_type);
    key
}

pub fn object_store_data_key(database_id: i64, object_store_id: i64, encoded_user_key: &[u8]) -> Vec<u8> {
    let mut key = KeyPrefix::object_store(database_id, object_store_id, OBJECT_STORE_DATA_INDEX_ID).encode();
    key.extend_from_slice(encoded_user_key);
    key
}

pub fn exists_entry_key(database_id: i64, object_store_id: i64, encoded_user_key: &[u8]) -> Vec<u8> {
    let mut key = KeyPrefix::object_store(database_id, object_store_id, EXISTS_ENTRY_INDEX_ID).encode();
    key.extend_from_slice(encoded_user_key);
    key
}

pub fn blob_entry_key(database_id: i64, object_store_id: i64, encoded_user_key: &[u8]) -> Vec<u8> {
    let mut key = KeyPrefix::object_store(database_id, object_store_id, BLOB_ENTRY_INDEX_ID).encode();
    key.extend_from_slice(encoded_user_key);
    key
}

pub fn index_data_key(
    database_id: i64,
    object_store_id: i64,
    index_id: i64,
    encoded_index_key: &[u8],
    encoded_primary_key: &[u8],
    sequence_number: i64,
) -> Vec<u8> {
    assert!(is_valid_index_id(index_id), "invalid index id {index_id}");
    let mut key = KeyPrefix::object_store(database_id, object_store_id, index_id).encode();
    key.extend_from_slice(encoded_index_key);
    encode_var_int(sequence_number, &mut key);
    key.extend_from_slice(encoded_primary_key);
    key
}

/// The encoded key that sorts before every other key in its range («Min»).
pub fn min_encoded_key() -> Vec<u8> {
    vec![KEY_MIN_TYPE]
}

/// The encoded key that sorts after every other key in its range («Null»).
pub fn max_encoded_key() -> Vec<u8> {
    vec![KEY_NULL_TYPE]
}

pub(crate) fn consume_encoded_key(slice: &mut &[u8]) -> Option<()> {
    match decode_byte(slice)? {
        KEY_NULL_TYPE | KEY_MIN_TYPE => Some(()),
        KEY_ARRAY_TYPE => {
            let length = decode_var_int(slice)?;
            if length < 0 {
                return None;
            }
            for _ in 0..length {
                consume_encoded_key(slice)?;
            }
            Some(())
        }
        KEY_BINARY_TYPE => {
            let length = usize::try_from(decode_var_int(slice)?).ok()?;
            *slice = slice.get(length..)?;
            Some(())
        }
        KEY_STRING_TYPE => {
            let length = usize::try_from(decode_var_int(slice)?).ok()?.checked_mul(2)?;
            *slice = slice.get(length..)?;
            Some(())
        }
        KEY_DATE_TYPE | KEY_NUMBER_TYPE => {
            *slice = slice.get(8..)?;
            Some(())
        }
        _ => None,
    }
}

/// Splits one encoded IndexedDB key from the front of `slice`.
pub fn extract_encoded_key<'a>(slice: &mut &'a [u8]) -> Option<&'a [u8]> {
    let start: &'a [u8] = slice;
    consume_encoded_key(slice)?;
    Some(&start[..start.len() - slice.len()])
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct IndexDataKey<'a> {
    pub prefix: KeyPrefix,
    pub encoded_user_key: &'a [u8],
    pub sequence_number: i64,
    pub encoded_primary_key: Option<&'a [u8]>,
}

pub(crate) fn decode_index_data_key<'a>(mut slice: &'a [u8]) -> Option<IndexDataKey<'a>> {
    let prefix = KeyPrefix::decode(&mut slice)?;
    if !(is_valid_database_id(prefix.database_id) && is_valid_object_store_id(prefix.object_store_id) && is_valid_index_id(prefix.index_id)) {
        return None;
    }
    let encoded_user_key = extract_encoded_key(&mut slice)?;
    if slice.is_empty() {
        return Some(IndexDataKey { prefix, encoded_user_key, sequence_number: -1, encoded_primary_key: None });
    }
    let sequence_number = decode_var_int(&mut slice)?;
    if slice.is_empty() {
        return Some(IndexDataKey { prefix, encoded_user_key, sequence_number, encoded_primary_key: None });
    }
    let encoded_primary_key = extract_encoded_key(&mut slice)?;
    Some(IndexDataKey { prefix, encoded_user_key, sequence_number, encoded_primary_key: Some(encoded_primary_key) })
}

/// Decodes an object store data, exists or blob entry key into its prefix and encoded user key.
pub(crate) fn decode_record_key(mut slice: &[u8], index_id: i64) -> Option<(KeyPrefix, &[u8])> {
    let prefix = KeyPrefix::decode(&mut slice)?;
    if !(is_valid_database_id(prefix.database_id) && is_valid_object_store_id(prefix.object_store_id)) || prefix.index_id != index_id {
        return None;
    }
    let encoded_user_key = extract_encoded_key(&mut slice)?;
    Some((prefix, encoded_user_key))
}

pub(crate) fn decode_database_name_key(mut slice: &[u8]) -> Option<(Vec<u16>, Vec<u16>)> {
    let prefix = KeyPrefix::decode(&mut slice)?;
    if prefix != KeyPrefix::GLOBAL || decode_byte(&mut slice)? != DATABASE_NAME_TYPE {
        return None;
    }
    let origin = decode_string_with_length(&mut slice)?;
    let name = decode_string_with_length(&mut slice)?;
    Some((origin, name))
}

pub(crate) fn decode_object_store_metadata_key(mut slice: &[u8]) -> Option<(i64, u8)> {
    let prefix = KeyPrefix::decode(&mut slice)?;
    if !is_valid_database_id(prefix.database_id) || prefix.object_store_id != 0 || prefix.index_id != 0 {
        return None;
    }
    if decode_byte(&mut slice)? != OBJECT_STORE_METADATA_TYPE {
        return None;
    }
    let object_store_id = decode_var_int(&mut slice)?;
    if object_store_id < 0 {
        return None;
    }
    let metadata_type = decode_byte(&mut slice)?;
    Some((object_store_id, metadata_type))
}

pub(crate) fn decode_index_metadata_key(mut slice: &[u8]) -> Option<(i64, i64, u8)> {
    let prefix = KeyPrefix::decode(&mut slice)?;
    if !is_valid_database_id(prefix.database_id) || prefix.object_store_id != 0 || prefix.index_id != 0 {
        return None;
    }
    if decode_byte(&mut slice)? != INDEX_METADATA_TYPE {
        return None;
    }
    let object_store_id = decode_var_int(&mut slice)?;
    let index_id = decode_var_int(&mut slice)?;
    if object_store_id < 0 || index_id < 0 {
        return None;
    }
    let metadata_type = decode_byte(&mut slice)?;
    Some((object_store_id, index_id, metadata_type))
}

pub fn encode_key_path(key_path: &KeyPath, into: &mut Vec<u8>) {
    into.extend_from_slice(&[0, 0]);
    match key_path {
        KeyPath::None => into.push(KEY_PATH_NULL_TYPE),
        KeyPath::String(path) => {
            into.push(KEY_PATH_STRING_TYPE);
            encode_string_with_length(&utf16(path), into);
        }
        KeyPath::Array(paths) => {
            into.push(KEY_PATH_ARRAY_TYPE);
            encode_var_int(paths.len() as i64, into);
            for path in paths {
                encode_string_with_length(&utf16(path), into);
            }
        }
    }
}

/// Decodes a key path, including the legacy untyped form that is a bare string.
pub fn decode_key_path(slice: &mut &[u8]) -> Option<KeyPath> {
    if slice.len() < 3 || slice[0] != 0 || slice[1] != 0 {
        return decode_utf16(&decode_string(slice)?).map(KeyPath::String);
    }
    let kind = slice[2];
    *slice = &slice[3..];
    match kind {
        KEY_PATH_NULL_TYPE => slice.is_empty().then_some(KeyPath::None),
        KEY_PATH_STRING_TYPE => {
            let path = decode_string_with_length(slice)?;
            if !slice.is_empty() {
                return None;
            }
            decode_utf16(&path).map(KeyPath::String)
        }
        KEY_PATH_ARRAY_TYPE => {
            let count = decode_var_int(slice)?;
            if count < 0 {
                return None;
            }
            let mut paths = Vec::new();
            for _ in 0..count {
                paths.push(decode_utf16(&decode_string_with_length(slice)?)?);
            }
            slice.is_empty().then_some(KeyPath::Array(paths))
        }
        _ => None,
    }
}
