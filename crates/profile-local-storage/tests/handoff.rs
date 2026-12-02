use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use profile_local_storage::{DomString, ProfileStorage, StorageKey};

fn browser(root: &Path, profile: &Path, mode: &str) {
    let chrome = std::env::var_os("HYDROGEN_CHROME").expect("HYDROGEN_CHROME names the pinned browser");
    let library = Path::new(&chrome).parent().unwrap().join("lib");
    let output = Command::new("python3").arg("-B").arg(root.join("oracle/harness/local-storage-service/browser.py"))
        .arg(chrome).arg(profile).arg(mode).env("LD_LIBRARY_PATH", library).output().unwrap();
    assert!(output.status.success(), "browser {mode}: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
#[ignore = "requires HYDROGEN_CHROME pointing to the frozen browser"]
fn two_origins_survive_both_writers() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let profile = root.join(".work/tmp").join(format!("local-storage-{}", std::process::id()));
    fs::create_dir_all(&profile).unwrap();
    browser(&root, &profile, "write");
    let first = StorageKey::first_party_origin("https://profile.test").unwrap();
    let second = StorageKey::first_party_origin("https://second.test").unwrap();
    let third = StorageKey::first_party_origin("https://third.test").unwrap();
    let shared = DomString::from("shared");
    let unusual = DomString(vec![0xd800, 0x03bb]);
    let value = DomString(vec![0xdfff, 0x00e9]);
    let mut store = ProfileStorage::open(&profile).unwrap();
    assert_eq!(store.get(&first, &unusual).unwrap(), Some(value.clone()));
    assert_eq!(store.get(&second, &shared).unwrap(), Some(DomString::from("second.test")));
    store.set(&first, &shared, &DomString::from("rust-profile.test")).unwrap();
    store.set(&first, &DomString::from("new"), &DomString::from("added")).unwrap();
    store.remove(&second, &unusual).unwrap();
    store.set(&third, &shared, &DomString::from("created")).unwrap();
    store.close().unwrap();
    let mut store = ProfileStorage::open(&profile).unwrap();
    assert_eq!(store.get(&first, &unusual).unwrap(), Some(value));
    assert_eq!(store.get(&second, &shared).unwrap(), Some(DomString::from("second.test")));
    store.close().unwrap();
    browser(&root, &profile, "read");
    let mut store = ProfileStorage::open(&profile).unwrap();
    store.clear(&first).unwrap();
    assert!(store.entries(&first).unwrap().is_empty());
    assert_eq!(store.get(&second, &shared).unwrap(), Some(DomString::from("second.test")));
    store.close().unwrap();
    browser(&root, &profile, "cleared");
    fs::remove_dir_all(profile).unwrap();
}
