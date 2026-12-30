use std::fs;
use std::io::Read;
use std::net::TcpListener;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

use super::{Client, local_page, reply, request, server};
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

pub(super) struct Temp(pub(super) PathBuf);

impl Temp {
    pub(super) fn new(label: &str) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp")
            .join(format!("profile-{label}-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }

    pub(super) fn open(&self) -> Client { Client::open_with(&["--user-data-dir".as_ref(), self.0.as_os_str()]) }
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
fn non_utf8_profile_is_rejected_before_announcing_devtools() {
    use std::os::unix::ffi::OsStrExt;

    let root = Temp::new("non-utf8");
    let path = root.0.join(std::ffi::OsStr::from_bytes(b"profile-\xff"));
    assert!(rejected(&path).contains("non-UTF-8"));
    assert!(!path.exists());
}

#[test]
fn interrupt_releases_a_new_profile_and_preserves_committed_writes() {
    use std::os::unix::process::ExitStatusExt;
    use rustix::process::{Pid, Signal, kill_process};

    let root = Temp::new("interrupt");
    let path = root.0.join("create");
    let open = || Client::open_with(&["--user-data-dir".as_ref(), path.as_os_str()]);
    let listener = server();
    let id = storage_id(&listener);
    let mut client = open();
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o700);
    let tab = &client.initial();
    local_page(&mut client, tab, &listener, "<p>commit</p>");
    client.call(tab, SET, json!({"storageId":id,"key":"saved","value":"order #3"}));
    assert_eq!(client.eval(tab, "localStorage.setItem('saved',localStorage.getItem('saved')+'!')")["type"],
        "undefined");
    let pid = client.browser.0.id();
    kill_process(Pid::from_raw(pid as i32).unwrap(), Signal::INT).unwrap();
    assert!(ready(&process_fd(pid), Duration::from_secs(3)));
    assert_eq!(client.browser.0.wait().unwrap().signal(), Some(libc::SIGINT));
    drop(client);

    let mut reopened = open();
    let tab = &reopened.initial();
    local_page(&mut reopened, tab, &listener, "<p>reopen</p>");
    assert_eq!(items(&mut reopened, tab, &id), json!([["saved","order #3!"]]));
    assert_eq!(reopened.eval(tab, "localStorage.getItem('saved')")["value"], "order #3!");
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

#[test]
fn document_and_devtools_share_storage_across_tabs_but_not_origins() {
    let mut client = Client::open();
    let tab = &client.initial();
    let first = server();
    let second = server();
    let id = storage_id(&first);
    let sibling = &open_tab(&mut client, &first);
    let isolated = &open_tab(&mut client, &second);
    client.call(sibling, SET, json!({"storageId":id,"key":"order","value":"tea"}));
    client.call(tab, "Page.addScriptToEvaluateOnNewDocument", json!({
        "source":"var area=window.localStorage,early=area.getItem('order')"
    }));
    local_page(&mut client, tab, &first, "<script>var first=area.key(0);document.cookie='seen=yes';\
        area.setItem('order',early+'!');queueMicrotask(()=>area.setItem('stock',document.cookie))</script>");
    client.call(tab, "HeapProfiler.collectGarbage", json!({}));
    assert_eq!(client.eval(tab, "early+'|'+first+'|'+(area===localStorage)+'|'+area.length")["value"],
        "tea|order|true|2");
    assert_eq!(client.eval(sibling, "localStorage.getItem('stock')")["value"], "seen=yes");
    assert_eq!(client.eval(sibling, "localStorage.getItem('order')")["value"], "tea!");
    assert_eq!(client.eval(tab, "({get held(){return localStorage.getItem('order')}})")["value"],
        json!({"held":"tea!"}));
    assert_eq!(client.eval(isolated, "localStorage.length")["value"], 0);
    client.call(tab, "DOMStorage.enable", json!({}));
    let before = client.events.len();
    for _ in 0..2 {
        client.eval(tab, "area.setItem('order','coffee')");
    }
    client.call(sibling, REMOVE, json!({"storageId":id,"key":"stock"}));
    assert_eq!(items(&mut client, tab, &id), json!([["order","coffee"]]));
    let updates: Vec<_> = client.events[before..].iter()
        .filter(|e| e["method"] == "DOMStorage.domStorageItemUpdated").collect();
    assert_eq!(updates.len(), 2, "{updates:?}");
    for session in [tab, sibling] {
        let event = updates.iter().find(|e| e["sessionId"] == *session).unwrap();
        assert_eq!(event["params"]["oldValue"], "tea!");
        assert_eq!(event["params"]["newValue"], "coffee");
    }
    assert_eq!(client.eval(tab, "area.getItem('stock')")["subtype"], "null");
    client.eval(tab, "area.removeItem('order')");
    assert_eq!(items(&mut client, sibling, &id), json!([]));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let (socket, line) = request(&first);
            assert!(line.starts_with("GET /app HTTP/1.1"));
            reply(socket, "200 OK\r\nContent-Type: text/html", "<p>after reload</p>");
        });
        client.call(tab, "Page.reload", json!({}));
    });
    assert_eq!(client.eval(tab, "early===null && area.length===0")["value"], true);
    client.eval(tab, "area.setItem('order','cake')");
    local_page(&mut client, tab, &second, "<p>new origin</p>");
    assert_eq!(client.eval(tab, "early===null&&area.length===0")["value"], true);
    client.close();
}

