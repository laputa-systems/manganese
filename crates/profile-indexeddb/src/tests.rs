use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};

use leveldb::engine::{Cmp, LdbIterator, ReadOptions, WriteBatch};
use leveldb::{ChromiumOptions, Comparator};

use crate::coding;
use crate::coding::{DatabaseMetadataType, ObjectStoreMetadataType};
use crate::{
    BackingStore, COMPARATOR_NAME, ConstraintError, DataError, DataFormatVersion, IdbComparator, IndexEntry, Key, KeyPath, StoreError, Value,
    ValueError, compare_encoded_keys, compare_keys, leveldb_options,
};

const ORIGIN: &str = "https_profile.test_0@1";

fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|index| u8::from_str_radix(&text[index..index + 2], 16).expect("hex digits")).collect()
}

fn scratch(name: &str) -> PathBuf {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp/profile-indexeddb-tests").join(format!("{name}-{}", std::process::id()));
    if directory.exists() {
        fs::remove_dir_all(&directory).expect("a stale scratch directory is removable");
    }
    fs::create_dir_all(directory.parent().expect("a parent")).expect("a scratch root");
    directory
}

const HYDROGEN_RECORD_BITS: &str = "ff15fe000000000000000000000000ff10220f687964726f67656e2d7265636f7264";

fn hydrogen_entries() -> Vec<(Vec<u8>, Vec<u8>)> {
    let database_name_key = "00000000c91600680074007400700073005f00700072006f00660069006c0065002e0074006500730074005f0030004000310700680061006e0064006f00660066";
    [
        ("000000003200", "0801"),
        ("0000000000", "05"),
        ("0000000002", "1500000010"),
        ("0000000001", "01"),
        (database_name_key, "01"),
        ("0001000004", "01"),
        ("0001000005", "02"),
        ("0001000003", "01"),
        ("00010000320100", "007200650063006f007200640073"),
        ("00010000320101", "000000"),
        ("00010000320102", "00"),
        ("00010000320103", "00"),
        ("00010000320104", "02"),
        ("00010000320105", "1e"),
        ("00010000320106", "00"),
        ("00010000320107", "01"),
        ("00010000c807007200650063006f007200640073", "01"),
        ("00010101010200690064", &format!("02{HYDROGEN_RECORD_BITS}")),
        ("00010102010200690064", "02"),
    ]
    .iter()
    .map(|(key, value)| (hex(key), hex(value)))
    .collect()
}

fn creating_options() -> ChromiumOptions {
    ChromiumOptions { create_if_missing: true, ..leveldb_options() }
}

fn write_entries(path: &Path, entries: &[(Vec<u8>, Vec<u8>)]) {
    let mut db = leveldb::open_db(path, &creating_options()).expect("a fresh IndexedDB LevelDB");
    let mut batch = WriteBatch::default();
    for (key, value) in entries {
        batch.put(key, value);
    }
    db.write(batch, true).expect("the fixture is written");
    db.close().expect("the fixture closes");
}

fn hydrogen_store(name: &str) -> PathBuf {
    let path = scratch(name);
    write_entries(&path, &hydrogen_entries());
    path
}

fn string_key(text: &str) -> Key {
    Key::String(text.to_string())
}

fn text(value: &str) -> Value {
    Value::String(value.to_string())
}

#[test]
fn the_comparator_carries_the_name_chromium_records_in_the_manifest() {
    assert_eq!(IdbComparator.id(), "idb_cmp1");
    assert_eq!(COMPARATOR_NAME, "idb_cmp1");
    assert_eq!(IdbComparator.find_shortest_sep(b"\x00\x01\x01\x01\x03", b"\x00\x01\x01\x01\x04"), b"\x00\x01\x01\x01\x03");
    assert_eq!(IdbComparator.find_short_succ(b"\x00\x01\x01\x01\x03"), b"\x00\x01\x01\x01\x03");
}

fn free_list_key(database_id: i64) -> Vec<u8> {
    let mut key = coding::KeyPrefix::GLOBAL.encode();
    key.push(100);
    coding::encode_var_int(database_id, &mut key);
    key
}

fn database_key(database_id: i64, type_byte: u8, fields: &[i64], name: Option<&str>) -> Vec<u8> {
    let mut key = coding::KeyPrefix::database(database_id).encode();
    key.push(type_byte);
    for field in fields {
        coding::encode_var_int(*field, &mut key);
    }
    if let Some(name) = name {
        coding::encode_string_with_length(&name.encode_utf16().collect::<Vec<u16>>(), &mut key);
    }
    key
}

