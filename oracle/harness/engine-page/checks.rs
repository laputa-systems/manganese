//! Browser-side assertions for the standalone LibWeb probe.
#[cfg(feature = "requests")]
use std::num::NonZeroU64;
use web_protocol::{FromPage, MouseAction, MouseInput, Primitive, ToPage, Utf16};
#[cfg(feature = "requests")]
use web_protocol::{Changes, Identity, NodeKind, RequestState, decode_changes, decode_snapshot};
#[cfg(feature = "local-page")]
use web_protocol::{InspectorValue as Value, ValueFailure, decode_value};

use crate::{Browser, Reply, ResultOf};

impl Browser {
    fn evaluate(&mut self, source: &str, expected: &str) -> ResultOf<()> {
        let source = Utf16::Script.encode(&source.encode_utf16().collect::<Vec<_>>())?;
        let request = ToPage::Evaluate { id: self.next_id, bytes: source.len().try_into()? };
        let response = self.exchange(request, Some(&source))?;
        let (FromPage::Evaluated { value: Primitive::String { .. }, .. }, Some(data)) = response else {
            return Err(format!("unexpected Evaluate reply {:?}", response.0).into());
        };
        let actual = String::from_utf16(&Utf16::String.decode(&data)?)?;
        if actual != expected { return Err(format!("expected {expected:?}, received {actual:?}").into()); }
        println!("Evaluate: {actual:?}");
        Ok(())
    }

    fn check_mouse(&mut self) -> ResultOf<()> {
        self.evaluate(concat!(
            "item.style.cssText='margin:0;position:absolute;left:40px;top:30px;width:80px;height:50px';",
            "let clicks=[]; document.addEventListener('click',e=>{",
            "clicks.push([e.isTrusted,e.target===item,e.clientX,e.clientY].join(':'));",
            "if(e.target===item)item.textContent='clicked';}); 'ready'"), "ready")?;
        for x in [120.0, 50.0] {
            for action in [MouseAction::Move, MouseAction::Press { click_count: 1 }, MouseAction::Release { click_count: 1 }] {
                let input = MouseInput::new(x, 40.0, action)?;
                let request = ToPage::Mouse { id: self.next_id, width: 800, height: 600, input };
                let result = self.exchange(request, None)?;
                if !matches!(result, (FromPage::MouseProcessed { .. }, None)) {
                    return Err(format!("unexpected Mouse reply {:?}", result.0).into());
                }
            }
        }
        self.evaluate("clicks.join('|')+'|'+item.textContent", "true:false:120:40|true:true:50:40|clicked")
    }

    #[cfg(feature = "pixels")]
    fn check_frame(&mut self, color: &str, expected: [u8; 4]) -> ResultOf<()> {
        self.evaluate(&format!("item.style.backgroundColor='{color}'; 'paint'"), "paint")?;
        self.check_pixels(expected).map(|_| ())
    }

    #[cfg(feature = "pixels")]
    fn check_pixels(&mut self, expected: [u8; 4]) -> ResultOf<usize> {
        let request = ToPage::Render { id: self.next_id, width: 800, height: 600 };
        let reply = self.exchange(request, None)?;
        let (FromPage::Frame { .. }, Some(rgba)) = reply else {
            return Err(format!("unexpected Render reply {:?}", reply.0).into());
        };
        for (x, y, value) in [(48, 72, expected), (121, 72, [255; 4])] {
            let index = (y * 800 + x) * 4;
            let pixel = &rgba[index..index + 4];
            if pixel != value { return Err(format!("at ({x},{y}) expected {value:?}, got {pixel:?}").into()); }
        }
        let ink = rgba.chunks_exact(800 * 4).skip(30).take(24)
            .flat_map(|row| row[40 * 4..104 * 4].chunks_exact(4))
            .filter(|pixel| *pixel == [255; 4]).count();
        println!("Frame: {} bytes, foreground {expected:?} on white, {ink} white text pixels", rgba.len());
        Ok(ink)
    }

