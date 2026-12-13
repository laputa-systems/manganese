use std::fs;
use std::os::unix::fs::PermissionsExt;

use asm_profile_handoff::{browser, repo_root, scratch};
use profile_preferences::{Error, LocalState, ValueKind};
use serde_json_lenient::json;

#[test]
fn local_state_round_trips_between_hydrogen_and_manganese() {
    let root = repo_root();
    let profile = scratch("local-state");
    let written = browser(&root, "write", &profile, None);
    assert!(written.ok, "{}", written.detail());

    let path = profile.join("Local State");
    let seed = LocalState::load(&profile).expect("open Hydrogen's Local State").expect("Hydrogen wrote Local State");
    let mut expected = seed.document().clone();
    let hydrogen_profile = expected.get("profile").cloned().expect("Hydrogen initialized the profile");
    let sentinel = json!({"values": [null, false, 17, "λ"]});
    assert!(expected.insert("manganese_handoff_fixture".into(), sentinel.clone()).is_none());
    let input = serde_json_lenient::to_vec_pretty(&expected).expect("serialize the handoff fixture");
    fs::write(&path, &input).expect("seed an unknown entry");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).expect("set the fixture mode");

    let state = LocalState::load(&profile).expect("read the fixture").expect("Local State exists");
    assert_eq!(state.document(), &expected);
    state.save().expect("atomically publish Local State");
    assert_ne!(fs::read(&path).expect("read the published bytes"), input);
    assert_eq!(fs::metadata(&path).expect("Local State metadata").permissions().mode() & 0o777, 0o640);
    let reopened = browser(&root, "preferences", &profile, None);
    assert!(reopened.ok, "{}", reopened.detail());

    let state = LocalState::load(&profile).expect("read the Hydrogen reopen").expect("Local State survived");
    assert_eq!(state.document().get("manganese_handoff_fixture"), Some(&sentinel));
    assert_eq!(
        state.document().get("profile").and_then(|profile| profile.get("profiles_order")),
        hydrogen_profile.get("profiles_order"),
    );
    assert_ne!(state.document(), &expected, "Hydrogen rewrote its browser-owned state");
}

#[test]
fn local_state_distinguishes_absence_and_refuses_invalid_documents() {
    let profile = scratch("local-state-invalid");
    let path = profile.join("Local State");
    assert!(LocalState::load(&profile).expect("an absent file is allowed").is_none());
    assert!(!path.exists());
    for (input, kind) in [(b"{".as_slice(), None), (b"[]".as_slice(), Some(ValueKind::Array))] {
        fs::write(&path, input).expect("seed malformed Local State");
        match (LocalState::load(&profile), kind) {
            (Err(Error::Json { path: found, .. }), None) => assert_eq!(found, path),
            (Err(Error::NotObject { path: found, found: actual }), Some(expected)) => {
                assert_eq!((found, actual), (path.clone(), expected));
            }
            (result, _) => panic!("expected invalid Local State, got {result:?}"),
        }
        assert_eq!(fs::read(&path).expect("read the original bytes"), input);
    }
    fs::write(&path, b"{}").expect("write an empty Local State object");
    assert_eq!(LocalState::load(&profile).expect("load an empty object").expect("the file exists").document().len(), 0);
}