#[test]
fn keys_sort_in_chromium_comparison_test_order() {
    let min = coding::min_encoded_key();
    let max = coding::max_encoded_key();
    let store = |kind: ObjectStoreMetadataType| coding::object_store_metadata_key(1, 1, kind as u8);
    let keys: Vec<Vec<u8>> = vec![
        coding::schema_version_key(),
        coding::max_database_id_key(),
        free_list_key(0),
        free_list_key(i64::MAX),
        coding::database_name_key("", ""),
        coding::database_name_key("", "a"),
        coding::database_name_key("a", "a"),
        coding::database_metadata_key(1, DatabaseMetadataType::OriginName),
        coding::database_metadata_key(1, DatabaseMetadataType::DatabaseName),
        coding::database_metadata_key(1, DatabaseMetadataType::UserStringVersion),
        coding::database_metadata_key(1, DatabaseMetadataType::MaxObjectStoreId),
        coding::database_metadata_key(1, DatabaseMetadataType::UserVersion),
        store(ObjectStoreMetadataType::Name),
        store(ObjectStoreMetadataType::KeyPath),
        store(ObjectStoreMetadataType::AutoIncrement),
        store(ObjectStoreMetadataType::Evictable),
        store(ObjectStoreMetadataType::LastVersion),
        store(ObjectStoreMetadataType::MaxIndexId),
        store(ObjectStoreMetadataType::HasKeyPath),
        store(ObjectStoreMetadataType::KeyGeneratorCurrentNumber),
        coding::object_store_metadata_key(1, 1, 255),
        coding::object_store_metadata_key(1, 2, 255),
        coding::object_store_metadata_key(1, i64::MAX, 255),
        coding::index_metadata_key(1, 1, 30, 0),
        coding::index_metadata_key(1, 1, 30, 1),
        coding::index_metadata_key(1, 1, 30, 2),
        coding::index_metadata_key(1, 1, 30, 3),
        coding::index_metadata_key(1, 1, 31, 0),
        coding::index_metadata_key(1, 1, 31, 1),
        coding::index_metadata_key(1, 1, 31, 255),
        coding::index_metadata_key(1, 1, 32, 255),
        coding::index_metadata_key(1, 1, i64::MAX, 255),
        coding::index_metadata_key(1, 2, i64::MAX, 255),
        database_key(1, 150, &[1], None),
        database_key(1, 150, &[i64::MAX], None),
        database_key(1, 151, &[1, 30], None),
        database_key(1, 151, &[1, i64::MAX], None),
        database_key(1, 151, &[2, 30], None),
        database_key(1, 151, &[2, i64::MAX], None),
        database_key(1, 200, &[], Some("")),
        database_key(1, 200, &[], Some("a")),
        database_key(1, 201, &[1], Some("")),
        database_key(1, 201, &[1], Some("a")),
        database_key(1, 201, &[2], Some("a")),
        coding::object_store_data_key(1, 1, &min),
        coding::object_store_data_key(1, 1, &max),
        coding::exists_entry_key(1, 1, &min),
        coding::exists_entry_key(1, 1, &max),
        index_key_without_primary(1, 1, 30, &min, 0),
        coding::index_data_key(1, 1, 30, &min, &min, 0),
        coding::index_data_key(1, 1, 30, &min, &min, 1),
        coding::index_data_key(1, 1, 30, &min, &max, 0),
        coding::index_data_key(1, 1, 30, &min, &max, 1),
        coding::index_data_key(1, 1, 30, &max, &min, 0),
        coding::index_data_key(1, 1, 30, &max, &min, 1),
        coding::index_data_key(1, 1, 30, &max, &max, 0),
        coding::index_data_key(1, 1, 30, &max, &max, 1),
        coding::index_data_key(1, 1, 31, &min, &min, 0),
        coding::index_data_key(1, 2, 30, &min, &min, 0),
        coding::index_data_key(1, 2, i64::from(i32::MAX) - 1, &max, &max, i64::MAX),
    ];
    for (i, a) in keys.iter().enumerate() {
        assert_eq!(compare_keys(a, a), Ordering::Equal, "key {i} equals itself");
        for (j, b) in keys.iter().enumerate().skip(i + 1) {
            assert_eq!(compare_keys(a, b), Ordering::Less, "key {i} sorts before key {j}");
            assert_eq!(compare_keys(b, a), Ordering::Greater, "key {j} sorts after key {i}");
        }
    }
}

fn index_key_without_primary(database_id: i64, store_id: i64, index_id: i64, encoded_key: &[u8], sequence_number: i64) -> Vec<u8> {
    let mut key = coding::KeyPrefix::object_store(database_id, store_id, index_id).encode();
    key.extend_from_slice(encoded_key);
    coding::encode_var_int(sequence_number, &mut key);
    key
}

