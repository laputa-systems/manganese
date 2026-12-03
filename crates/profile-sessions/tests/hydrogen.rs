use std::path::PathBuf;

#[test]
#[ignore = "requires the extracted Hydrogen executable in MANGANESE_FROZEN_BROWSER"]
fn hydrogen_restores_replaced_forward_history() {
    let browser = std::env::var_os("MANGANESE_FROZEN_BROWSER").expect("the pinned Hydrogen executable");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let profile = root.join(format!(".work/tmp/history-branch-{}", std::process::id()));
    std::fs::create_dir(&profile).unwrap();
    let run = |mode: &str| {
        let result = std::process::Command::new("python3").arg("-B")
            .arg(root.join("oracle/harness/session-storage/history.py")).arg(&browser).arg(&profile).arg(mode).output().unwrap();
        assert!(result.status.success(), "{mode}: {}", String::from_utf8_lossy(&result.stderr));
    };
    run("capture");
    let lease = profile_sessions::SessionLease::open(&profile).unwrap();
    let mut tabs = lease.tabs().to_vec();
    let changed = tabs.iter_mut().find(|tab| tab.url == "data:text/html,first").expect("back navigation was saved");
    changed.url = "data:text/html,third".into();
    lease.save(&tabs).unwrap();
    drop(lease);
    run("verify");
    std::fs::remove_dir_all(&profile).unwrap();
}

#[test]
#[ignore = "requires a profile captured from the pinned Hydrogen browser"]
fn replays_a_hydrogen_clean_shutdown() {
    let profile = PathBuf::from(std::env::var_os("MANGANESE_SESSION_PROFILE").expect("a captured Hydrogen profile"));
    let expected = std::env::var("MANGANESE_SESSION_URL").expect("the captured page URL");
    let tabs = profile_sessions::read(&profile).expect("the Hydrogen session replays");
    let tab = tabs.iter().find(|tab| tab.url == expected).expect("the visited tab survives");
    assert_eq!(tab.namespace.len(), 36);
    let origin = expected.strip_suffix('/').expect("the captured first-party origin");
    let mut storage = profile_sessions::SessionStorage::open(&profile).expect("the Hydrogen storage opens");
    let items = storage.entries(&tab.namespace, origin).expect("the Hydrogen area decodes");
    let item = ("name".encode_utf16().collect(), "value".encode_utf16().collect());
    assert!(items.contains(&item), "{items:?}");
}

#[test]
#[ignore = "requires a profile captured from the pinned Hydrogen browser"]
fn hydrogen_restores_a_rust_mutation() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::process::Command;
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    let source = PathBuf::from(std::env::var_os("MANGANESE_SESSION_PROFILE").expect("a captured Hydrogen profile"));
    let expected = std::env::var("MANGANESE_SESSION_URL").expect("the captured page URL");
    let browser = PathBuf::from(std::env::var_os("MANGANESE_FROZEN_BROWSER").expect("the Hydrogen executable"));
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
        .join(format!("session-hydrogen-mutation-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let profile = root.join("profile");
    let status = Command::new("cp").arg("-a").arg(&source).arg(&profile).status().unwrap();
    assert!(status.success());
    let tabs = profile_sessions::read(&profile).unwrap();
    let tab = tabs.iter().find(|tab| tab.url == expected).unwrap();
    let origin = expected.strip_suffix('/').unwrap();
    let mut storage = profile_sessions::SessionStorage::open(&profile).unwrap();
    storage.set(&tab.namespace, origin, &"rust".encode_utf16().collect::<Vec<_>>(), Some(&[0xd800, 0x0079])).unwrap();
    drop(storage);
    let sessions = profile.join("Default/Sessions");
    let mut original: Vec<_> = std::fs::read_dir(&sessions).unwrap().map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("Session_")).collect();
    original.sort();
    let original = std::fs::read(original.last().unwrap()).unwrap();
    let mut retained: Vec<_> = tabs.iter().filter(|item| item.url != "about:blank").cloned().collect();
    retained.push(profile_sessions::RestoredTab { url: "about:blank".into(), namespace: "aaaaaaaa_aaaa_4aaa_8aaa_aaaaaaaaaaaa".into() });
    profile_sessions::write(&profile, &retained).expect("write a clean Rust session");
    assert_eq!(profile_sessions::read(&profile).unwrap(), retained);
    let mut written: Vec<_> = std::fs::read_dir(&sessions).unwrap().map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("Session_")).collect();
    written.sort();
    assert!(std::fs::read(written.last().unwrap()).unwrap().starts_with(&original), "existing commands must survive");
    let authority = origin.strip_prefix("http://").unwrap();
    struct Server {
        address: String,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }
    impl Drop for Server {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = std::net::TcpStream::connect(&self.address);
            if let Some(thread) = self.thread.take() { thread.join().expect("fixture server joins"); }
        }
    }
    let listener = TcpListener::bind(authority).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    let thread = std::thread::spawn(move || {
        while !stopped.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    if stopped.load(Ordering::SeqCst) { break; }
                    stream.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
                    let mut request = [0; 4096];
                    let _ = stream.read(&mut request);
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
                Err(error) => panic!("the fixture server failed: {error}"),
            }
        }
    });
    let server = Server { address: authority.to_owned(), stop, thread: Some(thread) };
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../oracle/harness/session-storage/read.py");
    let output = Command::new("python3").arg("-B").arg(script).arg(browser).arg(&profile).arg(&expected).arg("rust").output().unwrap();
    drop(server);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), r#""\ud800y""#);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "requires window profiles captured from the pinned Hydrogen browser"]
fn refuses_to_flatten_hydrogen_windows() {
    let root = PathBuf::from(std::env::var_os("MANGANESE_SESSION_CAPTURE_ROOT").expect("captured Hydrogen profiles"));
    for mode in ["windows"] {
        let profile = root.join(mode);
        let directory = profile.join("Default/Sessions");
        let mut before: Vec<_> = std::fs::read_dir(&directory).unwrap().map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), std::fs::read(entry.path()).unwrap())
        }).collect();
        before.sort_by(|left, right| left.0.cmp(&right.0));
        let error = profile_sessions::read(&profile).expect_err("complex Hydrogen sessions are not flattened");
        assert_eq!(error.kind(), std::io::ErrorKind::Unsupported, "{mode}: {error}");
        let error = profile_sessions::write(&profile, &[]).expect_err("a new session must not replace an unsupported session");
        assert_eq!(error.kind(), std::io::ErrorKind::Unsupported, "{mode}: {error}");
        let mut after: Vec<_> = std::fs::read_dir(directory).unwrap().map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), std::fs::read(entry.path()).unwrap())
        }).collect();
        after.sort_by(|left, right| left.0.cmp(&right.0));
        assert_eq!(before, after, "{mode} session files changed");
    }
}