    pub(super) fn check_document(&mut self, result: Reply) -> ResultOf<()> {
        let (FromPage::Loaded { .. }, Some(dom)) = result else { return Err(format!("unexpected Commit reply {:?}", result.0).into()); };
        if !std::str::from_utf8(&dom)?.contains("<p>first</p>") { return Err("missing initial paragraph".into()); }
        #[cfg(feature = "requests")]
        self.check_identity()?;
        #[cfg(feature = "requests")]
        self.check_tree()?;
        #[cfg(feature = "local-page")]
        self.check_inspection()?;
        self.evaluate("let item = document.querySelector('p'); item.textContent", "first")?;
        self.evaluate("item.style.width = '47px'; item.textContent='λ🪶'", "λ🪶")?;
        self.evaluate("String(item === document.querySelector('p')) + ':' + item.offsetWidth + ':' + item.textContent",
            "true:47:λ🪶")?;
        let response = self.exchange(ToPage::Serialize { id: self.next_id }, None)?;
        let (FromPage::Serialized { .. }, Some(dom)) = response else {
            return Err(format!("unexpected Serialize reply {:?}", response.0).into());
        };
        let text = std::str::from_utf8(&dom)?;
        if !text.contains(">λ🪶</p>") { return Err("lost DOM mutation".into()); }
        println!("Serialize: {text}");
        self.check_mouse()?;
        #[cfg(feature = "requests")]
        self.check_request()?;
        #[cfg(feature = "pixels")]
        {
            self.evaluate("item.textContent=''", "")?;
            self.check_frame("#c8280a", [200, 40, 10, 255])?;
            self.check_frame("#ff000080", [255, 127, 127, 255])?;
            let blue = [5, 172, 222, 255];
            self.check_frame("#05acde", blue)?;
            self.evaluate("item.style.font='20px/24px SerenitySans'; item.style.color='white'; item.textContent='Hello'", "Hello")?;
            let ink = self.check_pixels(blue)?;
            if ink != 163 { return Err(format!("expected 163 solid text pixels, got {ink}").into()); }
            self.evaluate("item.textContent=''", "")?;
            if self.check_pixels(blue)? != 0 { return Err("stale text pixels".into()); }
        }
        Ok(())
    }
}

#[cfg(feature = "requests")]
impl Browser {
    pub(super) fn configure(&mut self) -> ResultOf<()> {
        let identity = Identity::new("Browser/1".into(), "Linux x86_64".into(), vec!["fr-CA".into(), "en".into()])?;
        let ack = self.exchange(ToPage::SetIdentity { id: self.next_id, identity }, None)?;
        if !matches!(ack, (FromPage::IdentitySet { .. }, None)) { return Err("identity rejected".into()); }
        let address = b"http://127.0.0.1:8000/local";
        let request = ToPage::SetAddress { id: self.next_id, bytes: address.len().try_into()? };
        let ack = self.exchange(request, Some(address))?;
        if !matches!(ack, (FromPage::AddressSet { .. }, None)) { return Err("address rejected".into()); }
        Ok(())
    }

    fn check_identity(&mut self) -> ResultOf<()> {
        self.evaluate("document.URL+'|'+navigator.userAgent+'|'+navigator.platform+'|'+navigator.languages.join(',')",
            "http://127.0.0.1:8000/local|Browser/1|Linux x86_64|fr-CA,en")?;
        let (FromPage::Title { .. }, Some(body)) = self.exchange(ToPage::Title { id: self.next_id }, None)? else {
            return Err("no page title".into());
        };
        if String::from_utf16(&Utf16::String.decode(&body)?)? != "local" { return Err("wrong title".into()); }
        Ok(())
    }

    fn pending_get(&mut self, expected: RequestState) -> ResultOf<(FromPage, NonZeroU64)> {
        let (message, body) = self.exchange(ToPage::TakeRequest { id: self.next_id }, None)?;
        let (FromPage::Request { serial, reference, kind: web_protocol::RequestKind::Fetch, .. }, None) = (&message, body) else {
            return Err(format!("expected a pending GET, got {message:?}").into());
        };
        if reference != "/next" { return Err(format!("unexpected request {reference:?}").into()); }
        let serial = *serial;
        if expected == RequestState::Aborted { self.evaluate("xhr.abort(); item.textContent", "aborted")?; }
        let state = self.exchange(ToPage::CheckRequest { id: self.next_id, serial }, None)?;
        if !matches!(state, (FromPage::RequestState { state, .. }, None) if state == expected) {
            return Err(format!("expected {expected:?}, got {:?}", state.0).into());
        }
        Ok((message, serial))
    }

    fn complete(&mut self, request: FromPage, reply: ToPage, body: Option<&[u8]>) -> ResultOf<()> {
        reply.validate_completion(&request)?;
        let result = self.exchange(reply, body)?;
        if !matches!(result, (FromPage::Completed { .. }, None)) {
            return Err(format!("unexpected completion {:?}", result.0).into());
        }
        Ok(())
    }

    fn check_request(&mut self) -> ResultOf<()> {
        self.evaluate(concat!(
            "let xhr; function send(){xhr=new XMLHttpRequest(); xhr.open('GET','/next');",
            "xhr.onload=()=>{item.textContent=xhr.status+':'+xhr.responseText;",
            "queueMicrotask(()=>item.dataset.status=xhr.status)};",
            "xhr.onerror=()=>item.textContent='error';xhr.onabort=()=>item.textContent='aborted';",
            "xhr.send();return item.textContent+':'+xhr.readyState} send()"), "clicked:1")?;
        let (pending, serial) = self.pending_get(RequestState::Live)?;
        self.evaluate("item.textContent+':'+xhr.readyState", "clicked:1")?;
        let body = "live π".as_bytes();
        let reply = ToPage::Response { id: self.next_id, serial, status: 200, bytes: body.len().try_into()? };
        self.complete(pending, reply, Some(body))?;
        self.evaluate("item.textContent+':'+xhr.readyState+':'+item.dataset.status", "200:live π:4:200")?;
        let (FromPage::Serialized { .. }, Some(dom)) = self.exchange(ToPage::Serialize { id: self.next_id }, None)? else {
            return Err("no serialized reply after XHR".into());
        };
        if !std::str::from_utf8(&dom)?.contains(">200:live π</p>") { return Err("lost XHR mutation".into()); }
        self.evaluate("send()", "200:live π:1")?;
        let (pending, serial) = self.pending_get(RequestState::Aborted)?;
        self.complete(pending, ToPage::NetworkError { id: self.next_id, serial }, None)?;
        self.evaluate("send()", "aborted:1")?;
        let (pending, serial) = self.pending_get(RequestState::Live)?;
        self.complete(pending, ToPage::NetworkError { id: self.next_id, serial }, None)?;
        self.evaluate("item.textContent", "error")?;
        let idle = self.exchange(ToPage::TakeRequest { id: self.next_id }, None)?;
        if !matches!(idle, (FromPage::Idle { .. }, None)) { return Err("unexpected queued request".into()); }
        Ok(())
    }
}