fn ordered_keys() -> Vec<Key> {
    vec![
        Key::Number(-10.0),
        Key::Number(0.0),
        Key::Number(2.75),
        Key::Date(0.0),
        Key::Date(100.0),
        Key::Date(100000.0),
        string_key(""),
        string_key("a"),
        string_key("b"),
        string_key("baaa"),
        string_key("baab"),
        string_key("c"),
        Key::Binary(vec![]),
        Key::Binary(vec![1]),
        Key::Binary(vec![1, 1]),
        Key::Binary(vec![1, 2]),
        Key::Binary(vec![2]),
        Key::Binary(vec![2, 1]),
        Key::Binary(vec![2, 2]),
        Key::Binary(vec![0xff]),
        Key::Array(vec![]),
        Key::Array(vec![Key::Number(0.0)]),
        Key::Array(vec![Key::Number(0.0), Key::Number(2.75)]),
        Key::Array(vec![Key::Date(0.0)]),
        Key::Array(vec![Key::Date(0.0), Key::Date(0.0)]),
        Key::Array(vec![string_key("")]),
        Key::Array(vec![string_key(""), string_key("a")]),
        Key::Array(vec![Key::Array(vec![])]),
        Key::Array(vec![Key::Array(vec![]), Key::Array(vec![])]),
        Key::Array(vec![Key::Array(vec![Key::Array(vec![])])]),
        Key::Array(vec![Key::Array(vec![Key::Array(vec![Key::Array(vec![])])])]),
    ]
}

#[test]
fn encoded_keys_compare_as_the_keys_they_encode() {
    let keys = ordered_keys();
    for (i, a) in keys.iter().enumerate() {
        let encoded_a = a.encode();
        let mut slice = encoded_a.as_slice();
        assert_eq!(coding::extract_encoded_key(&mut slice), Some(encoded_a.as_slice()), "key {i} extracts whole");
        assert!(Key::decode_exact(&encoded_a[..encoded_a.len() - 1]).is_err(), "a truncated key {i} does not decode");
        assert_eq!(Key::decode_exact(&encoded_a).expect("the key decodes"), *a);
        for (j, b) in keys.iter().enumerate().skip(i + 1) {
            let encoded_b = b.encode();
            assert_eq!(a.compare(b), Ordering::Less, "the model orders key {i} before key {j}");
            let (mut left, mut right) = (encoded_a.as_slice(), encoded_b.as_slice());
            assert_eq!(compare_encoded_keys(&mut left, &mut right), Some(Ordering::Less), "encoded key {i} sorts before {j}");
            let data_a = coding::object_store_data_key(1, 1, &encoded_a);
            let data_b = coding::object_store_data_key(1, 1, &encoded_b);
            assert_eq!(compare_keys(&data_b, &data_a), Ordering::Greater, "record key {j} sorts after {i}");
        }
    }
}

#[test]
fn encoded_keys_match_chromium_bytes() {
    assert_eq!(string_key("id").encode(), hex("010200690064"));
    assert_eq!(Key::Number(1.0).encode(), hex("03000000000000f03f"));
    assert_eq!(Key::Date(86_400_000.0).encode(), hex("020000000070999441"));
    assert_eq!(Key::Binary(vec![1, 2, 3]).encode(), hex("0603010203"));
    assert_eq!(Key::Array(vec![Key::Number(1.0), string_key("a")]).encode(), hex("040203000000000000f03f01010061"));
    assert_eq!(Key::decode_exact(&[coding::KEY_NULL_TYPE]), Err(crate::KeyError::NotAValidKey));
    assert_eq!(Key::decode_exact(&hex("0101d800")), Err(crate::KeyError::UnpairedSurrogate));
    assert_eq!(coding::database_name_key(ORIGIN, "handoff"), hydrogen_entries()[4].0);
}

#[test]
fn key_paths_round_trip_and_read_the_legacy_string_form() {
    for key_path in [KeyPath::None, KeyPath::String("a.b".into()), KeyPath::Array(vec!["x".into(), "y.z".into()])] {
        let mut encoded = Vec::new();
        coding::encode_key_path(&key_path, &mut encoded);
        let mut slice = encoded.as_slice();
        assert_eq!(coding::decode_key_path(&mut slice), Some(key_path));
    }
    let mut legacy: &[u8] = &hex("00690064");
    assert_eq!(coding::decode_key_path(&mut legacy), Some(KeyPath::String("id".into())));
    let mut null_path: &[u8] = &hex("000000");
    assert_eq!(coding::decode_key_path(&mut null_path), Some(KeyPath::None));
}

#[test]
fn values_encode_as_blink_and_v8_write_them() {
    assert_eq!(text("hydrogen-record").encode().expect("a string encodes"), hex(HYDROGEN_RECORD_BITS));
    let envelope = "ff15fe000000000000000000000000ff10";
    let cases = [
        (Value::Undefined, "5f"),
        (Value::Null, "30"),
        (Value::Bool(true), "54"),
        (Value::Number(-5.0), "4909"),
        (Value::Number(1.5), "4e000000000000f83f"),
        (Value::Number(-0.0), "4e0000000000000080"),
        (Value::Number(1_073_741_824.0), "4e000000000000d041"),
        (text("é"), "2201e9"),
        (text("λ"), "006302bb03"),
        (text("aλ"), "0063046100bb03"),
        (Value::Date(0.0), "440000000000000000"),
        (Value::Array(vec![Value::Number(1.0), Value::Bool(false)]), "4102490246240002"),
        (Value::Object(vec![("a".into(), Value::Null)]), "6f220161307b01"),
    ];
    for (value, payload) in cases {
        let encoded = value.encode().expect("the value encodes");
        assert_eq!(encoded, hex(&format!("{envelope}{payload}")), "{value:?}");
        assert_eq!(Value::decode(&encoded), Ok(value));
    }
}

