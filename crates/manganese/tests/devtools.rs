#[path = "devtools/dom.rs"]
mod dom;
#[path = "devtools/geometry.rs"]
mod geometry;
#[path = "devtools/network.rs"]
mod network;
#[path = "devtools/runtime.rs"]
mod runtime;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};

fn process_fd(id: u32) -> std::os::fd::OwnedFd {
    use rustix::process::{Pid, PidfdFlags, pidfd_open};
    pidfd_open(Pid::from_raw(id as i32).unwrap(), PidfdFlags::empty()).unwrap()
}

fn ready(fd: &std::os::fd::OwnedFd, timeout: Duration) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut events = [PollFd::new(fd, PollFlags::IN)];
    poll(&mut events, Some(&Timespec::try_from(timeout).unwrap())).unwrap() != 0
}

struct Browser(Child);

impl Drop for Browser {
    fn drop(&mut self) {
        if let Err(error) = self.0.kill() { eprintln!("browser cleanup: {error}"); }
        if let Err(error) = self.0.wait() { eprintln!("browser wait: {error}"); }
    }
}

struct Client {
    browser: Browser,
    address: String,
    socket: BufReader<TcpStream>,
    next: i32,
    events: Vec<Value>,
}

impl Client {
    fn open() -> Self { Self::open_with(&[]) }

    fn open_with(extra: &[&std::ffi::OsStr]) -> Self {
        let mut browser = Browser(Command::new(env!("CARGO_BIN_EXE_manganese"))
            .args(["--headless", "--remote-debugging-address=127.0.0.1", "--remote-debugging-port", "0"])
            .args(extra).arg("about:blank")
            .stdin(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap());
        let mut line = String::new();
        BufReader::new(browser.0.stderr.as_mut().unwrap()).read_line(&mut line).unwrap();
        let url = line.trim().strip_prefix("DevTools listening on ws://").unwrap_or_else(|| panic!("{line}"));
        let socket = Self::connect(url);
        Self { browser, address: url.to_owned(), socket, next: 1, events: Vec::new() }
    }

    fn connect(url: &str) -> BufReader<TcpStream> {
        let (authority, path) = url.split_once('/').unwrap();
        assert!(authority.starts_with("127.0.0.1:"));
        let mut stream = TcpStream::connect(authority).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(6))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(6))).unwrap();
        write!(stream, "GET /{path} HTTP/1.1\r\nHost: {authority}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").unwrap();
        let mut socket = BufReader::new(stream);
        let mut header = String::new();
        while !header.ends_with("\r\n\r\n") {
            assert_ne!(socket.read_line(&mut header).unwrap(), 0);
        }
        assert!(header.starts_with("HTTP/1.1 101"), "{header}");
        socket
    }

    fn send(&mut self, payload: &[u8]) {
        let mut frame = vec![0x81];
        match payload.len() {
            len @ 0..126 => frame.push(0x80 | len as u8),
            len @ 126..=65535 => {
                frame.push(0xfe);
                frame.extend_from_slice(&(len as u16).to_be_bytes());
            }
            len => {
                frame.push(0xff);
                frame.extend_from_slice(&(len as u64).to_be_bytes());
            }
        }
        let mask = [0x31, 0x54, 0x41, 0x59];
        frame.extend_from_slice(&mask);
        frame.extend(payload.iter().enumerate().map(|(i, byte)| byte ^ mask[i % 4]));
        self.socket.get_mut().write_all(&frame).unwrap();
    }

    fn bytes<const N: usize>(&mut self) -> [u8; N] {
        let mut data = [0; N];
        self.socket.read_exact(&mut data).unwrap();
        data
    }

    fn receive(&mut self) -> Vec<u8> {
        let [opcode, length] = self.bytes();
        assert_eq!(opcode, 0x81);
        let size = match length {
            126 => usize::from(u16::from_be_bytes(self.bytes())),
            127 => usize::try_from(u64::from_be_bytes(self.bytes())).unwrap(),
            other => usize::from(other),
        };
        assert!(size < 64 << 20);
        let mut payload = vec![0; size];
        self.socket.read_exact(&mut payload).unwrap();
        payload
    }

    fn request(&mut self, session: &str, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        let mut message = json!({"id":id,"method":method,"params":params});
        if !session.is_empty() { message["sessionId"] = json!(session); }
        self.send(&serde_json::to_vec(&message).unwrap());
        loop {
            let reply: Value = serde_json::from_slice(&self.receive()).unwrap();
            if reply["id"] == id {
                if !session.is_empty() { assert_eq!(reply["sessionId"], session); }
                return reply;
            }
            assert!(reply["method"].is_string(), "{reply}");
            self.events.push(reply);
        }
    }

    fn call(&mut self, session: &str, method: &str, params: Value) -> Value {
        let mut response = self.request(session, method, params);
        assert!(response["result"].is_object(), "{method}: {response}");
        response["result"].take()
    }

    fn attach(&mut self, target: &Value) -> String {
        let result = self.call("", "Target.attachToTarget", json!({"targetId":target,"flatten":true}));
        result["sessionId"].as_str().unwrap().to_owned()
    }

    fn initial(&mut self) -> String {
        let targets = self.call("", "Target.getTargets", json!({}));
        let targets = targets["targetInfos"].as_array().unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0]["url"], "about:blank");
        self.attach(&targets[0]["targetId"])
    }

    fn eval(&mut self, session: &str, expression: &str) -> Value {
        let mut result = self.call(session, "Runtime.evaluate", json!({"expression":expression,"returnByValue":true}));
        assert!(result.get("exceptionDetails").is_none(), "{expression}: {result}");
        result["result"].take()
    }

    fn close(mut self) {
        self.call("", "Browser.close", json!({}));
        assert!(ready(&process_fd(self.browser.0.id()), Duration::from_secs(3)), "Browser.close did not stop browser");
        assert!(self.browser.0.wait().unwrap().success());
    }
}

