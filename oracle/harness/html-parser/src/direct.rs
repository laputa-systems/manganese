//! Ladybird tree construction directly into the live Vanadium document.
//! A handle is the creation ordinal, independent of the changing preorder.
//! Stage only the token between create and insert. Never mirror child links.

use std::cell::RefCell;
use std::num::NonZeroU32;

use ak::Utf16View;
use js_engine::{Context, Lease};
use libweb_html_tokenizer::parser::{
    APPEND_CHILD_OFFSET, AdjustedInsertionLocation, ElementForToken, HostParser,
    RustFfiHtmlAttributeNamespace, RustFfiHtmlNamespace, SanitizerAction, TreeHost, TreeNode,
};
use web_dom::{ATTRIBUTE_BUDGET, Buf, CHARACTER_DATA_BUDGET, Data, Element, InsertionPoint, Node, Tree};

use crate::bridge::{Rejection, Result};
use crate::lady::{Backend, Parser, id, node};

pub struct Direct<'a> {
    pub tree: Tree<'a>,
    pending: Option<Data>,
    error: Option<Rejection>,
    attributes: usize,
    characters: usize,
}

pub type Live<'a> = Parser<RefCell<Direct<'a>>>;

pub fn new<'a>(cx: &'a Context, source: &str) -> Result<Live<'a>> {
    let host = Direct {
        tree: Tree::new(cx)?,
        pending: None,
        error: None,
        attributes: ATTRIBUTE_BUDGET,
        characters: CHARACTER_DATA_BUDGET,
    };
    Ok(Parser::with_host(source, RefCell::new(host)))
}

pub fn parse<'a>(cx: &'a Context, source: &str) -> Result<Tree<'a>> {
    let mut parser = new(cx, source)?;
    for _ in 0..1000 {
        // Static comparisons resume past scripts without evaluating them.
        let script = parser.next(false);
        parser.host().borrow_mut().checkpoint(script.is_none())?;
        if script.is_none() { return Ok(parser.into_host().into_inner().tree); }
    }
    Err(Rejection::ScriptBudget)
}

pub fn resume(parser: &mut Live<'_>, nested: bool) -> Result<Option<String>> {
    let script = parser.next(nested);
    if nested && script.is_none() { parser.restore(); }
    let mut host = parser.host().borrow_mut();
    host.checkpoint(!nested && script.is_none())?;
    let Some(script) = script else { return Ok(None); };
    let mut source = String::new();
    for child in host.tree.nodes().children(host.position(node(script))?)? {
        let (_, child) = child?;
        if let Data::Text(text) = &*child.data() { source.push_str(text); }
    }
    Ok(Some(source))
}

impl From<web_dom::Error> for Rejection {
    fn from(error: web_dom::Error) -> Self { Self::Dom(error) }
}

fn handle(n: &Node) -> TreeNode { node((n.key().get() - 1) as usize) }

fn text(view: Utf16View<'_>) -> Result<String> {
    String::from_utf16(&view.to_utf16()).map_err(|_| Rejection::CharacterData)
}