#[test]
fn nested_values_round_trip() {
    let value = Value::Object(vec![
        ("nested".into(), Value::Object(vec![("list".into(), Value::Array(vec![Value::Number(1.0), text("two λ"), Value::Bool(true), Value::Null]))])),
        ("when".into(), Value::Date(1_700_000_000_000.0)),
        ("empty".into(), Value::Object(vec![])),
        ("none".into(), Value::Undefined),
        ("λ-key".into(), Value::Array(vec![])),
    ]);
    let encoded = value.encode().expect("the value encodes");
    assert_eq!(Value::decode(&encoded), Ok(value));
}

#[test]
fn values_outside_the_supported_shapes_are_declined() {
    let envelope = hex("ff15fe000000000000000000000000ff10");
    let with = |payload: &str| {
        let mut bits = envelope.clone();
        bits.extend(hex(payload));
        bits
    };
    assert_eq!(Value::decode(&hex("ff1101e80701")), Err(ValueError::WrappedInBlob));
    assert_eq!(Value::decode(&hex("ff1102ffff")), Err(ValueError::CompressedWithSnappy));
    assert_eq!(Value::decode(&hex("ff10220161")), Err(ValueError::UnsupportedBlinkVersion(16)));
    assert_eq!(Value::decode(&hex("220161")), Err(ValueError::UnsupportedBlinkVersion(0)));
    assert_eq!(Value::decode(&hex("ff15fe000000000000000000000000220161")), Err(ValueError::UnsupportedV8Version(0)));
    assert_eq!(Value::decode(&hex("ff15fe000000000000001200000004ff10220161")), Err(ValueError::Trailer));
    assert_eq!(Value::decode(&with("5e00")), Err(ValueError::UnsupportedTag(b'^')));
    assert_eq!(Value::decode(&with("6100400000")), Err(ValueError::UnsupportedTag(b'a')));
    assert_eq!(Value::decode(&with("5c69")), Err(ValueError::UnsupportedTag(b'\\')));
    assert_eq!(Value::decode(&with("3b3a00")), Err(ValueError::UnsupportedTag(b';')));
    assert_eq!(Value::decode(&with("6f49027b01")), Err(ValueError::NonStringPropertyKey));
    assert_eq!(Value::decode(&with("6f2201305f7b01")), Err(ValueError::IndexPropertyKey));
    assert_eq!(Value::decode(&with("41012d240001")), Err(ValueError::ArrayHole));
    assert_eq!(Value::decode(&with("630200d8")), Err(ValueError::UnpairedSurrogate));
    assert_eq!(Value::decode(&with("5f5f")), Err(ValueError::TrailingBytes));
    assert_eq!(Value::decode(&with("6f7b02")), Err(ValueError::CountMismatch));
    assert_eq!(Value::Object(vec![("0".into(), Value::Null)]).encode(), Err(ValueError::IndexPropertyKey));
}

#[test]
fn a_table_built_with_the_comparator_iterates_in_key_order() {
    let path = scratch("table-order");
    let mut db = leveldb::open_db(&path, &creating_options()).expect("a fresh database");
    let keys = ordered_keys();
    let mut batch = WriteBatch::default();
    for (index, key) in keys.iter().enumerate().rev() {
        batch.put(&coding::object_store_data_key(1, 1, &key.encode()), &[index as u8]);
    }
    db.write(batch, true).expect("the batch is written");
    db.compact_key_range(None, None).expect("the memtable becomes a table");
    db.close().expect("the database closes");
    assert!(fs::read_dir(&path).expect("the database directory").flatten().any(|entry| entry.path().extension().is_some_and(|extension| extension == "ldb")));
    let mut db = leveldb::open_db(&path, &leveldb_options()).expect("the table reopens");
    let mut iter = db.new_iter_with_options(ReadOptions { verify_checksums: true, fill_cache: true }).expect("an iterator");
    iter.seek_to_first();
    let mut seen = Vec::new();
    while iter.valid() {
        let (key, value) = iter.current().expect("an entry");
        seen.push(value[0] as usize);
        let found = db.get(&key).expect("a read").expect("every key is found through the table index");
        assert_eq!(found.as_ref(), value.as_ref());
        iter.advance();
    }
    assert_eq!(seen, (0..keys.len()).collect::<Vec<_>>(), "the table holds the keys in IndexedDB order");
}

#[test]
fn a_bytewise_database_is_refused_by_name() {
    let path = scratch("bytewise");
    let options = ChromiumOptions { create_if_missing: true, comparator: Comparator::Bytewise, ..leveldb_options() };
    let mut db = leveldb::open_db(&path, &options).expect("a bytewise database");
    db.close().expect("it closes");
    assert!(leveldb::open_db(&path, &leveldb_options()).is_err(), "the IndexedDB comparator refuses another comparator's manifest");
}

