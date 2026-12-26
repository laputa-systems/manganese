use std::cell::{Cell, RefCell};
use std::ptr;

use html5ever::{Parser, TokenizerResult, parse_document};
use html5ever::buffer_queue::BufferQueue;
use js_engine::{Args, Context, Goal, JsResult, Value, evaluate, method};

use crate::bridge::{Bridge, Rejection, Result};
use crate::lady;
use crate::sink::{Arena, Id, Kind, Sink};

enum Driver {
    Ladybird(RefCell<lady::Parser>),
    Html5ever(Parser<Sink>),
}

struct Document<'a> {
    cx: &'a Context,
    dom: RefCell<Bridge<'a>>,
    driver: Driver,
    scripts: Cell<usize>,
}

thread_local! {
    static DOCUMENT: Cell<*const ()> = const { Cell::new(ptr::null()) };
}

struct Reset;

impl Drop for Reset {
    fn drop(&mut self) { DOCUMENT.set(ptr::null()); }
}

fn write(cx: &Context, args: Args<'_>) -> JsResult<Value> {
    let raw = DOCUMENT.get();
    if raw.is_null() || args.count() != 1 { return Err(cx.type_error("expected one fixture string")); }
    let text = cx.with_str(cx.to_string(args.get(0))?, String::from_utf16)?
        .map_err(|_| cx.type_error("invalid fixture text"))?;
    // SAFETY: run installs a shared reference on this thread only. Reset clears
    // the slot before its stack frame ends, also on unwind. Parser and tree
    // borrows end before any script executes, including a nested write.
    let document = unsafe { &*raw.cast::<Document<'_>>() };
    assert!(ptr::eq(cx, document.cx));
    document.feed(Some(&text)).map_err(|reason| cx.type_error(reason.label()))?;
    Ok(Value::undefined())
}

fn eval(cx: &Context, text: &str) -> Value {
    let units: Vec<_> = text.encode_utf16().collect();
    evaluate(cx, &units, Goal::Script).unwrap_or_else(|error| panic!("{text:?}: {error:?}"))
}

impl Document<'_> {
    fn publish(&self, arena: &Arena, script: Option<Id>, end: bool) -> Result<Option<String>> {
        self.dom.borrow_mut().project(arena, end)?;
        let Some(script) = script else { return Ok(None); };
        let mut source = String::new();
        for &child in &arena.nodes[script].children {
            if let Kind::Text(text) = &arena.nodes[child].data { source.push_str(text); }
        }
        Ok(Some(source))
    }

    fn feed(&self, inserted: Option<&str>) -> Result<()> {
        let nested = inserted.is_some();
        let input = BufferQueue::default();
        if let Some(text) = inserted {
            match &self.driver {
                Driver::Ladybird(parser) => parser.borrow_mut().insert(text),
                Driver::Html5ever(_) => input.push_back(text.into()),
            }
        }
        loop {
            let script = match &self.driver {
                Driver::Ladybird(parser) => {
                    let mut parser = parser.borrow_mut();
                    let id = parser.next(nested);
                    if nested && id.is_none() { parser.restore(); }
                    self.publish(&parser.host.0.borrow(), id, !nested && id.is_none())?
                }
                Driver::Html5ever(parser) => {
                    let queue = if nested { &input } else { &parser.input_buffer };
                    let id = match parser.tokenizer.feed(queue) {
                        TokenizerResult::Script(id) => Some(id),
                        TokenizerResult::Done => {
                            if !nested { parser.tokenizer.end(); }
                            None
                        }
                        TokenizerResult::EncodingIndicator(_) => continue,
                    };
                    self.publish(&parser.tokenizer.sink.sink.0.borrow(), id, !nested && id.is_none())?
                }
            };
            let Some(script) = script else { return Ok(()); };
            self.scripts.set(self.scripts.get() + 1);
            if self.scripts.get() > 12 { return Err(Rejection::ScriptBudget); }
            eval(self.cx, &script);
            if !nested { self.cx.run_jobs().unwrap(); }
            self.cx.heap().collect();
        }
    }

    fn run(&self) -> Result<usize> {
        let cx = self.cx;
        js_engine::initialize_standard(cx).unwrap();
        web_api_dom::install(cx, &self.dom.borrow().tree).unwrap();
        let receiver = cx.get(cx.global(), cx.key("document").unwrap()).unwrap();
        cx.install(receiver, &[method("write", 1, write)]).unwrap();
        assert!(DOCUMENT.get().is_null());
        DOCUMENT.set(ptr::from_ref(self).cast());
        let _reset = Reset;
        self.feed(None)?;
        assert_eq!(eval(cx, "check").as_bool(), Some(true));
        let html = web_html::serialize(&self.dom.borrow().tree).unwrap();
        assert!(html.contains("title=\"live\""));
        Ok(self.scripts.get())
    }
}

pub fn test() {
    let early = concat!("<body><p id=a>early</p><script>",
        "var held=document.getElementById('a');",
        "var ok=held!==null && document.getElementById('b')===null;",
        "held.setAttribute('title','live')</script>");
    let late = concat!("<p id=b>late</p><script>",
        "var check=ok && held===document.getElementById('a') && ",
        "held.getAttribute('title')==='live' && document.getElementById('b')!==null</script>");
    let written = concat!("<script>document.write('<i id=w>added</i>');",
        "ok=ok && document.getElementById('w')!==null && document.getElementById('b')===null;",
        "document.write('<b id=v>also</b>');ok=ok && document.getElementById('v')!==null</script>");
    let nested = concat!("<script>var sequence='a';",
        "document.write(\"<script>sequence+='b';document.write('<i id=w>nested</i>')<\\/script>\");",
        "sequence+='c';ok=ok && sequence==='abc' && document.getElementById('w')!==null</script>");
    let foster = "<table id=t><script>var seen=document.getElementById('t')</script>outside<tr><td>x</table>";
    for bird in [false, true] {
        for (label, middle, expected) in [
            ("checkpoint", "", Ok(2)), ("write", written, Ok(3)), ("nested", nested, Ok(4)),
            ("foster", foster, Err(Rejection::PublishedMove)),
        ] {
            let source = format!("{early}{middle}{late}");
            std::thread::Builder::new().stack_size(32 << 20).spawn(move || {
                let cx = Context::new(64 << 20, false).unwrap();
                let driver = if bird {
                    Driver::Ladybird(RefCell::new(lady::Parser::new(&source)))
                } else {
                    let parser = parse_document(Sink::default(), Default::default());
                    parser.input_buffer.push_back(source.into());
                    Driver::Html5ever(parser)
                };
                let doc = Document { cx: &cx, driver, dom: RefCell::new(Bridge::new(&cx).unwrap()), scripts: Cell::new(0) };
                let result = doc.run();
                let name = if bird { "Ladybird" } else { "html5ever" };
                println!("{name} {label} {result:?}");
                assert_eq!(result, expected);
                assert_eq!(cx.take_stop(), None);
            }).unwrap().join().unwrap();
        }
    }
}