const ADD: &str = "Page.addScriptToEvaluateOnNewDocument";
const REMOVE: &str = "Page.removeScriptToEvaluateOnNewDocument";

#[test]
fn document_scripts_run_before_parser_tokens_and_reload_scripts_are_transient() {
    let mut client = Client::open();
    let session = &client.initial();
    for (index, source) in [
        "var firstAgent=navigator.userAgent;var order = document.body===null && document.documentElement===null ? 'start':'current';\
            queueMicrotask(()=>order+='P');({})",
        "order+='B'; throw 3",
        "order+='C'; document",
    ].iter().enumerate() {
        let result = client.call(session, ADD, json!({"source":source,"runImmediately":true}));
        assert_eq!(result["identifier"], (index + 1).to_string());
    }
    assert_eq!(client.eval(session, "order")["value"], "currentPBC");
    let nav = client.call(session, "Page.navigate", json!({"url":"data:text/html,<body><script>order+='I'</script>"}));
    assert!(nav["loaderId"].is_string(), "{nav}");
    assert_eq!(client.eval(session, "order")["value"], "startPBCI");
    assert_eq!(client.eval(session, "firstAgent")["value"], devtools_endpoint::launch::HEADLESS_USER_AGENT);
    client.call(session, REMOVE, json!({"identifier":"2"}));
    assert!(client.request(session, REMOVE, json!({"identifier":"2"}))["error"].is_object());
    client.call(session, "Page.reload", json!({"scriptToEvaluateOnLoad":"order+='R'"}));
    assert_eq!(client.eval(session, "order")["value"], "startPCRI");
    client.call(session, "Page.reload", json!({}));
    assert_eq!(client.eval(session, "order")["value"], "startPCI");
    assert_eq!(client.call(session, ADD, json!({"source":"order+='D'"}))["identifier"], "4");
    assert_eq!(client.eval(session, "order")["value"], "startPCI");
    client.close();
}

#[test]
fn script_ownership_and_byte_limit_span_only_live_sessions_on_one_target() {
    let mut client = Client::open();
    let session = &client.initial();
    let targets = client.call("", "Target.getTargets", json!({}));
    let other = &client.attach(&targets["targetInfos"][0]["targetId"]);
    for invalid in [
        json!({"source":"throw 3","includeCommandLineAPI":true}),
        json!({"source":"throw 3","worldName":"private"}),
        json!({"source":" ".repeat((1 << 19) + 1)}),
    ] {
        let reply = client.request(session, ADD, invalid);
        assert!(reply["error"].is_object(), "{reply}");
    }
    let unsupported = client.request(other, ADD, json!({"source":"document.title = 'unsupported'", "runImmediately":true}));
    assert_eq!(unsupported["error"]["code"], -32000, "{unsupported}");
    let large = json!({"source":" ".repeat(1 << 19)});
    assert_eq!(client.call(session, ADD, large)["identifier"], "1");
    assert!(client.request(other, ADD, json!({"source":"1"}))["error"].is_object());
    assert!(client.request(other, REMOVE, json!({"identifier":"1"}))["error"].is_object());
    client.call(session, REMOVE, json!({"identifier":"1"}));
    let script = "var assigned = 'second'";
    assert_eq!(client.call(other, ADD, json!({"source":script}))["identifier"], "2");
    client.call(session, "Page.reload", json!({}));
    assert_eq!(client.eval(session, "assigned")["value"], "second");
    client.call("", "Target.detachFromTarget", json!({"sessionId":other}));
    client.call(session, "Page.reload", json!({}));
    assert_eq!(client.eval(session, "typeof assigned")["value"], "undefined");
    client.close();
}