#[test]
fn the_store_reads_the_metadata_and_record_hydrogen_wrote() {
    let path = hydrogen_store("hydrogen-read");
    let mut store = BackingStore::open(&path, ORIGIN).expect("the store opens");
    assert_eq!(store.database_names().expect("names"), vec!["handoff".to_string()]);
    let database = store.database("handoff").expect("metadata").expect("the database exists");
    assert_eq!((database.id, database.version, database.max_object_store_id), (1, 1, 1));
    let records = database.object_store("records").expect("the store");
    assert_eq!(records.key_path, KeyPath::None);
    assert!(!records.auto_increment && records.indexes.is_empty());
    assert_eq!(records.max_index_id, coding::MINIMUM_INDEX_ID);
    let found = store.records(&database, "records").expect("records");
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].key.clone(), found[0].value.clone()), (string_key("id"), text("hydrogen-record")));
    assert!(store.database("missing").expect("a lookup").is_none());
    store.close().expect("the store closes");
}

fn notes_entries() -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut entries = hydrogen_entries();
    let put = |entries: &mut Vec<(Vec<u8>, Vec<u8>)>, key: Vec<u8>, value: Vec<u8>| entries.push((key, value));
    let int = |value: i64| {
        let mut encoded = Vec::new();
        coding::encode_int(value, &mut encoded);
        encoded
    };
    let utf16be = |text: &str| {
        let mut encoded = Vec::new();
        coding::encode_string(&text.encode_utf16().collect::<Vec<u16>>(), &mut encoded);
        encoded
    };
    let key_path = |path: KeyPath| {
        let mut encoded = Vec::new();
        coding::encode_key_path(&path, &mut encoded);
        encoded
    };
    put(&mut entries, coding::database_metadata_key(1, DatabaseMetadataType::MaxObjectStoreId), int(3));
    for (id, name, path, auto_increment) in [(2, "notes", KeyPath::String("id".into()), false), (3, "counter", KeyPath::None, true)] {
        let meta = |kind: ObjectStoreMetadataType| coding::object_store_metadata_key(1, id, kind as u8);
        put(&mut entries, meta(ObjectStoreMetadataType::Name), utf16be(name));
        put(&mut entries, meta(ObjectStoreMetadataType::KeyPath), key_path(path.clone()));
        put(&mut entries, meta(ObjectStoreMetadataType::AutoIncrement), int(i64::from(auto_increment)));
        put(&mut entries, meta(ObjectStoreMetadataType::Evictable), int(0));
        put(&mut entries, meta(ObjectStoreMetadataType::LastVersion), int(1));
        put(&mut entries, meta(ObjectStoreMetadataType::MaxIndexId), int(if id == 2 { 32 } else { 30 }));
        put(&mut entries, meta(ObjectStoreMetadataType::HasKeyPath), vec![u8::from(path != KeyPath::None)]);
        put(&mut entries, meta(ObjectStoreMetadataType::KeyGeneratorCurrentNumber), int(1));
    }
    for (index_id, name, path, unique, multi_entry) in [(31, "by_title", "title", false, false), (32, "by_tag", "tags", true, true)] {
        put(&mut entries, coding::index_metadata_key(1, 2, index_id, 0), utf16be(name));
        put(&mut entries, coding::index_metadata_key(1, 2, index_id, 1), vec![u8::from(unique)]);
        put(&mut entries, coding::index_metadata_key(1, 2, index_id, 2), key_path(KeyPath::String(path.into())));
        put(&mut entries, coding::index_metadata_key(1, 2, index_id, 3), vec![u8::from(multi_entry)]);
    }
    entries
}

fn note(id: &str, title: &str, tags: &[&str]) -> Value {
    Value::Object(vec![
        ("id".into(), text(id)),
        ("title".into(), text(title)),
        ("tags".into(), Value::Array(tags.iter().map(|tag| text(tag)).collect())),
    ])
}

fn entry(key: &str, primary: &str) -> IndexEntry {
    IndexEntry { key: string_key(key), primary_key: string_key(primary) }
}