impl Direct<'_> {
    fn checkpoint(&mut self, finish: bool) -> Result<()> {
        if let Some(reason) = self.error { return Err(reason); }
        if self.pending.is_some() { return Err(Rejection::Detached); }
        if finish {
            while self.tree.current() != 0 { self.tree.close()?; }
            self.tree.close()?;
        } else {
            self.tree.checkpoint()?;
        }
        Ok(())
    }

    fn position(&self, n: TreeNode) -> Result<usize> {
        let key = NonZeroU32::try_from(n.address().addr()).map_err(|_| Rejection::Detached)?;
        Ok(self.tree.parser_position(key)?)
    }

    fn stage(&mut self, data: Data) -> Result<TreeNode> {
        if self.pending.is_some() { return Err(Rejection::Detached); }
        let key = self.tree.next_key()?;
        self.pending = Some(data);
        Ok(node((key.get() - 1) as usize))
    }

    fn create(&mut self, token: ElementForToken<'_>) -> Result<TreeNode> {
        if token.namespace_ != RustFfiHtmlNamespace::Html { return Err(Rejection::Namespace); }
        let tag = String::from_utf16(&token.local_name.to_utf16()).map_err(|_| Rejection::CharacterData)?;
        if tag == "template" { return Err(Rejection::Template); }
        let mut attributes = Buf::new();
        for attr in token.attributes {
            if attr.namespace_ != RustFfiHtmlAttributeNamespace::None || attr.prefix.is_some() {
                return Err(Rejection::AttributeNamespace);
            }
            let name = String::from_utf16(&attr.local_name.to_utf16()).map_err(|_| Rejection::Attribute)?;
            attributes.push((name, text(attr.value)?));
        }
        self.stage(Data::Element(Element { tag, attributes }))
    }

    fn html(&self) -> Result<Option<TreeNode>> {
        for child in self.tree.nodes().children(0)? {
            let (_, child) = child?;
            if matches!(&*child.data(), Data::Element(_)) { return Ok(Some(handle(&child))); }
        }
        Ok(None)
    }

    fn index(&self, n: TreeNode) -> Result<usize> {
        let position = self.position(n)?;
        let parent = self.tree.node(position)?.parent().ok_or(Rejection::Detached)?;
        for (offset, child) in self.tree.nodes().children(parent)?.enumerate() {
            if child?.0 == position { return Ok(offset); }
        }
        Err(Rejection::Detached)
    }

    fn child(&self, parent: usize, offset: usize) -> Result<Option<Lease<Node>>> {
        Ok(self.tree.nodes().children(parent)?.nth(offset).transpose()?.map(|(_, child)| child))
    }

    fn attach(&mut self, loc: AdjustedInsertionLocation, child: TreeNode) -> Result<()> {
        if id(child) != self.tree.count() { return Err(Rejection::Reparent); }
        let data = self.pending.take().ok_or(Rejection::Detached)?;
        self.insert(self.position(loc.parent)?, loc.offset, data)
    }

    fn insert_text(&mut self, loc: AdjustedInsertionLocation, value: String) -> Result<()> {
        if self.pending.is_some() { return Err(Rejection::Detached); }
        let parent = self.position(loc.parent)?;
        let previous = match loc.offset {
            0 => None,
            APPEND_CHILD_OFFSET => self.tree.nodes().children(parent)?.next_back().transpose()?.map(|(_, n)| n),
            offset => self.child(parent, offset - 1)?,
        };
        if let Some(previous) = previous && let Data::Text(old) = &*previous.data() {
            let units: Vec<_> = old.encode_utf16().chain(value.encode_utf16()).collect();
            self.characters = previous.replace_character_data(&units, self.characters)?;
            return Ok(());
        }
        self.insert(parent, loc.offset, Data::Text(value))
    }

    fn insert(&mut self, parent: usize, offset: usize, data: Data) -> Result<()> {
        if offset != APPEND_CHILD_OFFSET {
            let table = self.child(parent, offset)?.ok_or(Rejection::Insertion)?;
            self.tree.insert_before_table(&table, InsertionPoint::BeforeTable, data)
                .map_err(|_| Rejection::Insertion)?;
            return Ok(());
        }
        // The open path follows ordinary appends. Fostered elements live
        // before a table, outside that path. Find the anchor without closing
        // anything until we know which kind of insertion this is.
        let mut cursor = self.tree.current();
        let mut anchor = None;
        while cursor > parent {
            let entry = self.tree.node(cursor)?;
            cursor = entry.parent().ok_or(Rejection::Detached)?;
            if matches!(&*entry.data(), Data::Element(e) if e.tag == "table") {
                anchor = Some(entry);
            }
        }
        if cursor != parent {
            let table = anchor.ok_or(Rejection::Reopen)?;
            let owner = self.tree.node(parent)?;
            self.tree.insert_before_table(&table, InsertionPoint::AppendTo(&owner), data)
                .map_err(|_| Rejection::Insertion)?;
            return Ok(());
        }
        while self.tree.current() != parent { self.tree.close()?; }
        Ok(self.tree.append(data)?)
    }
}

