use std::num::NonZeroUsize;
use std::ptr::NonNull;

use ak::Utf16View;
use html5ever::{Attribute, QualName, ns};
use html5ever::tree_builder::{NodeOrText, TreeSink};
use libweb_html_tokenizer::parser::{
    AdjustedInsertionLocation, ElementForToken, HostParser, RunResult, RustFfiHtmlAttributeNamespace,
    RustFfiHtmlNamespace, SanitizerAction, TreeConstruction, TreeHost, TreeNode,
};
use libweb_html_tokenizer::tokenizer::HtmlTokenizer;

use crate::sink::{Arena, Id, Kind, Sink};

fn sink<'a>(parser: &'a HostParser<'_>) -> &'a Sink {
    // SAFETY: Parser::next passes the same live sink for the duration of each call.
    unsafe { parser.context().cast::<Sink>().as_ref() }
}

pub fn id(node: TreeNode) -> Id { node.address().addr().get() - 1 }

pub fn node(id: Id) -> TreeNode {
    let index = NonZeroUsize::new(id + 1).unwrap();
    // SAFETY: Both hosts treat the address as a one-based creation number
    // and never dereference it.
    unsafe { TreeNode::from_address(NonNull::without_provenance(index)) }
}

fn string(text: Utf16View<'_>) -> String { String::from_utf16(&text.to_utf16()).unwrap() }

fn insert(parser: &mut HostParser<'_>, loc: AdjustedInsertionLocation, what: NodeOrText<Id>) {
    let mut arena = sink(parser).0.borrow_mut();
    let parent = id(loc.parent);
    let next = arena.nodes[parent].children.get(loc.offset).copied();
    arena.insert(parent, next, what);
}

fn element(arena: &Arena) -> Option<Id> {
    arena.nodes[0].children.iter().copied().find(|&id| matches!(arena.nodes[id].data, Kind::Element(..)))
}

fn invalid(arena: &Arena, mut parent: Id, child: Id) -> bool {
    if parent == 0 && element(arena).is_some() { return true; }
    loop {
        if parent == child { return true; }
        let Some(next) = arena.nodes[parent].parent else { return false; };
        parent = next;
    }
}

fn create(parser: &mut HostParser<'_>, token: ElementForToken<'_>) -> TreeNode {
    let namespace = match token.namespace_ {
        RustFfiHtmlNamespace::Html => ns!(html),
        RustFfiHtmlNamespace::Svg => ns!(svg),
        RustFfiHtmlNamespace::MathMl => ns!(mathml),
        RustFfiHtmlNamespace::Other => panic!("unknown element namespace"),
    };
    let local = String::from_utf16(&token.local_name.to_utf16()).unwrap();
    let name = QualName::new(None, namespace, local.into());
    let attrs = token.attributes.iter().map(|attr| {
        let space = match attr.namespace_ {
            RustFfiHtmlAttributeNamespace::None => ns!(),
            RustFfiHtmlAttributeNamespace::Xml => ns!(xml),
            RustFfiHtmlAttributeNamespace::Xmlns => ns!(xmlns),
            RustFfiHtmlAttributeNamespace::XLink => ns!(xlink),
            RustFfiHtmlAttributeNamespace::Other => panic!("unknown attribute namespace"),
        };
        let local = String::from_utf16(&attr.local_name.to_utf16()).unwrap();
        Attribute { name: QualName::new(None, space, local.into()), value: string(attr.value).into() }
    }).collect();
    node(html5ever::tree_builder::create_element(sink(parser), name, attrs))
}

static HOST: TreeHost = TreeHost {
    document_node: |_| node(0),
    document_html_element: |p| element(&sink(p).0.borrow()).map(node),
    set_document_quirks_mode: |_, _| {},
    document_is_iframe_srcdoc_document: |_| false,
    log_parse_error: |_| {},
    parse_errors_enabled: || false,
    create_document_type: |p, name, public, system| {
        node(sink(p).0.borrow_mut().add(Kind::Doctype(string(name), string(public), string(system))))
    },
    create_comment: |p, text| node(sink(p).create_comment(string(text).into())),
    insert_text: |p, loc, text| insert(p, loc, NodeOrText::AppendText(string(text.text()).into())),
    add_missing_attribute: |p, e, name, value| {
        let local = String::from_utf16(&name.to_utf16()).unwrap();
        let attr = Attribute { name: QualName::new(None, ns!(), local.into()), value: string(value).into() };
        sink(p).add_attrs_if_missing(&id(e), vec![attr]);
    },
    remove_node: |p, n| sink(p).remove_from_parent(&id(n)),
    handle_element_popped: |_, _| {},
    set_script_source_line: |_, _, _| {},
    mark_script_already_started: |_, _| {},
    parent_node: |p, n| sink(p).0.borrow().nodes[id(n)].parent.map(node),
    element_cannot_be_inserted: |p, parent, child| {
        let arena = sink(p).0.borrow();
        arena.nodes[id(child)].parent.is_some() || invalid(&arena, id(parent), id(child))
    },
    node_index: |p, n| {
        let arena = sink(p).0.borrow();
        let me = id(n);
        arena.nodes[me].parent.and_then(|i| {
            arena.nodes[i].children.iter().position(|&c| c == me)
        }).unwrap_or(0)
    },
    create_element: create,
    append_child: |p, parent, c| sink(p).append(&id(parent), NodeOrText::AppendNode(id(c))),
    insert_node: |p, loc, c, _| insert(p, loc, NodeOrText::AppendNode(id(c))),
    reinsert_last_node: |p, loc, c| {
        let mut arena = sink(p).0.borrow_mut();
        let parent = id(loc.parent);
        let child = id(c);
        let before = arena.nodes[parent].children.get(loc.offset).copied();
        if before != Some(child) && !invalid(&arena, parent, child) {
            arena.insert(parent, before, NodeOrText::AppendNode(child));
        }
    },
    move_all_children: |p, from, to| sink(p).reparent_children(&id(from), &id(to)),
    template_content: |p, n| node(sink(p).get_template_contents(&id(n))),
    attach_declarative_shadow_root: |_, _| None,
    set_template_content: |_, _, _| panic!("declarative shadow roots disabled"),
    is_shadow_host: |_, _| false,
    sanitizer_action: |_, _| SanitizerAction::Keep,
    child_at_index: |p, n, i| sink(p).0.borrow().nodes[id(n)].children.get(i).copied().map(node),
    declarative_shadow_root_attributes: |_, _| 0,
    set_script_text_from_parser: |_, _| {},
};

/// # Safety
/// Callbacks must cast the context only to Self and keep all references
/// within the current call. Handles must remain valid across parser turns.
pub unsafe trait Backend {
    const CALLBACKS: &'static TreeHost;
}

// SAFETY: HOST recovers a Sink via sink() and uses stable arena offsets.
unsafe impl Backend for Sink {
    const CALLBACKS: &'static TreeHost = &HOST;
}

pub struct Parser<H = Sink> {
    tree: TreeConstruction,
    tokenizer: HtmlTokenizer,
    host: H,
}

impl Parser {
    pub fn new(source: &str) -> Self { Self::with_host(source, Sink::default()) }
}

impl<H: Backend> Parser<H> {
    pub fn host(&self) -> &H { &self.host }
    pub fn into_host(self) -> H { self.host }

    pub fn with_host(source: &str, host: H) -> Self {
        let units: Vec<_> = source.encode_utf16().collect();
        Self {
            tree: TreeConstruction::default(),
            tokenizer: HtmlTokenizer::new(Utf16View::Utf16(&units)),
            host,
        }
    }

    pub fn insert(&mut self, source: &str) {
        let text: Vec<_> = source.encode_utf16().collect();
        self.tokenizer.store_insertion_point();
        self.tokenizer.update_insertion_point();
        self.tokenizer.insert_input_at_insertion_point(Utf16View::Utf16(&text));
    }

    pub fn restore(&mut self) { self.tokenizer.restore_insertion_point(); }

    pub fn next(&mut self, stop_at_insertion_point: bool) -> Option<Id> {
        for _ in 0..1000 {
            // SAFETY: H's callback table receives the address of this H.
            // Nothing else touches the host until the synchronous run ends.
            let host = unsafe { HostParser::new(NonNull::from(&mut self.host).cast()) };
            // SAFETY: The tree, tokenizer and host are live and exclusively
            // borrowed. Only H's callbacks create handles. Calls finish
            // before next returns a script to the caller.
            let state = unsafe {
                TreeConstruction::run(&raw mut self.tree, H::CALLBACKS, &raw mut self.tokenizer,
                    host, true, false, stop_at_insertion_point)
            };
            match state {
                RunResult::Ok => return None,
                RunResult::ExecuteScript => return Some(id(self.tree.take_pending_script().unwrap())),
                RunResult::ExecuteSvgScript => { self.tree.take_pending_svg_script().unwrap(); }
                RunResult::ProcessMetaElement => { self.tree.take_pending_meta_element().unwrap(); }
            }
        }
        panic!("fixture exceeded parser turn budget")
    }
}

pub fn parse(source: &str) -> Arena {
    let mut parser = Parser::new(source);
    for _ in 0..1000 {
        if parser.next(false).is_none() { return parser.host.0.into_inner(); }
    }
    panic!("fixture exceeded script budget")
}