#[test]
fn transactions_maintain_versions_indexes_and_the_key_generator_across_a_reopen() {
    let path = scratch("transactions");
    write_entries(&path, &notes_entries());
    let mut store = BackingStore::open(&path, ORIGIN).expect("the store opens");
    let database = store.database("handoff").expect("metadata").expect("the database");
    assert_eq!(database.object_store("notes").expect("notes").indexes.len(), 2);
    let mut transaction = store.transaction(&database);
    assert_eq!(transaction.put("notes", None, &note("n1", "alpha", &["red", "blue", "red"])).expect("a put"), string_key("n1"));
    transaction.put("notes", None, &note("n2", "beta", &["green"])).expect("a put");
    assert!(matches!(
        transaction.put("notes", None, &note("n3", "gamma", &["red"])),
        Err(StoreError::Constraint(ConstraintError::UniqueIndex(name))) if name == "by_tag"
    ));
    assert_eq!(transaction.add("counter", None, &text("first")).expect("a generated key"), Key::Number(1.0));
    assert_eq!(transaction.add("counter", Some(Key::Number(7.5)), &text("explicit")).expect("an explicit key"), Key::Number(7.5));
    assert_eq!(transaction.add("counter", None, &text("next")).expect("a generated key"), Key::Number(8.0));
    assert!(matches!(transaction.add("counter", Some(Key::Number(7.5)), &Value::Null), Err(StoreError::Constraint(ConstraintError::KeyExists))));
    assert!(matches!(transaction.put("notes", Some(string_key("x")), &Value::Null), Err(StoreError::Data(DataError::KeyProvidedForInlineStore))));
    assert!(matches!(transaction.put("notes", None, &Value::Null), Err(StoreError::Data(DataError::NoKeyAtKeyPath))));
    assert!(matches!(transaction.put("records", None, &Value::Null), Err(StoreError::Data(DataError::KeyRequired))));
    assert_eq!(transaction.get("notes", &string_key("n2")).expect("a read of an uncommitted write"), Some(note("n2", "beta", &["green"])));
    transaction.commit().expect("the transaction commits");

    let mut transaction = store.transaction(&database);
    transaction.put("notes", None, &note("n1", "delta", &["blue"])).expect("an overwrite");
    assert!(transaction.delete("notes", &string_key("n2")).expect("a delete"));
    assert!(!transaction.delete("notes", &string_key("missing")).expect("a delete of nothing"));
    transaction.put("notes", None, &note("n3", "gamma", &["green"])).expect("the deleted record's tag is free again");
    transaction.commit().expect("the transaction commits");
    let mut aborted = store.transaction(&database);
    aborted.delete("notes", &string_key("n1")).expect("a delete");
    drop(aborted);
    store.compact().expect("the store compacts");
    store.close().expect("the store closes");

    let mut store = BackingStore::open(&path, ORIGIN).expect("the store reopens");
    let database = store.database("handoff").expect("metadata").expect("the database");
    let notes = store.records(&database, "notes").expect("notes");
    assert_eq!(notes.iter().map(|record| record.key.clone()).collect::<Vec<_>>(), vec![string_key("n1"), string_key("n3")]);
    assert_eq!(notes[0].value, note("n1", "delta", &["blue"]));
    assert_eq!(store.index_entries(&database, "notes", "by_title").expect("titles"), vec![entry("delta", "n1"), entry("gamma", "n3")]);
    assert_eq!(store.index_entries(&database, "notes", "by_tag").expect("tags"), vec![entry("blue", "n1"), entry("green", "n3")]);
    let counter = store.records(&database, "counter").expect("counter");
    assert_eq!(counter.iter().map(|record| record.key.clone()).collect::<Vec<_>>(), vec![Key::Number(1.0), Key::Number(7.5), Key::Number(8.0)]);
    let mut transaction = store.transaction(&database);
    assert_eq!(transaction.add("counter", None, &text("after reopen")).expect("a generated key"), Key::Number(9.0));
    drop(transaction);
    store.close().expect("the store closes");
}

#[test]
fn open_declines_stores_it_cannot_safely_change() {
    let mut uncommitted = hydrogen_entries();
    uncommitted.push((hex("00000000320100"), hex("0a0b12090a0768616e646f6666")));
    let path = scratch("uncommitted");
    write_entries(&path, &uncommitted);
    BackingStore::open(&path, ORIGIN).expect("an empty interrupted scope is rolled back").close().expect("it closes");

    let mut committed = hydrogen_entries();
    committed.push((hex("00000000320101"), Vec::new()));
    let path = scratch("committed");
    write_entries(&path, &committed);
    BackingStore::open(&path, ORIGIN).expect("a committed scope awaiting cleanup does not block the open").close().expect("it closes");

    let mut future = hydrogen_entries();
    future[2].1 = hex("1600000010");
    let path = scratch("future");
    write_entries(&path, &future);
    assert!(matches!(BackingStore::open(&path, ORIGIN), Err(StoreError::FutureDataFormat(DataFormatVersion { v8: 16, blink: 22 }))));

    let mut old_schema = hydrogen_entries();
    old_schema[1].1 = hex("04");
    let path = scratch("schema");
    write_entries(&path, &old_schema);
    assert!(matches!(BackingStore::open(&path, ORIGIN), Err(StoreError::UnsupportedSchema(4))));

    let mut older_data = hydrogen_entries();
    older_data[2].1 = hex("140000000f");
    let path = scratch("older");
    write_entries(&path, &older_data);
    BackingStore::open(&path, ORIGIN).expect("an older data format opens").close().expect("it closes");
    let mut db = leveldb::open_db(&path, &leveldb_options()).expect("the raw database");
    assert_eq!(db.get(&coding::data_version_key()).expect("a read").map(|value| value.to_vec()), Some(hex("1500000010")), "the data format is raised to the one Rust writes");
    db.close().expect("it closes");
}