#[test]
fn reload_and_registration_share_one_count_and_utf16_byte_limit() {
    let mut client = Client::open();
    let session = &client.initial();
    let reload = json!({"scriptToEvaluateOnLoad":"var ok = true"});
    let source = format!("//{}", "界".repeat((1 << 19) - 2));
    let full = client.call(session, ADD, json!({"source":source}));
    assert_eq!(client.request(session, "Page.reload", reload.clone())["error"]["code"], -32602);
    client.call(session, REMOVE, full);
    for _ in 0..128 { client.call(session, ADD, json!({"source":""})); }
    assert_eq!(client.request(session, ADD, json!({"source":""}))["error"]["code"], -32602);
    assert_eq!(client.request(session, "Page.reload", reload.clone())["error"]["code"], -32602);
    client.call(session, REMOVE, json!({"identifier":"2"}));
    client.call(session, "Page.reload", reload);
    assert_eq!(client.eval(session, "ok")["value"], true);
    client.close();
}

#[test]
fn a_dom_exception_is_catchable_without_losing_the_live_document() {
    let mut client = Client::open();
    let session = &client.initial();
    let read = client.eval(session, concat!(
        "let box = document.body; box.id = 'before'; let caught = '';",
        "try { box.setAttribute('bad name','value') } catch(e) {",
        "if(e instanceof DOMException) caught = e.name + ':' + e.code }",
        "caught + ':' + box.id"
    ));
    assert_eq!(read["value"], "InvalidCharacterError:5:before");
    assert_eq!(client.eval(session, "document.querySelector('#before') === box")["value"], true);
    client.close();
}

#[test]
fn script_results_distinguish_empty_completion_from_undefined() {
    let mut client = Client::open();
    let tab = &client.initial();
    let undefined = json!({"type":"undefined"});
    assert_eq!(client.eval(tab, "var a=42;"), undefined);
    assert_eq!(client.eval(tab, "4; var b=3;"), json!({"type":"number","value":4,"description":"4"}));
    assert_eq!(client.eval(tab, "var held=navigator, defaults=held.languages"), undefined);
    assert_eq!(client.eval(tab, "held===navigator && defaults.length===2")["value"], true);
    assert_eq!(client.eval(tab, "let c=23"), undefined);
    assert_eq!(client.eval(tab, "10; if(false){5;}"), undefined);
    assert_eq!(client.eval(tab, "a+b+c")["value"], 68);
    client.close();
}

