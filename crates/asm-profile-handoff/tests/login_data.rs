use std::fs;
use std::time::SystemTime;

use asm_profile_handoff::{BrowserOutcome, browser, repo_root, scratch};
use profile_cookies::ChromeTime;
use profile_login_data::{Error, LoginData};
use serde_json_lenient::{Value, json};

const REALM: &str = "https://profile.test/";
const USERNAME: &str = "profile-handoff-fixture";
const HYDROGEN_PASSWORD: &str = "Hydrogen-fixture-λ";
const MANGANESE_PASSWORD: &str = "Manganese-fixture-π";

fn observe(outcome: BrowserOutcome) -> Value {
    assert!(outcome.ok, "{}", outcome.detail());
    serde_json_lenient::from_str(&outcome.stdout).expect("the password manager witness returns boolean observations")
}

#[test]
fn linux_device_login_data_round_trips_a_password_change() {
    let root = repo_root();
    let profile = scratch("login-data");
    assert!(matches!(LoginData::open(&profile), Err(Error::MissingDatabase)));
    assert!(!profile.join("Default/Login Data").exists());
    assert_eq!(observe(browser(&root, "login-write", &profile, None)),
        json!({"found": true, "initial": true, "updated": false}));

    let store = LoginData::open(&profile).expect("open Hydrogen's device Login Data");
    assert!(store.password(REALM, USERNAME).expect("read the device password")
        .is_some_and(|password| password.as_str() == HYDROGEN_PASSWORD));
    let unrelated = "https://other.test/";
    assert!(store.password(unrelated, USERNAME).expect("look up a different realm").is_none());
    let timestamp = ChromeTime::from_system_time(SystemTime::now());
    assert!(matches!(store.replace_password(unrelated, USERNAME, MANGANESE_PASSWORD, timestamp), Err(Error::MissingLogin)));
    assert!(matches!(store.replace_password(REALM, USERNAME, "", timestamp), Err(Error::EmptyReplacement)));
    assert!(matches!(store.replace_password(REALM, USERNAME, MANGANESE_PASSWORD, ChromeTime::NULL), Err(Error::InvalidModificationTime)));
    store.replace_password(REALM, USERNAME, MANGANESE_PASSWORD, timestamp).expect("replace the existing device password");
    drop(store);

    assert_eq!(observe(browser(&root, "login-read", &profile, None)),
        json!({"found": true, "initial": false, "updated": true}));
    let store = LoginData::open(&profile).expect("reopen Hydrogen's profile");
    assert!(store.password(REALM, USERNAME).expect("read the new device password")
        .is_some_and(|password| password.as_str() == MANGANESE_PASSWORD));
    assert!(!fs::read(profile.join("Default/Login Data")).expect("read the test database").windows(MANGANESE_PASSWORD.len())
        .any(|bytes| bytes == MANGANESE_PASSWORD.as_bytes()));
}
