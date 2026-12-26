use std::fs;
use std::io::Read;
use std::net::TcpListener;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

use super::{Client, local_page, server};
use super::super::{Browser, process_fd, ready};

const SET: &str = "DOMStorage.setDOMStorageItem";
const GET: &str = "DOMStorage.getDOMStorageItems";
const REMOVE: &str = "DOMStorage.removeDOMStorageItem";

fn storage_id(server: &TcpListener) -> Value {
    json!({"isLocalStorage":true, "securityOrigin":format!("http://{}", server.local_addr().unwrap())})
}

fn open_tab(client: &mut Client, server: &TcpListener) -> String {
    let created = client.call("", "Target.createTarget", json!({"url":"about:blank"}));
    let session = client.attach(&created["targetId"]);
    local_page(client, &session, server, "<p>second</p>");
    client.call(&session, "DOMStorage.enable", json!({}));
    session
}

fn items(client: &mut Client, tab: &str, id: &Value) -> Value {
    client.call(tab, GET, json!({"storageId":id}))["entries"].take()
}

#[test]
fn commands_follow_the_committed_document_and_notify_only_its_origin() {
    let mut client = Client::open();
    let tab = &client.initial();
    let first = server();
    let second = server();
    let id = storage_id(&first);
    let other = storage_id(&second);
    let query = json!({"storageId":id});
    assert_eq!(client.request(tab, GET, query.clone())["error"]["code"], -32000);
    let page = local_page(&mut client, tab, &first, "<p>first</p>");
    client.call(tab, "DOMStorage.enable", json!({}));
    let frame = client.call(tab, "Storage.getStorageKeyForFrame", json!({"frameId":page["frameId"]}));
    assert_eq!(frame["storageKey"], format!("{}/", id["securityOrigin"].as_str().unwrap()));
    let key = json!({"storageKey":frame["storageKey"],"isLocalStorage":true});
    let sibling = &open_tab(&mut client, &first);
    let isolated = &open_tab(&mut client, &second);
    assert_eq!(items(&mut client, tab, &key), json!([]));
    for (value, event) in [("α", true), ("α", false), ("🥐", true)] {
        let before = client.events.len();
        client.call(tab, SET, json!({"storageId":id,"key":"order","value":value}));
        assert_eq!(items(&mut client, sibling, &key), json!([["order",value]]));
        assert_eq!(items(&mut client, isolated, &other), json!([]));
        let changes: Vec<_> = client.events[before..].iter().filter(|e|
            e["method"].as_str().is_some_and(|method| method.starts_with("DOMStorage."))).collect();
        assert_eq!(changes.len(), if event { 2 } else { 0 }, "{changes:?}");
        if event {
            for target in [tab, sibling] {
                let change = changes.iter().find(|e| e["sessionId"] == *target).unwrap();
                assert_eq!(change["params"]["newValue"], value);
                assert_eq!(change["params"]["key"], "order");
                if value == "α" { assert_eq!(change["method"], "DOMStorage.domStorageItemAdded"); }
                else {
                    assert_eq!(change["method"], "DOMStorage.domStorageItemUpdated");
                    assert_eq!(change["params"]["oldValue"], "α");
                }
            }
        }
    }
    let wrong = client.request(isolated, SET, json!({"storageId":id,"key":"order","value":"lost"}));
    assert_eq!(wrong["error"]["code"], -32000);
    let mut session = id.clone();
    session["isLocalStorage"] = json!(false);
    let unavailable = client.request(tab, GET, json!({"storageId":session}));
    assert_eq!(unavailable["error"]["message"], "Session storage unavailable");
    local_page(&mut client, tab, &second, "<p>changed origin</p>");
    assert_eq!(client.request(tab, GET, query)["error"]["code"], -32000);
    assert_eq!(items(&mut client, tab, &other), json!([]));
    assert_eq!(items(&mut client, sibling, &id), json!([["order","🥐"]]));
    client.call(sibling, REMOVE, json!({"storageId":id,"key":"order"}));
    assert_eq!(items(&mut client, sibling, &id), json!([]));
    let removed: Vec<_> = client.events.iter().filter(|e| e["method"] == "DOMStorage.domStorageItemRemoved").collect();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0]["sessionId"], *sibling);
    client.close();
}

struct Temp(PathBuf);