#[test]
fn evaluation_copies_a_bounded_snapshot_after_the_job_checkpoint() {
    let mut client = Client::open();
    let page = &client.initial();
    let copy = client.eval(page, r#"
        var evaluations = 0, reads = 0, state = '';
        function observe() {
            evaluations++;
            let shared = {label: 'hi💎', missing: undefined};
            queueMicrotask(() => state += 'turn');
            return {get first() {
                reads++;
                queueMicrotask(() => state += 'getter');
                return state;
            }, get second() { return state; }, nested: [3.5, true, shared, shared, , undefined, -0, NaN, Infinity],
            toJSON() { return 42; }};
        }
        observe()
    "#);
    assert_eq!(copy, json!({"type":"object","value":{
        "first":"turn","second":"turn","nested":[3.5,true,{"label":"hi💎"},{"label":"hi💎"},null,null,0,null,null],
        "toJSON":{}
    }}));
    assert_eq!(client.eval(page, "[evaluations,reads,state]")["value"], json!([1,1,"turngetter"]));
    let wrong = client.request(page, "Runtime.evaluate", json!({"expression":"observe()","returnByValue":"yes"}));
    assert_eq!(wrong["error"]["code"], -32602);
    for options in [json!({"expression":"observe()"}), json!({"expression":"observe()","returnByValue":false})] {
        assert_eq!(client.request(page, "Runtime.evaluate", options)["error"]["code"], -32000);
    }
    assert_eq!(client.eval(page, "[evaluations,reads]")["value"], json!([3,1]));
    client.close();
}

#[test]
fn bigint_results_keep_all_digits_in_both_evaluation_modes() {
    let mut client = Client::open();
    let page = &client.initial();
    for (expression, expected) in [
        ("0n", "0n"),
        ("-0n", "0n"),
        ("9007199254740993n + 2n", "9007199254740995n"),
        ("-1234567890123456789012345678901234567890n", "-1234567890123456789012345678901234567890n"),
        ("1n << 128n", "340282366920938463463374607431768211456n"),
    ] {
        let value = json!({"type":"bigint","unserializableValue":expected,"description":expected});
        for by_value in [false, true] {
            let result = client.call(page, "Runtime.evaluate", json!({"expression":expression,"returnByValue":by_value}));
            assert_eq!(result["result"], value, "{expression}");
            let thrown = client.call(page, "Runtime.evaluate", json!({
                "expression":format!("throw {expression}"),"returnByValue":by_value
            }));
            assert_eq!(thrown["result"], value);
            assert_eq!(thrown["exceptionDetails"]["exception"], value);
        }
    }
    client.close();
}

#[test]
fn evaluation_copy_errors_do_not_poison_the_session() {
    let mut client = Client::open();
    let page = &client.initial();
    for (expression, code, message) in [
        ("var x={};x.circular=x;x", -32000, "Object reference chain is too long"),
        ("({get a(){queueMicrotask(()=>x.ran=true);throw 7}})", -32603, "Internal error"),
        ("({n:1n})", -32000, "Object couldn't be returned by value"),
    ] {
        let reply = client.request(page, "Runtime.evaluate", json!({"expression":expression,"returnByValue":true}));
        assert_eq!(reply["error"], json!({"code":code,"message":message}), "{expression}: {reply}");
    }
    client.call(page, "HeapProfiler.collectGarbage", json!({}));
    assert_eq!(client.eval(page, "({ran:x.ran,ok:x===x.circular})")["value"], json!({"ran":true,"ok":true}));
    let thrown = client.call(page, "Runtime.evaluate", json!({"expression":"throw 7","returnByValue":true}));
    assert_eq!(thrown["exceptionDetails"]["exception"]["value"], 7);
    client.close();
}

#[test]
fn evaluation_enforces_copy_limits_without_losing_the_page() {
    use web_protocol::{MAX_VALUE_DEPTH, MAX_VALUE_NODES};

    let mut client = Client::open();
    let page = &client.initial();
    let expression = format!("var deep=[];for(var i=1;i<{MAX_VALUE_DEPTH};i++)deep=[deep];deep");
    let deep = client.eval(page, &expression);
    let mut leaf = &deep["value"];
    for _ in 1..MAX_VALUE_DEPTH {
        assert_eq!(leaf.as_array().unwrap().len(), 1);
        leaf = &leaf[0];
    }
    assert_eq!(leaf, &json!([]));
    let sparse = client.eval(page, &format!("var sparse=[];sparse.length={};sparse", MAX_VALUE_NODES - 1));
    let entries = sparse["value"].as_array().unwrap();
    assert_eq!(entries.len(), MAX_VALUE_NODES - 1);
    assert!(entries.iter().all(Value::is_null));
    for (source, message) in [
        ("[deep]", "Object reference chain is too long"),
        ("sparse.length++;sparse", "Object couldn't be returned by value"),
    ] {
        let reply = client.request(page, "Runtime.evaluate", json!({"expression":source,"returnByValue":true}));
        assert_eq!(reply["error"], json!({"code":-32000,"message":message}));
    }
    assert_eq!(client.eval(page, "sparse.length")["value"], MAX_VALUE_NODES);
    client.close();
}

#[test]
fn evaluation_copies_utf16_member_names_and_values_in_own_key_order() {
    let mut client = Client::open();
    let page = &client.initial();
    client.send(&serde_json::to_vec(&json!({
        "id":client.next, "method":"Runtime.evaluate", "sessionId":page,
        "params":{"expression":r#"({z:1,["__proto__"]:2,["\ud800x"]:"\udf03",a:"\0"})"#,"returnByValue":true}
    })).unwrap());
    let text = String::from_utf8(client.receive()).unwrap();
    assert!(text.to_ascii_lowercase().contains(r#""value":{"z":1,"__proto__":2,"\ud800x":"\udf03","a":"\u0000"}"#), "{text}");
    client.next += 1;
    client.close();
}

#[test]
fn page_identity_jobs_and_primitives_survive_across_commands() {
    let mut client = Client::open();
    let version = client.call("", "Browser.getVersion", json!({}));
    client.call("", "Target.setDiscoverTargets", json!({"discover":true}));
    assert_eq!(version["jsVersion"], "Vanadium");
    assert_eq!(version["product"], concat!("Manganese/", env!("CARGO_PKG_VERSION")));
    let session = &client.initial();
    assert_eq!(version["userAgent"], devtools_endpoint::launch::HEADLESS_USER_AGENT);
    assert_eq!(client.eval(session, "navigator.userAgent")["value"], version["userAgent"]);
    assert_eq!(client.eval(session, concat!(
        "navigator===window.navigator && navigator.platform==='Linux x86_64' && navigator.language==='en-US' && ",
        "navigator.languages.length===2 && navigator.languages[0]==='en-US' && navigator.languages[1]==='en'"
    ))["value"], true);
    client.call(session, "Runtime.enable", json!({}));
    let context = client.events.iter().find(|e| e["method"] == "Runtime.executionContextCreated").unwrap();
    let initial_id = context["params"]["context"]["id"].clone();
    assert!(initial_id.is_number());
    assert_eq!(client.eval(session, "let x=39; queueMicrotask(()=> x+=3); void 0"), json!({"type":"undefined"}));
    assert_eq!(client.eval(session, "x")["value"], 42);
    assert_eq!(client.eval(session, "null")["subtype"], "null");
    assert_eq!(client.eval(session, "this===window && globalThis===window")["value"], true);
    assert_eq!(client.eval(session, r#"'a\u0000💎'"#)["value"], "a\0💎");
    for source in ["-0", "NaN", "Infinity", "-Infinity"] {
        assert_eq!(client.eval(session, source)["unserializableValue"], source);
    }
    let err = client.call(session, "Runtime.evaluate", json!({"expression":"throw 7"}));
    assert_eq!(err["exceptionDetails"]["executionContextId"], initial_id);
    assert_eq!(err["result"]["value"], 7);
    assert_eq!(err["result"], err["exceptionDetails"]["exception"]);
    let other = client.call(session, "Runtime.evaluate", json!({"expression":"throw 'a💎'"}));
    assert_eq!(other["result"]["value"], "a💎");
    assert_ne!(err["exceptionDetails"]["exceptionId"], other["exceptionDetails"]["exceptionId"]);
    let syntax = client.call(session, "Runtime.evaluate", json!({"expression":"let ="}));
    assert_eq!(syntax["exceptionDetails"]["text"], "Uncaught");
    assert_eq!(syntax["result"], json!({"type":"undefined"}));
    assert_eq!(client.eval(session, "x")["value"], 42);
    let nav = client.call(session, "Page.navigate", json!({"url":"data:text/html,<title>Example</title><div id=box>ok</div>"}));
    assert!(nav["loaderId"].is_string(), "{nav}");
    assert_eq!(client.eval(session, "typeof x")["value"], "undefined");
    assert_eq!(client.eval(session, "document.getElementById('box').textContent")["value"], "ok");
    assert_eq!(client.eval(session, "document.title")["value"], "Example");
    assert!(client.events.iter().any(|event| event["method"] == "Runtime.executionContextsCleared"));
    let stale = client.request(session, "Runtime.evaluate", json!({"expression":"1","contextId":initial_id}));
    assert_eq!(stale["error"]["code"], -32000);
    let nav = client.call(session, "Page.navigate", json!({
        "url":"data:text/html,<title>Actual</title><script>let reads = 0; Object.defineProperty(document, 'title', {get() { reads++; return 'Fake' }})</script>"
    }));
    assert!(nav["loaderId"].is_string(), "{nav}");
    assert_eq!(client.eval(session, "reads")["value"], 0);
    assert_eq!(client.eval(session, "document.title")["value"], "Fake");
    assert_eq!(client.eval(session, "reads")["value"], 1);
    let targets = client.call("", "Target.getTargets", json!({}));
    assert_eq!(targets["targetInfos"][0]["title"], "Actual");
    assert!(client.events.iter().any(|event| event["method"] == "Target.targetInfoChanged"
        && event["params"]["targetInfo"]["title"] == "Actual"));
    client.close();
}

#[test]
fn independent_targets_keep_their_realms_and_paint_the_live_tree() {
    let mut client = Client::open();
    let first = &client.initial();
    assert_eq!(client.eval(first, "let value=42; value")["value"], 42);
    let created = client.call("", "Target.createTarget", json!({"url":"about:blank"}));
    let second = &client.attach(&created["targetId"]);
    let html = format!(concat!(
        "<style>body{{margin:0}}.lit{{background:red}}</style>",
        "<div id=box style='height:4px;{}'></div><script>",
        "let value = document.getElementById('box'); value.className = 'lit'",
        "</script>"
    ), " ".repeat(300_000));
    let url = format!("data:text/html;base64,{}", base64::engine::general_purpose::STANDARD.encode(&html));
    client.call(second, "Emulation.setDeviceMetricsOverride", json!({
        "width":8,"height":4,"mobile":false,"deviceScaleFactor":1
    }));
    let navigation = client.call(second, "Page.navigate", json!({"url":url}));
    assert!(navigation["loaderId"].is_string(), "{navigation}");
    assert_eq!(client.eval(second, "value === document.getElementById('box')")["value"], true);
    let red = client.call(second, "Page.captureScreenshot", json!({"format":"png"}));
    assert_eq!(red, client.call(second, "Page.captureScreenshot", json!({})));
    assert_eq!(client.eval(second, "value.className=''")["value"], "");
    let white = client.call(second, "Page.captureScreenshot", json!({}));
    assert_ne!(red["data"], white["data"]);
    assert_eq!(client.eval(first, "value")["value"], 42);
    assert_eq!(client.call("", "Target.closeTarget", json!({"targetId":created["targetId"]}))["success"], true);
    assert_eq!(client.eval(first, "value")["value"], 42);
    client.close();
}

fn busy_page(client: &mut Client, session: &str) -> u32 {
    use std::fs;
    let browser = client.browser.0.id();
    let children = fs::read_to_string(format!("/proc/{browser}/task/{browser}/children")).unwrap();
    let page: u32 = children.trim().parse().unwrap();
    let tasks = fs::read_dir(format!("/proc/{page}/task")).unwrap();
    let mut threads = 0;
    for thread in tasks {
        let status = fs::read_to_string(thread.unwrap().path().join("status")).unwrap();
        assert!(status.lines().any(|line| line == "Seccomp:\t2"));
        assert!(status.lines().any(|line| line == "NoNewPrivs:\t1"));
        threads += 1;
    }
    assert_eq!(threads, 2);
    let ticks = || {
        let stat = fs::read_to_string(format!("/proc/{page}/stat")).unwrap();
        stat.rsplit_once(')').unwrap().1.split_whitespace().nth(11).unwrap().parse::<u64>().unwrap()
    };
    let fd = process_fd(page);
    let before = ticks();
    client.send(&serde_json::to_vec(&json!({
        "id":client.next, "method":"Runtime.evaluate", "sessionId":session,
        "params":{"expression":"while (true) {}"}
    })).unwrap());
    let deadline = Instant::now() + Duration::from_secs(4);
    while ticks() <= before + 2 {
        assert!(Instant::now() < deadline, "page did not enter the loop");
        assert!(!ready(&fd, Duration::from_millis(10)), "page exited during evaluation");
    }
    page
}

#[test]
fn abrupt_browser_exit_cannot_orphan_a_busy_page() {
    use rustix::process::{Pid, Signal, WaitOptions, pidfd_send_signal, set_child_subreaper, waitpid};
    if std::env::var_os("MANGANESE_SUBREAPER").is_none() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "abrupt_browser_exit_cannot_orphan_a_busy_page"])
            .env("MANGANESE_SUBREAPER", "1").status().unwrap();
        assert!(status.success());
        return;
    }
    set_child_subreaper(Pid::from_raw(1)).unwrap();
    let mut client = Client::open();
    let session = client.initial();
    let page = busy_page(&mut client, &session);
    let fd = process_fd(page);
    client.browser.0.kill().unwrap();
    client.browser.0.wait().unwrap();
    let exited = ready(&fd, Duration::from_secs(3));
    if !exited { pidfd_send_signal(&fd, Signal::KILL).unwrap(); }
    let (_, status) = waitpid(Pid::from_raw(page as i32), WaitOptions::empty()).unwrap().unwrap();
    assert!(exited, "page was still running after browser death");
    assert_eq!(status.terminating_signal(), Some(libc::SIGKILL));
}

#[test]
fn browser_close_preempts_a_busy_page_from_another_connection() {
    let mut client = Client::open();
    let session = client.initial();
    let page = busy_page(&mut client, &session);
    let control = Client::connect(&client.address);
    let _busy_connection = std::mem::replace(&mut client.socket, control);
    client.close();
    assert_eq!(std::fs::metadata(format!("/proc/{page}")).unwrap_err().kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn interrupt_a_busy_page_and_reap_both_filtered_threads() {
    use std::fs;
    use std::os::unix::process::ExitStatusExt;
    use rustix::process::{Pid, Signal, kill_process};

    let mut client = Client::open();
    let session = client.initial();
    let browser = client.browser.0.id();
    let page = busy_page(&mut client, &session);
    kill_process(Pid::from_raw(browser as i32).unwrap(), Signal::INT).unwrap();
    assert!(ready(&process_fd(browser), Duration::from_secs(3)), "browser did not handle interrupt");
    assert_eq!(client.browser.0.wait().unwrap().signal(), Some(libc::SIGINT));
    assert_eq!(fs::metadata(format!("/proc/{page}")).unwrap_err().kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn navigation_changes_the_frame_and_screenshot_and_failure_keeps_the_page() {
    let mut client = Client::open();
    let session = &client.initial();
    client.call(session, "Page.enable", json!({}));
    client.call(session, "Emulation.setDeviceMetricsOverride", json!({
        "width":64, "height":24, "deviceScaleFactor":1, "mobile":false
    }));
    let html = "<!doctype html><style>body{margin:0}div{width:37px;height:16px;background:lime}</style><div id=t></div>";
    let url = format!("data:text/html;base64,{}", base64::engine::general_purpose::STANDARD.encode(html));
    let nav = client.call(session, "Page.navigate", json!({"url":url}));
    let tree = client.call(session, "Page.getFrameTree", json!({}));
    assert_eq!(tree["frameTree"]["frame"]["url"], url);
    let targets = client.call("", "Target.getTargets", json!({}));
    assert_eq!(targets["targetInfos"][0]["title"], url);
    assert_eq!(tree["frameTree"]["frame"]["loaderId"], nav["loaderId"]);
    assert!(client.events.iter().any(|event| event["method"] == "Page.loadEventFired"));
    let error = client.call(session, "Page.navigate", json!({"url":"file:///etc/passwd"}));
    assert!(error["errorText"].is_string());
    assert_eq!(client.eval(session, "document.getElementById('t').id")["value"], "t");
    check_pixels(&mut client, session, (64, 24), |x, y| {
        if x < 37 && y < 16 { [0, 255, 0, 255] } else { [255; 4] }
    });
    client.close();
}

fn check_pixels(client: &mut Client, session: &str, size: (u32, u32), expected: impl Fn(usize, u32) -> [u8; 4]) {
    let capture = client.call(session, "Page.captureScreenshot", json!({}));
    check_png(&capture, size, |x, y, pixel| assert_eq!(pixel, expected(x, y), "{x},{y}"));
}

fn check_png(capture: &Value, size: (u32, u32), check: impl Fn(usize, u32, &[u8])) {
    let png = base64::engine::general_purpose::STANDARD.decode(capture["data"].as_str().unwrap()).unwrap();
    let mut decoder = img_png::Decoder::new(8 << 20);
    decoder.push(&png).unwrap();
    decoder.finish();
    let img_png::Event::Header(info) = decoder.next_event().unwrap() else { panic!("missing header") };
    assert_eq!((info.width, info.height), size);
    for y in 0..size.1 {
        let img_png::Event::Row { data, .. } = decoder.next_event().unwrap() else { panic!("missing row {y}") };
        assert_eq!(data.len(), size.0 as usize * 4);
        for (x, pixel) in data.chunks_exact(4).enumerate() {
            check(x, y, pixel);
        }
    }
}
