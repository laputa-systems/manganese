use std::cell::{Cell, RefCell};
use std::ptr;

use html5ever::{Parser, TokenizerResult, parse_document};
use html5ever::buffer_queue::BufferQueue;
use js_engine::{Args, Context, Goal, JsResult, Value, evaluate, method};

use crate::bridge::{Bridge, Rejection, Result};
use crate::{direct, lady};
use crate::sink::{Arena, Id, Kind, Sink};

enum Driver<'a> {
    Ladybird(RefCell<lady::Parser>, RefCell<Bridge<'a>>),
    Html5ever(Parser<Sink>, RefCell<Bridge<'a>>),
    Direct(RefCell<direct::Live<'a>>),
}

struct Document<'a> {
    cx: &'a Context,
    driver: Driver<'a>,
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
    fn with_tree<T>(&self, read: impl FnOnce(&web_dom::Tree<'_>) -> T) -> T {
        match &self.driver {
            Driver::Ladybird(_, dom) | Driver::Html5ever(_, dom) => read(&dom.borrow().tree),
            Driver::Direct(parser) => read(&parser.borrow().host().borrow().tree),
        }
    }

    fn publish(dom: &RefCell<Bridge<'_>>, arena: &Arena, script: Option<Id>, end: bool) -> Result<Option<String>> {
        dom.borrow_mut().project(arena, end)?;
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
                Driver::Ladybird(parser, _) => parser.borrow_mut().insert(text),
                Driver::Html5ever(..) => input.push_back(text.into()),
                Driver::Direct(parser) => parser.borrow_mut().insert(text),
            }
        }
        loop {
            let script = match &self.driver {
                Driver::Direct(parser) => direct::resume(&mut parser.borrow_mut(), nested)?,
                Driver::Ladybird(parser, dom) => {
                    let mut parser = parser.borrow_mut();
                    let id = parser.next(nested);
                    if nested && id.is_none() { parser.restore(); }
                    Self::publish(dom, &parser.host().0.borrow(), id, !nested && id.is_none())?
                }
                Driver::Html5ever(parser, dom) => {
                    let queue = if nested { &input } else { &parser.input_buffer };
                    let id = match parser.tokenizer.feed(queue) {
                        TokenizerResult::Script(id) => Some(id),
                        TokenizerResult::Done => {
                            if !nested { parser.tokenizer.end(); }
                            None
                        }
                        TokenizerResult::EncodingIndicator(_) => continue,
                    };
                    Self::publish(dom, &parser.tokenizer.sink.sink.0.borrow(), id, !nested && id.is_none())?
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
        self.with_tree(|tree| web_api_dom::install(cx, tree)).unwrap();
        let receiver = cx.get(cx.global(), cx.key("document").unwrap()).unwrap();
        cx.install(receiver, &[method("write", 1, write)]).unwrap();
        assert!(DOCUMENT.get().is_null());
        DOCUMENT.set(ptr::from_ref(self).cast());
        let _reset = Reset;
        self.feed(None)?;
        assert_eq!(eval(cx, "check").as_bool(), Some(true));
        let html = self.with_tree(web_html::serialize).unwrap();
        assert!(html.contains("title=\"live\""));
        Ok(self.scripts.get())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Candidate { Html5ever, Ladybird, Direct }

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
    let published = concat!("<table id=t><script>var seen=document.getElementById('t');",
        "var before=seen.previousSibling;seen.setAttribute('title','saved');",
        "var script=seen.firstChild;var list=seen.parentNode.childNodes;");
    let identity = concat!("ok=ok && seen===document.getElementById('t') && seen.firstChild===script && ",
        "seen.getAttribute('title')==='saved' && list===seen.parentNode.childNodes && ",
        "list.item(list.length-2)===seen && seen.nextSibling.nodeName==='SCRIPT'");
    let foster = format!("{published}</script>outside<tr><td>x</table><script>{identity} && \
        seen.previousSibling.previousSibling===before && seen.previousSibling.nodeValue==='outside'</script>");
    let written_foster = format!("{published}document.write('<div id=f><i>nested</i></div>');\
        var inserted=document.getElementById('f');ok=ok && inserted!==null && inserted===seen.previousSibling && \
        inserted.textContent==='nested' && inserted.previousSibling===before</script><tr><td>x</table>\
        <script>{identity} && inserted===seen.previousSibling</script>");
    for candidate in [Candidate::Html5ever, Candidate::Ladybird, Candidate::Direct] {
        let moved = if candidate == Candidate::Direct { Ok(4) } else { Err(Rejection::PublishedMove) };
        let written_table = (candidate == Candidate::Direct).then_some(("write-foster", written_foster.as_str(), Ok(4)));
        for (label, middle, expected) in [
            ("checkpoint", "", Ok(2)), ("write", written, Ok(3)), ("nested", nested, Ok(4)),
            ("foster", foster.as_str(), moved),
        ].into_iter().chain(written_table) {
            let source = format!("{early}{middle}{late}");
            std::thread::Builder::new().stack_size(32 << 20).spawn(move || {
                let cx = Context::new(64 << 20, false).unwrap();
                let bridge = || RefCell::new(Bridge::new(&cx).unwrap());
                let driver = match candidate {
                    Candidate::Direct => Driver::Direct(RefCell::new(direct::new(&cx, &source).unwrap())),
                    Candidate::Ladybird => Driver::Ladybird(RefCell::new(lady::Parser::new(&source)), bridge()),
                    Candidate::Html5ever => {
                        let parser = parse_document(Sink::default(), Default::default());
                        parser.input_buffer.push_back(source.into());
                        Driver::Html5ever(parser, bridge())
                    }
                };
                let doc = Document { cx: &cx, driver, scripts: Cell::new(0) };
                let result = doc.run();
                println!("{candidate:?} {label} {result:?}");
                assert_eq!(result, expected, "{candidate:?} {label}");
                assert_eq!(cx.take_stop(), None);
            }).unwrap().join().unwrap();
        }
    }
}