#[test]
fn page_writes_survive_a_profile_restart_with_exact_code_units() {
    let profile = Temp::new("script");
    let listener = server();
    let probe = r#"localStorage.getItem('\ud800\0')==='\udc02\0x' &&
        localStorage.getItem('')==='' && localStorage.length===2"#;
    let mut client = profile.open();
    let tab = &client.initial();
    local_page(&mut client, tab, &listener, "<p>save</p>");
    client.eval(tab, r#"localStorage.setItem('\ud800\0','\udc02\0x');localStorage.setItem('','')"#);
    assert_eq!(client.eval(tab, probe)["value"], true);
    client.close();

    let mut client = profile.open();
    let tab = &client.initial();
    local_page(&mut client, tab, &listener, "<p>load</p>");
    assert_eq!(client.eval(tab, probe)["value"], true);
    client.eval(tab, "localStorage.clear()");
    assert_eq!(items(&mut client, tab, &storage_id(&listener)), json!([]));
    client.close();
}

#[test]
fn opaque_document_storage_access_throws_without_ending_the_turn() {
    let mut client = Client::open();
    let tab = &client.initial();
    for url in ["about:blank", "data:text/html,<body>opaque"] {
        client.call(tab, "Page.navigate", json!({"url":url}));
        assert_eq!(client.eval(tab, "try{localStorage; 'no error'}catch(e){e.name+'|'+e.code}")["value"],
            "SecurityError|18");
        assert_eq!(client.eval(tab, "document.title")["value"], "");
    }
    client.close();
}

#[test]
fn page_write_at_the_shared_quota_is_atomic_and_catchable() {
    let listener = server();
    let id = storage_id(&listener);
    let mut client = Client::open();
    let tab = &client.initial();
    local_page(&mut client, tab, &listener, "<p>limit</p>");
    client.call(tab, SET, json!({"storageId":id,"key":"k","value":"x".repeat(5242878)}));
    assert_eq!(client.eval(tab, "localStorage.getItem('k').length")["value"], 5242878);
    assert_eq!(client.eval(tab, "localStorage.setItem('y','');localStorage.length")["value"], 2);
    client.call(tab, "DOMStorage.enable", json!({}));
    let before = client.events.len();
    assert_eq!(client.eval(tab, "try{localStorage.setItem('y','z');'no error'}catch(e){e.name+'|'+e.code}")["value"],
        "QuotaExceededError|22");
    assert_eq!(client.eval(tab, "localStorage.getItem('y')")["value"], "");
    assert!(!client.events[before..].iter().any(|event|
        event["method"].as_str().unwrap().starts_with("DOMStorage.")));
    client.eval(tab, "localStorage.removeItem('k');localStorage.setItem('y','z')");
    assert_eq!(items(&mut client, tab, &id), json!([["y","z"]]));
    client.close();
}

#[test]
fn an_aborted_storage_turn_cannot_write_during_a_later_command() {
    let listener = server();
    let id = storage_id(&listener);
    let mut client = Client::open();
    let page = &client.initial();
    local_page(&mut client, page, &listener, "<p>limit</p>");
    client.call(page, SET, json!({"storageId":id,"key":"k","value":"x".repeat(5242879)}));
    client.eval(page, "let oversized=localStorage.getItem('k')+'xx';localStorage.clear()");
    let enqueue = "queueMicrotask(()=>localStorage.setItem('late','write'))";
    for expression in [
        format!("{enqueue};localStorage.getItem(oversized)"),
        format!("({{get key(){{{enqueue};return localStorage.getItem(oversized)}}}})"),
        format!("queueMicrotask(()=>localStorage.removeItem(oversized));{enqueue}"),
        format!("{enqueue};document.cookie=oversized"),
    ] {
        let stopped = client.request(page, "Runtime.evaluate", json!({
            "expression":expression, "returnByValue":true
        }));
        assert_eq!(stopped["error"]["code"], -32000, "{expression}: {stopped}");
        assert_eq!(stopped["error"]["message"], "page resource limit exceeded", "{expression}: {stopped}");
        assert_eq!(items(&mut client, page, &id), json!([]));
        assert_eq!(client.eval(page, "1+1")["value"], 2);
        assert_eq!(items(&mut client, page, &id), json!([]), "{expression}");
    }
    let caught = format!("{enqueue};try{{localStorage.setItem('k',oversized)}}catch(e){{e.name}}");
    assert_eq!(client.eval(page, &caught)["value"], "QuotaExceededError");
    assert_eq!(items(&mut client, page, &id), json!([["late","write"]]));
    client.close();
}
