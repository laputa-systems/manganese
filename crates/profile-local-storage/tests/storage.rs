use std::fs;
use std::path::PathBuf;
use leveldb::engine::WriteBatch;
use leveldb::ChromiumOptions;
use profile_local_storage::{Change, DomString, Error, ProfileStorage, StorageKey};

#[test]
fn alternate_encoding_and_origin_isolation() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp");
    let profile = root.join(format!("storage-owner-{}", std::process::id()));
    fs::create_dir_all(&profile).unwrap();
    let first = StorageKey::first_party_origin("https://a.test").unwrap();
    let second = StorageKey::first_party_origin("https://b.test").unwrap();
    assert!(matches!(StorageKey::first_party_origin("https://a.test/path"), Err(Error::InvalidOrigin)));
    assert!(StorageKey::first_party_origin("https://a.test^0https://b.test").is_err());
    let key = DomString::from("é");
    let value = DomString(vec![0xd800, 0]);
    let mut store = ProfileStorage::open(&profile).unwrap();
    store.set(&second, &key, &value).unwrap();
    store.close().unwrap();
    let mut db = leveldb::open_db(&profile.join("Default/Local Storage/leveldb"), &ChromiumOptions::default()).unwrap();
    let mut batch = WriteBatch::default();
    batch.put(b"_https://a.test\0\0\xe9\0", b"\0\0\xd8\0\0");
    db.write(batch, true).unwrap();
    db.close().unwrap();
    let mut store = ProfileStorage::open(&profile).unwrap();
    assert_eq!(store.get(&first, &key).unwrap(), Some(value.clone()));
    store.set(&first, &key, &DomString::from("updated")).unwrap();
    assert_eq!(store.entries(&first).unwrap(), vec![(key.clone(), DomString::from("updated"))]);
    let extra = DomString::from("extra");
    store.apply(&first, &[Change::Remove { name: &key }, Change::Set { name: &extra, value: &value }, Change::Remove { name: &extra }]).unwrap();
    assert_eq!(store.get(&first, &key).unwrap(), None);
    assert_eq!(store.get(&second, &key).unwrap(), Some(value));
    store.close().unwrap();
    let mut db = leveldb::open_db(&profile.join("Default/Local Storage/leveldb"), &ChromiumOptions::default()).unwrap();
    let mut batch = WriteBatch::default();
    batch.delete(b"VERSION");
    db.write(batch, true).unwrap();
    db.close().unwrap();
    assert!(matches!(ProfileStorage::open(&profile), Err(Error::InvalidVersion)));
    fs::remove_dir_all(profile).unwrap();
}

#[test]
fn bounded_reads_charge_both_encodings_and_reject_the_entire_area() {
    let mut store = ProfileStorage::in_memory().unwrap();
    let area = StorageKey::first_party_origin("https://a.test").unwrap();
    let other = StorageKey::first_party_origin("https://b.test").unwrap();
    store.set(&area, &DomString::from("é"), &DomString(vec![0xd800, 0])).unwrap();
    store.set(&area, &DomString::from("文"), &DomString::from("")).unwrap();
    assert!(matches!(store.entries_bounded(&area, 1, 4), Err(Error::Limit)));
    assert!(matches!(store.entries_bounded(&area, 2, 3), Err(Error::Limit)));
    assert!(matches!(store.entries_bounded(&area, 2, 0), Err(Error::Limit)));
    assert_eq!(store.entries_bounded(&area, 2, 4).unwrap(), store.entries(&area).unwrap());
    assert!(store.entries_bounded(&other, 0, 0).unwrap().is_empty());
    store.close().unwrap();
}