impl Temp {
    fn new(label: &str) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
            .join(format!("profile-{label}-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }

    fn open(&self) -> Client { Client::open_with(&["--user-data-dir".as_ref(), self.0.as_os_str()]) }
}

impl Drop for Temp {
    fn drop(&mut self) { fs::remove_dir_all(&self.0).unwrap(); }
}

fn rejected(profile: &Path) -> String {
    let mut browser = Browser(Command::new(env!("CARGO_BIN_EXE_manganese"))
        .args(["--headless", "--remote-debugging-port=0", "--user-data-dir"]).arg(profile)
        .stderr(Stdio::piped()).spawn().unwrap());
    assert!(ready(&process_fd(browser.0.id()), Duration::from_secs(3)), "profile accepted");
    assert_eq!(browser.0.wait().unwrap().code(), Some(1));
    let mut message = String::new();
    browser.0.stderr.take().unwrap().read_to_string(&mut message).unwrap();
    assert!(message.contains("--user-data-dir") && !message.contains("DevTools listening"), "{message}");
    message
}

#[test]
fn profile_is_private_exclusive_and_survives_browser_restart() {
    let profile = Temp::new("order");
    let first = server();
    let id = storage_id(&first);
    let mut client = profile.open();
    let tab = &client.initial();
    assert!(rejected(&profile.0).contains("profile in use"));
    local_page(&mut client, tab, &first, "<p>save</p>");
    client.call(tab, SET, json!({"storageId":id, "key":"", "value":"☕"}));
    client.close();

    let mut guest = Client::open();
    let tab = &guest.initial();
    local_page(&mut guest, tab, &first, "<p>private</p>");
    assert_eq!(items(&mut guest, tab, &id), json!([]));
    guest.close();

    let mut client = profile.open();
    let tab = &client.initial();
    local_page(&mut client, tab, &first, "<p>restore</p>");
    assert_eq!(items(&mut client, tab, &id), json!([["","☕"]]));
    client.call(tab, "DOMStorage.clear", json!({"storageId":id}));
    client.close();

    let mut client = profile.open();
    let tab = &client.initial();
    local_page(&mut client, tab, &first, "<p>cleared</p>");
    assert_eq!(items(&mut client, tab, &id), json!([]));
    client.close();
}

#[test]
fn unsafe_directories_are_rejected_before_announcing_devtools() {
    let base = Temp::new("paths");
    let other = Temp::new("other");
    fs::set_permissions(&base.0, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(rejected(&base.0).contains("private directory"));
    fs::set_permissions(&base.0, fs::Permissions::from_mode(0o700)).unwrap();
    let link = base.0.join("Manganese");
    symlink(&other.0, &link).unwrap();
    rejected(&base.0);
    rejected(&link);
    assert!(other.0.read_dir().unwrap().next().is_none());
}

#[test]
fn interrupt_releases_a_new_profile_and_preserves_committed_writes() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::process::ExitStatusExt;
    use rustix::process::{Pid, Signal, kill_process};

    let root = Temp::new("interrupt");
    let path = root.0.join(std::ffi::OsStr::from_bytes(b"create-\xff"));
    let open = || Client::open_with(&["--user-data-dir".as_ref(), path.as_os_str()]);
    let listener = server();
    let id = storage_id(&listener);
    let mut client = open();
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o700);
    let tab = &client.initial();
    local_page(&mut client, tab, &listener, "<p>commit</p>");
    client.call(tab, SET, json!({"storageId":id,"key":"saved","value":"order #3"}));
    let pid = client.browser.0.id();
    kill_process(Pid::from_raw(pid as i32).unwrap(), Signal::INT).unwrap();
    assert!(ready(&process_fd(pid), Duration::from_secs(3)));
    assert_eq!(client.browser.0.wait().unwrap().signal(), Some(libc::SIGINT));
    drop(client);

    let mut reopened = open();
    let tab = &reopened.initial();
    local_page(&mut reopened, tab, &listener, "<p>reopen</p>");
    assert_eq!(items(&mut reopened, tab, &id), json!([["saved","order #3"]]));
    reopened.close();

    let file = root.0.join("protected");
    fs::write(&file, "unchanged").unwrap();
    fs::hard_link(&file, path.join("Manganese/Default/Local Storage/leveldb/extra")).unwrap();
    assert!(rejected(&path).contains("unexpected file"));
    assert_eq!(fs::read_to_string(file).unwrap(), "unchanged");
}

#[test]
fn cdp_acknowledges_over_quota_without_changing_the_item_or_sending_an_event() {
    let listener = server();
    let id = storage_id(&listener);
    let mut client = Client::open();
    let tab = &client.initial();
    local_page(&mut client, tab, &listener, "<p>limit</p>");
    client.call(tab, SET, json!({"storageId":id,"key":"k","value":"old"}));
    client.call(tab, "DOMStorage.enable", json!({}));
    let before = client.events.len();
    assert_eq!(client.call(tab, SET, json!({"storageId":id,"key":"k","value":"x".repeat(5242880)})), json!({}));
    assert_eq!(items(&mut client, tab, &id), json!([["k","old"]]));
    for event in &client.events[before..] {
        assert!(!event["method"].as_str().unwrap().starts_with("DOMStorage."),
            "unexpected {} for {}", event["method"], event["params"]["key"]);
    }
    client.close();
}