// TreeHost has no fallible return channel. Latch the first rejection,
// stop touching the tree and discard this turn before publishing or
// executing a script. The placeholder handle is never resolved.
fn call<T>(parser: &HostParser<'_>, fallback: T, operation: impl FnOnce(&mut Direct<'_>) -> Result<T>) -> T {
    // SAFETY: Live pairs HOST with exactly this RefCell, exclusively for
    // the synchronous run. No borrow escapes the callback or spans script.
    let cell = unsafe { parser.context().cast::<RefCell<Direct<'_>>>().as_ref() };
    let mut host = cell.borrow_mut();
    if host.error.is_some() { return fallback; }
    match operation(&mut host) {
        Ok(value) => value,
        Err(reason) => {
            host.error = Some(reason);
            fallback
        }
    }
}

// SAFETY: HOST uses call() for all context access. Its opaque handles
// encode stable creation keys, never pointers into managed memory.
unsafe impl Backend for RefCell<Direct<'_>> {
    const CALLBACKS: &'static TreeHost = &HOST;
}

static HOST: TreeHost = TreeHost {
    document_node: |_| node(0),
    document_html_element: |p| call(p, None, |host| host.html()),
    // The donor tracks quirks mode internally for tree construction.
    set_document_quirks_mode: |_, _| {},
    document_is_iframe_srcdoc_document: |_| false,
    log_parse_error: |_| {},
    parse_errors_enabled: || false,
    create_document_type: |p, name, public, system| call(p, node(0), |host| {
        if text(name)? != "html" || !text(public)?.is_empty() || !text(system)?.is_empty() {
            return Err(Rejection::Doctype);
        }
        host.stage(Data::Doctype)
    }),
    create_comment: |p, data| call(p, node(0), |host| host.stage(Data::Comment(text(data)?))),
    insert_text: |p, loc, data| call(p, (), |host| host.insert_text(loc, text(data.text())?)),
    add_missing_attribute: |p, n, name, value| call(p, (), |host| {
        let owner = host.tree.node(host.position(n)?)?;
        let name = String::from_utf16(&name.to_utf16()).map_err(|_| Rejection::Attribute)?;
        let data = owner.data();
        let Data::Element(e) = &*data else { return Err(Rejection::Attribute); };
        if e.attr(&name).is_none() {
            host.attributes = owner.update_attribute(&name, Some(&text(value)?), host.attributes)?;
        }
        Ok(())
    }),
    remove_node: |p, _| call(p, (), |_| Err(Rejection::Removal)),
    handle_element_popped: |_, _| {},
    set_script_source_line: |_, _, _| {},
    mark_script_already_started: |_, _| {},
    parent_node: |p, n| call(p, None, |host| {
        if host.pending.is_some() && id(n) == host.tree.count() { return Ok(None); }
        let parent = host.tree.node(host.position(n)?)?.parent();
        parent.map(|i| Ok(handle(&*host.tree.node(i)?))).transpose()
    }),
    element_cannot_be_inserted: |p, parent, child| call(p, true, |host| {
        if host.pending.is_none() || id(child) != host.tree.count() { return Err(Rejection::Reparent); }
        if host.position(parent)? == 0 && host.html()?.is_some() { return Err(Rejection::Detached); }
        Ok(false)
    }),
    node_index: |p, n| call(p, 0, |host| host.index(n)),
    create_element: |p, token| call(p, node(0), |host| host.create(token)),
    append_child: |p, parent, child| call(p, (), |host| {
        host.attach(AdjustedInsertionLocation { parent, offset: APPEND_CHILD_OFFSET }, child)
    }),
    insert_node: |p, loc, child, _| call(p, (), |host| host.attach(loc, child)),
    reinsert_last_node: |p, _, _| call(p, (), |_| Err(Rejection::Reparent)),
    move_all_children: |p, _, _| call(p, (), |_| Err(Rejection::Reparent)),
    template_content: |p, _| call(p, node(0), |_| Err(Rejection::Template)),
    attach_declarative_shadow_root: |p, _| call(p, None, |_| Err(Rejection::Template)),
    set_template_content: |p, _, _| call(p, (), |_| Err(Rejection::Template)),
    is_shadow_host: |_, _| false,
    sanitizer_action: |_, _| SanitizerAction::Keep,
    child_at_index: |p, n, index| call(p, None, |host| {
        Ok(host.child(host.position(n)?, index)?.as_deref().map(handle))
    }),
    declarative_shadow_root_attributes: |_, _| 0,
    set_script_text_from_parser: |_, _| {},
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dump, lady, project};

    #[test]
    fn attached_nodes_match_projected_tree_through_repeated_foster_insertions() {
        let cx = Context::new(16 << 20, true).unwrap();
        for source in [
            "",
            "<html a=old><html a=new b=fresh><body class=x><body id=y><!--test-->",
            "<!doctype html><body>A<table>B<div><b>C</b>D</div>E<tr><td>x</table>F",
            "<table>one<i>two</i><b>three</b>four<tr><td>five</table>",
        ] {
            let tree = parse(&cx, source).unwrap();
            let reference = project(&cx, &lady::parse(source)).unwrap();
            cx.heap().collect();
            assert_eq!(dump(&tree), dump(&reference), "{source}");
            assert_eq!(web_html::serialize(&tree), web_html::serialize(&reference), "{source}");
            for index in 0..tree.count() {
                let entry = tree.node(index).unwrap();
                assert_eq!(tree.nodes().position(&entry).unwrap(), index, "{source}");
                for child in tree.nodes().children(index).unwrap() {
                    let (number, child) = child.unwrap();
                    assert_eq!(child.parent(), Some(index), "{source} node {number}");
                    assert!(index < number && number < entry.end(), "{source} node {number}");
                }
            }
        }
    }

    #[test]
    fn rejected_callbacks_cannot_publish_partial_trees() {
        let cx = Context::new(16 << 20, false).unwrap();
        for (source, reason) in [
            ("<!doctype other><body>later", Rejection::Doctype),
            ("<template><svg></svg></template>", Rejection::Template),
            ("<body><math></math><script>later()</script>", Rejection::Namespace),
            ("<head></head> <style></style>", Rejection::Reopen),
            ("<head></head> <style></style>ddd", Rejection::Reopen),
            ("<head></head><!-- --><style></style><!-- --><script></script>", Rejection::Reopen),
            ("<b><p>x</b>y", Rejection::Reparent),
        ] {
            assert_eq!(parse(&cx, source).err(), Some(reason), "{source}");
        }
    }

    #[test]
    fn direct_callbacks_preserve_dom_limits_and_unsupported_features() {
        let cx = Context::new(16 << 20, false).unwrap();
        let mut source = "<br>".repeat(web_dom::MAX_NODES - 4);
        assert_eq!(parse(&cx, &source).unwrap().count(), web_dom::MAX_NODES);
        source.push_str("<br>");
        let limit = parse(&cx, &source).unwrap_err();
        assert_eq!(limit, Rejection::Dom(web_dom::Error::Limit));
        assert_eq!(limit.label(), "dom-limit");

        // The second body token adds a missing attribute to a live node.
        let name = "a".repeat(web_dom::MAX_ATTRIBUTE_NAME + 1);
        assert_eq!(parse(&cx, &format!("<body><body {name}>")).unwrap_err(), limit);
        let unsupported = parse(&cx, "<body><body onload='run()'><svg>").unwrap_err();
        assert_eq!(unsupported, Rejection::Dom(web_dom::Error::Unsupported("event handler")));
        assert_eq!(unsupported.label(), "dom-unsupported");
    }
}