#[test]
fn records_with_external_objects_are_declined() {
    let mut entries = hydrogen_entries();
    entries.push((coding::blob_entry_key(1, 1, &string_key("id").encode()), hex("0002")));
    let path = scratch("blobs");
    write_entries(&path, &entries);
    let mut store = BackingStore::open(&path, ORIGIN).expect("the store opens");
    let database = store.database("handoff").expect("metadata").expect("the database");
    assert!(matches!(store.records(&database, "records"), Err(StoreError::ExternalObjects)));
    let mut transaction = store.transaction(&database);
    assert!(matches!(transaction.delete("records", &string_key("id")), Err(StoreError::ExternalObjects)));
    assert!(matches!(transaction.put("records", Some(string_key("id")), &Value::Null), Err(StoreError::ExternalObjects)));
}

#[test]
fn a_store_without_a_recorded_key_generator_continues_after_its_largest_number_key() {
    let generator = coding::object_store_metadata_key(1, 3, ObjectStoreMetadataType::KeyGeneratorCurrentNumber as u8);
    let mut entries: Vec<(Vec<u8>, Vec<u8>)> = notes_entries().into_iter().filter(|(key, _)| *key != generator).collect();
    let mut row = vec![2];
    row.extend(text("legacy").encode().expect("a value"));
    entries.push((coding::object_store_data_key(1, 3, &Key::Number(5.0).encode()), row));
    entries.push((coding::exists_entry_key(1, 3, &Key::Number(5.0).encode()), vec![2]));
    let path = scratch("legacy-generator");
    write_entries(&path, &entries);
    let mut store = BackingStore::open(&path, ORIGIN).expect("the store opens");
    let database = store.database("handoff").expect("metadata").expect("the database");
    let mut transaction = store.transaction(&database);
    transaction.add("counter", Some(Key::Number(2.0)), &text("lower")).expect("an explicit key below the largest");
    assert_eq!(transaction.add("counter", None, &text("next")).expect("a generated key"), Key::Number(6.0));
    assert_eq!(transaction.add("counter", None, &text("after")).expect("a generated key"), Key::Number(7.0));
}

#[test]
fn interrupted_scope_replays_undo_in_sequence_and_rejects_corruption() {
    let path = scratch("undo");
    let mut entries = hydrogen_entries();
    let key = hex("0001000004");
    entries.retain(|(k, _)| *k != key);
    entries.push((key.clone(), vec![9]));
    entries.push((hex("00000000320100"), hex("0a0b12090a0768616e646f6666")));
    entries.push((hex("00000000320200007ffffffffffffffe"), hex("0a0a0a050001000004120102")));
    entries.push((hex("00000000320200007fffffffffffffff"), hex("0a0a0a050001000004120101")));
    write_entries(&path, &entries);
    BackingStore::open(&path, ORIGIN).expect("the undo log replays").close().expect("it closes");
    let mut db = leveldb::open_db(&path, &leveldb_options()).expect("the raw database");
    assert_eq!(db.get(&key).expect("read").map(|v| v.to_vec()), Some(vec![1]));
    assert!(db.get(&hex("00000000320100")).expect("read").is_none());
    db.close().expect("close");
    BackingStore::open(&path, ORIGIN).expect("recovery is durable").close().expect("close");

    let path = scratch("undo-corrupt");
    entries.push((hex("00000000320200007ffffffffffffffd"), hex("2200")));
    write_entries(&path, &entries);
    assert!(matches!(BackingStore::open(&path, ORIGIN), Err(StoreError::Corrupt(crate::Corruption::ScopeUndo))));
    let mut db = leveldb::open_db(&path, &leveldb_options()).expect("the raw database");
    assert_eq!(db.get(&key).expect("read").map(|v| v.to_vec()), Some(vec![9]));
    db.close().expect("close");
}

#[test]
#[ignore]
fn scope_recovery_oracle_fixture() {
    let profile = std::env::var_os("SCOPE_RECOVERY_PROFILE").expect("fixture profile");
    let mode = std::env::var("SCOPE_RECOVERY_MODE").expect("fixture mode");
    let path = Path::new(&profile).join("Default/IndexedDB/https_profile.test_0.indexeddb.leveldb");
    if mode == "recover" {
        BackingStore::open(&path, "https_profile.test_0@1").expect("recover scope").close().expect("close store");
        return;
    }
    let mut db = leveldb::open_db(&path, &leveldb_options()).expect("open fixture");
    let mut batch = WriteBatch::default();
    batch.put(&[0, 1, 0, 0, 4], &[9]);
    if mode == "inject" {
        batch.put(&[0, 0, 0, 0, 0x32, 1, 0], &[0x0a, 0x13, 0x12, 17, 0x0a, 15, b'h', b'a', b'n', b'd', b'o', b'f', b'f', b'-', b'r', b'e', b'c', b'o', b'r', b'd', b's']);
        batch.put(&[0, 0, 0, 0, 0x32, 2, 0, 0, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff], &[0x0a, 0x0a, 0x0a, 5, 0, 1, 0, 0, 4, 0x12, 1, 1]);
    } else {
        assert_eq!(mode, "control");
    }
    db.write(batch, true).expect("write interrupted scope");
    db.close().expect("close fixture");
}