#[cfg(feature = "requests")]
impl Browser {
    fn drain(&mut self) -> ResultOf<Changes> {
        let reply = self.exchange(ToPage::DrainChanges { id: self.next_id }, None)?;
        let (FromPage::Changes { .. }, Some(data)) = reply else { return Err("no change state".into()); };
        Ok(decode_changes(&data)?)
    }

    fn check_tree(&mut self) -> ResultOf<()> {
        let reply = self.exchange(ToPage::HeapUsage { id: self.next_id }, None)?;
        let (FromPage::HeapUsage { used, allocated, .. }, None) = reply else { return Err("no heap usage".into()); };
        if used == 0 || used > allocated { return Err("bad heap usage".into()); }
        let counters = self.exchange(ToPage::Counters { id: self.next_id }, None)?;
        let (FromPage::Counters { nodes, listeners: 0, .. }, None) = counters else { return Err("bad counters".into()); };
        let baseline = self.exchange(ToPage::ObserveChanges { id: self.next_id }, None)?;
        let (FromPage::Snapshot { .. }, Some(data)) = baseline else { return Err("no baseline".into()); };
        let before = decode_snapshot(&data)?;
        if before.len() != nodes as usize || self.drain()? != Changes::Batch(Vec::new()) {
            return Err("unstable baseline".into());
        }
        self.evaluate("document.querySelector('p').setAttribute('data-x', 'λ'); 'changed'", "changed")?;
        let reply = self.exchange(ToPage::Snapshot { id: self.next_id }, None)?;
        let (FromPage::Snapshot { .. }, Some(data)) = reply else { return Err("no snapshot".into()); };
        let after = decode_snapshot(&data)?;
        if !before.iter().map(|n| n.key).eq(after.iter().map(|n| n.key))
            || !after.iter().any(|n| matches!(&n.kind, NodeKind::Element { tag, attributes }
                if tag == "p" && attributes == &[("data-x".into(), "λ".into())]))
            || self.drain()? != Changes::Overflow || self.drain()? != Changes::Disabled {
            return Err("missed document change".into());
        }
        self.evaluate("document.querySelector('p').removeAttribute('data-x'); 'restored'", "restored")?;
        println!("Heap: {used}/{allocated} bytes, {nodes} nodes, stable keys and invalidation");
        Ok(())
    }
}

#[cfg(feature = "local-page")]
impl Browser {
    fn by_value(&mut self, script: &str) -> ResultOf<Reply> {
        let text = Utf16::Script.encode(&script.encode_utf16().collect::<Vec<_>>())?;
        let request = ToPage::EvaluateByValue { id: self.next_id, bytes: text.len().try_into()? };
        self.exchange(request, Some(&text))
    }

    fn check_inspection(&mut self) -> ResultOf<()> {
        let response = self.by_value(r#"let n=0; ({b: true, i: ++n, "": null, "\ud800": "\udf00"})"#)?;
        let (FromPage::ByValue { .. }, Some(body)) = response else { return Err("no object".into()); };
        let expected = Value::Object(vec![
            (vec![b'b' as u16], Value::Boolean(true)), (vec![b'i' as u16], Value::Number(1.)),
            (vec![], Value::Null), (vec![0xd800], Value::String(vec![0xdf00])),
        ]);
        if decode_value(&body)? != expected { return Err("wrong object".into()); }
        for script in ["({x: true, get y() { n++; return 0 }})", "new Proxy({}, {ownKeys() {n++;return []}})"] {
            let reply = self.by_value(script)?;
            if !matches!(reply, (FromPage::ValueError { reason: ValueFailure::Unsupported, .. }, None)) {
                return Err("accepted non-data result".into());
            }
        }
        let (FromPage::Evaluated { value: Primitive::Number(bits), .. }, None) = self.by_value("n")?
            else { return Err("missing number".into()); };
        if bits != 1f64.to_bits() { return Err("inspection executed script".into()); }
        println!("ByValue: verified data properties, UTF-16 and single execution");
        Ok(())
    }
}
