use std::path::PathBuf;

#[test]
#[ignore = "requires a profile captured from the pinned Hydrogen browser"]
fn replays_a_hydrogen_clean_shutdown() {
    let profile = PathBuf::from(std::env::var_os("MANGANESE_SESSION_PROFILE").expect("a captured Hydrogen profile"));
    let expected = std::env::var("MANGANESE_SESSION_URL").expect("the captured page URL");
    let tabs = profile_sessions::read(&profile).expect("the Hydrogen session replays");
    let tab = tabs.iter().find(|tab| tab.url == expected).expect("the visited tab survives");
    assert_eq!(tab.namespace.len(), 36);
}