#[test]
fn undo_deletes_a_key_and_an_exclusive_range() {
    let path = scratch("undo-deletes");
    let mut entries = hydrogen_entries();
    entries.push((hex("00000000320100"), hex("0a0b12090a0768616e646f6666")));
    entries.push((hex("00000000320200007ffffffffffffffd"), hex("12070a050001000005")));
    entries.push((hex("00000000320200007ffffffffffffffe"), hex("1a0e0a05000100000312050001000005")));
    entries.push((hex("00000000320200007fffffffffffffff"), hex("0a0a0a050001000004120101")));
    write_entries(&path, &entries);
    BackingStore::open(&path, ORIGIN).expect("the undo log replays").close().expect("it closes");
    let mut db = leveldb::open_db(&path, &leveldb_options()).expect("the raw database");
    assert!(db.get(&hex("0001000003")).expect("read").is_none());
    assert_eq!(db.get(&hex("0001000004")).expect("read").map(|v| v.to_vec()), Some(vec![1]));
    assert!(db.get(&hex("0001000005")).expect("read").is_none());
    db.close().expect("close");
}

#[test]
fn undo_range_resumes_after_partial_deletion_and_crosses_batch_limit() {
    let path = scratch("undo-range-resume");
    let mut entries = hydrogen_entries();
    let key = |n| coding::object_store_data_key(1, 90, &Key::Number(n as f64).encode());
    let begin = key(0);
    let end = key(2500);
    for n in 500..2500 {
        entries.push((key(n), vec![1]));
    }
    entries.push((end.clone(), vec![2]));
    entries.push((hex("00000000320100"), hex("0a0b12090a0768616e646f6666")));
    let mut range = vec![0x0a, begin.len() as u8];
    range.extend(&begin);
    range.extend([0x12, end.len() as u8]);
    range.extend(&end);
    let mut task = vec![0x1a, range.len() as u8];
    task.extend(range);
    entries.push((hex("00000000320200007fffffffffffffff"), task));
    write_entries(&path, &entries);
    BackingStore::open(&path, ORIGIN).expect("the partial range resumes").close().expect("close");
    let mut db = leveldb::open_db(&path, &leveldb_options()).expect("open raw database");
    for n in 500..2500 {
        assert!(db.get(&key(n)).expect("read").is_none());
    }
    assert_eq!(db.get(&end).expect("read").map(|value| value.to_vec()), Some(vec![2]));
    assert!(db.get(&hex("00000000320200007fffffffffffffff")).expect("read").is_none());
    db.close().expect("close");
}

#[test]
fn undo_validation_rejects_a_late_bad_task_before_replay() {
    let path = scratch("undo-late-corrupt");
    let mut entries = hydrogen_entries();
    entries.push((hex("00000000320100"), hex("0a0b12090a0768616e646f6666")));
    entries.push((hex("00000000320200007ffffffffffffffe"), hex("0a0a0a050001000004120109")));
    entries.push((hex("00000000320200007fffffffffffffff"), hex("2200")));
    write_entries(&path, &entries);
    assert!(matches!(BackingStore::open(&path, ORIGIN), Err(StoreError::Corrupt(crate::Corruption::ScopeUndo))));
    let mut db = leveldb::open_db(&path, &leveldb_options()).expect("open raw database");
    assert_eq!(db.get(&hex("0001000004")).expect("read").map(|value| value.to_vec()), Some(vec![1]));
    assert!(db.get(&hex("00000000320200007ffffffffffffffe")).expect("read").is_some());
    db.close().expect("close");
}

#[test]
fn undo_range_accepts_a_key_larger_than_the_batch_budget() {
    let path = scratch("undo-range-large-key");
    let mut entries = hydrogen_entries();
    let begin = coding::object_store_data_key(1, 90, &coding::min_encoded_key());
    let end = coding::object_store_data_key(1, 90, &coding::max_encoded_key());
    let large = coding::object_store_data_key(1, 90, &Key::String("x".repeat(524_289)).encode());
    assert!(large.len() > 1 << 20);
    entries.push((large.clone(), vec![1]));
    entries.push((hex("00000000320100"), hex("0a0b12090a0768616e646f6666")));
    let mut range = vec![0x0a, begin.len() as u8];
    range.extend(&begin);
    range.extend([0x12, end.len() as u8]);
    range.extend(&end);
    let mut task = vec![0x1a, range.len() as u8];
    task.extend(range);
    entries.push((hex("00000000320200007fffffffffffffff"), task));
    write_entries(&path, &entries);
    BackingStore::open(&path, ORIGIN).expect("the large key is removed").close().expect("close");
    let mut db = leveldb::open_db(&path, &leveldb_options()).expect("open raw database");
    assert!(db.get(&large).expect("read").is_none());
    db.close().expect("close");
}
