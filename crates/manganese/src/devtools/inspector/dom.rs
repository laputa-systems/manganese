mod changes;
mod geometry;

use std::cell::Cell;
use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::rc::Rc;

use web_protocol::{Node, NodeKind};

use super::{Error, FieldKind, FieldValue, RendererClient, Result, Tab, fields, optional, protocol_string, quote, required};

enum Command {
    Enable,
    Disable,
    Counters,
    Document,
    Inspect(Inspection),
}

enum Inspection { Describe, Children, Query, Attributes, OuterHtml, Geometry(Geometry) }

enum Geometry { Model, Quads, Location, ScrollIntoView }

impl Command {
    fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "DOM.enable" => Self::Enable,
            "DOM.disable" => Self::Disable,
            "Memory.getDOMCounters" => Self::Counters,
            "DOM.getDocument" => Self::Document,
            "DOM.describeNode" => Self::Inspect(Inspection::Describe),
            "DOM.requestChildNodes" => Self::Inspect(Inspection::Children),
            "DOM.querySelector" => Self::Inspect(Inspection::Query),
            "DOM.getAttributes" => Self::Inspect(Inspection::Attributes),
            "DOM.getOuterHTML" => Self::Inspect(Inspection::OuterHtml),
            "DOM.getBoxModel" => Self::Inspect(Inspection::Geometry(Geometry::Model)),
            "DOM.getContentQuads" => Self::Inspect(Inspection::Geometry(Geometry::Quads)),
            "DOM.getNodeForLocation" => Self::Inspect(Inspection::Geometry(Geometry::Location)),
            "DOM.scrollIntoViewIfNeeded" => Self::Inspect(Inspection::Geometry(Geometry::ScrollIntoView)),
            _ => return Err(Error::Unknown),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Exposure { Bind, Describe }

#[derive(Clone, Default)]
pub(in crate::devtools) struct NodeIds(Rc<Cell<i32>>);

impl NodeIds {
    fn next(&self) -> Result<i32> {
        let next = self.0.get().checked_add(1)
            .ok_or_else(|| Error::Unavailable("Node ID limit reached".into()))?;
        self.0.set(next);
        Ok(next)
    }
}

struct Bindings {
    pool: NodeIds,
    assigned: Vec<i32>,
}

impl Bindings {
    fn new(pool: NodeIds) -> Self { Self { pool, assigned: Vec::new() } }

    fn bind(&mut self, key: NonZeroU32) -> Result<i32> {
        let count = key.get() as usize;
        if count > web_protocol::MAX_NODES { return Err(missing()); }
        if count > self.assigned.len() { self.assigned.resize(count, 0); }
        let id = &mut self.assigned[count - 1];
        if *id == 0 { *id = self.pool.next()?; }
        Ok(*id)
    }

    fn unbind(&mut self, key: NonZeroU32) {
        if let Some(id) = self.assigned.get_mut(key.get() as usize - 1) { *id = 0; }
    }

    fn get(&self, node: &Node) -> i32 {
        self.assigned.get(node.key.get() as usize - 1).copied().unwrap_or(0)
    }

    fn lookup(&self, nodes: &[Node], id: i32) -> Result<usize> {
        if id <= 0 { return Err(missing()); }
        nodes.iter().position(|node| self.get(node) == id).ok_or_else(missing)
    }
}

struct Attachment {
    client: RendererClient,
    whitespace: bool,
    bindings: Bindings,
    expanded: BTreeSet<NonZeroU32>,
}

fn missing() -> Error { Error::Unavailable("Could not find node with given id".into()) }

impl Attachment {
    fn new(client: &RendererClient, ids: NodeIds) -> Self {
        Self { client: client.clone(), whitespace: false, bindings: Bindings::new(ids), expanded: BTreeSet::new() }
    }

    fn reset(&mut self) {
        self.bindings.assigned.clear();
        self.expanded.clear();
    }
}

pub(in crate::devtools) struct Dom {
    backend: Bindings,
    sessions: Vec<Attachment>,
    observed: Option<Document>,
}

impl Dom {
    pub(in crate::devtools) fn new(ids: NodeIds) -> Self {
        Self { backend: Bindings::new(ids), sessions: Vec::new(), observed: None }
    }

    pub(in crate::devtools) fn inherit(&mut self, previous: Self) {
        self.sessions = previous.sessions.into_iter().filter(|entry| entry.client.is_active()).collect();
        for session in &mut self.sessions { session.reset(); }
    }

    pub(in crate::devtools) fn updated(&self) {
        for session in &self.sessions {
            session.client.notify(br#"{"method":"DOM.documentUpdated","params":{}}"#);
        }
    }

    fn session_index(&mut self, client: &RendererClient) -> usize {
        if let Some(index) = self.sessions.iter().position(|s| client.same_session(&s.client)) {
            return index;
        }
        self.sessions.push(Attachment::new(client, self.backend.pool.clone()));
        self.sessions.len() - 1
    }

    fn backend(&mut self, nodes: &[Node]) -> Result<Vec<i32>> {
        nodes.iter().map(|node| self.backend.bind(node.key)).collect()
    }
}

struct Document {
    nodes: Vec<Node>,
    children: Vec<Vec<usize>>,
    backend: Vec<i32>,
    hidden: Vec<bool>,
}

struct Tree<'a> {
    nodes: &'a [Node],
    children: &'a [Vec<usize>],
    backend: &'a [i32],
    hidden: &'a [bool],
    frame: &'a str,
    url: &'a str,
}

fn whitespace(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b' ' | b'\n' | b'\r' | b'\t' | 12))
}

fn attributes(pairs: &[(String, String)]) -> String {
    let mut out = String::from("[");
    for (name, value) in pairs {
        if out.len() > 1 { out.push(','); }
        protocol_string(name, &mut out);
        out.push(',');
        protocol_string(value, &mut out);
    }
    out.push(']');
    out
}

impl Document {
    fn new(nodes: Vec<Node>, backend: Vec<i32>) -> Self {
        let mut children = vec![Vec::new(); nodes.len()];
        for (index, node) in nodes.iter().enumerate().skip(1) {
            children[node.parent as usize].push(index);
        }
        let hidden = nodes.iter().map(|node| matches!(&node.kind, NodeKind::Text(text) if whitespace(text))).collect();
        Self { nodes, children, backend, hidden }
    }

    fn tree<'a>(&'a self, frame: &'a str, url: &'a str) -> Tree<'a> {
        Tree { nodes: &self.nodes, children: &self.children, backend: &self.backend, hidden: &self.hidden, frame, url }
    }
}

impl Tree<'_> {
    fn shown(&self, index: usize, session: &Attachment) -> std::borrow::Cow<'_, [usize]> {
        let children = &self.children[index];
        if session.whitespace || !children.iter().any(|&i| self.hidden[i]) {
            return std::borrow::Cow::Borrowed(children);
        }
        std::borrow::Cow::Owned(children.iter().copied().filter(|&i| !self.hidden[i]).collect())
    }

    fn node(&self, session: &Attachment, params: Option<&[u8]>) -> Result<usize> {
        let [front, back, object] = fields(params, [
            optional("nodeId", FieldKind::Int), optional("backendNodeId", FieldKind::Int),
            optional("objectId", FieldKind::String),
        ])?;
        match (front, back, object) {
            (Some(FieldValue::Int(id)), None, None) => session.bindings.lookup(self.nodes, id),
            (None, Some(FieldValue::Int(id)), None) => {
                self.backend.iter().position(|&value| value == id).ok_or_else(missing)
            }
            (None, None, Some(_)) => Err(Error::Unavailable("Remote objects are unsupported".into())),
            _ => Err(Error::Invalid("Specify exactly one of nodeId, backendNodeId or objectId".into())),
        }
    }

    fn header(&self, out: &mut String, index: usize, frontend: i32, parent: Option<i32>) {
        let kind = &self.nodes[index].kind;
        let (ty, name, local, value) = match kind {
            NodeKind::Document => (9, "#document".into(), "", ""),
            NodeKind::Doctype => (10, "html".into(), "", ""),
            NodeKind::Element { tag, .. } => (1, tag.to_ascii_uppercase(), tag.as_str(), ""),
            NodeKind::Text(text) => (3, "#text".into(), "", text.as_str()),
            NodeKind::Comment(text) => (8, "#comment".into(), "", text.as_str()),
        };
        let backend = self.backend[index];
        out.push_str(&format!(r#"{{"nodeId":{frontend},"backendNodeId":{backend},"nodeType":{ty},"nodeName":{},"localName":{},"nodeValue":"#, quote(&name), quote(local)));
        protocol_string(value, out);
        if let Some(id) = parent { out.push_str(&format!(r#","parentId":{id}"#)); }
        match kind {
            NodeKind::Document => {
                let url = quote(self.url);
                let standards = self.url == "about:blank" || self.children[index].iter()
                    .any(|id| self.nodes[*id].kind == NodeKind::Doctype);
                let mode = if standards { "NoQuirksMode" } else { "QuirksMode" };
                out.push_str(&format!(r#","documentURL":{url},"baseURL":{url},"xmlVersion":"","compatibilityMode":"{mode}""#));
            }
            NodeKind::Doctype => out.push_str(r#","publicId":"","systemId":"""#),
            NodeKind::Element { attributes: pairs, .. } => {
                out.push_str(r#","attributes":"#);
                out.push_str(&attributes(pairs));
                if self.nodes[index].parent == 0 {
                    out.push_str(r#","frameId":"#);
                    protocol_string(self.frame, out);
                }
            }
            _ => {}
        }
    }

    fn subtree(&self, session: &mut Attachment, root: usize, depth: usize, exposure: Exposure, parent: Option<i32>) -> Result<String> {
        let bind = exposure == Exposure::Bind;
        enum Part {
            Enter(usize, usize, Option<i32>),
            Comma,
            Leave,
        }
        let mut stack = vec![Part::Enter(root, depth, parent)];
        let mut out = String::new();
        while let Some(part) = stack.pop() {
            if out.len() > 60 << 20 { return Err(Error::Unavailable("DOM output limit reached".into())); }
            match part {
                Part::Leave => out.push_str("]}"),
                Part::Comma => out.push(','),
                Part::Enter(index, depth, parent) => {
                    let node = &self.nodes[index];
                    let id = if bind { session.bindings.bind(node.key)? } else { session.bindings.get(node) };
                    self.header(&mut out, index, id, parent);
                    if matches!(self.nodes[index].kind, NodeKind::Document | NodeKind::Element { .. }) {
                        let children = self.shown(index, session);
                        out.push_str(&format!(r#","childNodeCount":{}"#, children.len()));
                        let text = matches!(children.as_ref(), [only] if matches!(self.nodes[*only].kind, NodeKind::Text(_)));
                        if depth > 0 || text {
                            if bind { session.expanded.insert(node.key); }
                            out.push_str(r#","children":["#);
                            stack.push(Part::Leave);
                            for (n, &child) in children.iter().enumerate().rev() {
                                stack.push(Part::Enter(child, depth.saturating_sub(1), Some(if bind { id } else { 0 })));
                                if n > 0 { stack.push(Part::Comma); }
                            }
                            continue;
                        }
                    }
                    out.push('}');
                }
            }
        }
        Ok(out)
    }

    fn expand(&self, session: &mut Attachment, root: usize, depth: usize) -> Result<()> {
        let mut work = vec![(root, depth)];
        while let Some((index, depth)) = work.pop() {
            let children = self.shown(index, session);
            if depth == 0 || children.is_empty() { continue; }
            if session.expanded.contains(&self.nodes[index].key)
                && children.iter().all(|&child| session.bindings.get(&self.nodes[child]) != 0) {
                if depth > 1 {
                    work.extend(children.iter().rev().map(|child| (*child, depth - 1)));
                }
                continue;
            }
            let parent = session.bindings.get(&self.nodes[index]);
            let mut event = format!(r#"{{"method":"DOM.setChildNodes","params":{{"parentId":{parent},"nodes":["#);
            for (n, &child) in children.iter().enumerate() {
                if n > 0 { event.push(','); }
                event.push_str(&self.subtree(session, child, depth - 1, Exposure::Bind, Some(parent))?);
            }
            event.push_str("]}}");
            session.client.notify(event.as_bytes());
            session.expanded.insert(self.nodes[index].key);
        }
        Ok(())
    }

    fn reveal(&self, session: &mut Attachment, scope: usize, node: usize) -> Result<i32> {
        if node >= self.nodes.len() || !matches!(self.nodes[node].kind, NodeKind::Element { .. }) {
            return Err(missing());
        }
        let mut current = node;
        let mut parents = Vec::new();
        while current != scope {
            if current == 0 { return Err(missing()); }
            let parent = self.nodes[current].parent as usize;
            if session.bindings.get(&self.nodes[current]) == 0 { parents.push(parent); }
            current = parent;
        }
        for parent in parents.into_iter().rev() { self.expand(session, parent, 1)?; }
        Ok(session.bindings.get(&self.nodes[node]))
    }
}

fn depth(params: Option<&[u8]>, default: usize) -> Result<usize> {
    let [value, _] = fields(params, [optional("depth", FieldKind::Int), optional("pierce", FieldKind::Bool)])?;
    match value {
        None => Ok(default),
        Some(FieldValue::Int(-1)) => Ok(usize::MAX),
        Some(FieldValue::Int(value)) if value >= 0 => Ok(value as usize),
        _ => Err(Error::Invalid("Invalid depth".into())),
    }
}

fn frontend(tree: &Tree<'_>, session: &Attachment, params: Option<&[u8]>) -> Result<usize> {
    let [id] = fields(params, [required("nodeId", FieldKind::Int)])?;
    let Some(FieldValue::Int(id)) = id else { return Err(Error::Invalid("nodeId".into())); };
    session.bindings.lookup(tree.nodes, id)
}

impl Tab {
    pub(super) fn dom_command(&mut self, client: &RendererClient, method: &str, params: Option<&[u8]>) -> Result<String> {
        self.dom.sessions.retain(|session| session.client.is_active());
        let inspection = match Command::parse(method)? {
            Command::Enable => {
                let [value] = fields(params, [optional("includeWhitespace", FieldKind::String)])?;
                let include = match value {
                    None => false,
                    Some(FieldValue::String(value)) if value == "none" => false,
                    Some(FieldValue::String(value)) if value == "all" => true,
                    _ => return Err(Error::Invalid("Invalid includeWhitespace".into())),
                };
                let index = self.dom.session_index(client);
                let session = &mut self.dom.sessions[index];
                if session.whitespace != include {
                    session.reset();
                    session.whitespace = include;
                }
                return Ok("{}".into());
            }
            Command::Disable => {
                self.dom.sessions.retain(|s| !client.same_session(&s.client));
                if self.dom.sessions.is_empty() && self.dom.observed.take().is_some() {
                    self.page.disable_changes()?;
                }
                return Ok("{}".into());
            }
            Command::Counters => {
                let crate::browser::Counters { nodes, listeners } = self.page.counters()?;
                return Ok(format!(r#"{{"documents":1,"nodes":{nodes},"jsEventListeners":{listeners}}}"#));
            }
            Command::Document => {
                let depth = depth(params, 2)?;
                if self.dom.observed.is_none() {
                    let nodes = self.page.observe_changes()?;
                    let backend = self.dom.backend(&nodes)?;
                    self.dom.observed = Some(Document::new(nodes, backend));
                }
                let index = self.dom.session_index(client);
                let session = &mut self.dom.sessions[index];
                session.reset();
                let document = self.dom.observed.as_ref().expect("started observing the document");
                let tree = document.tree(&self.frame, self.document.url());
                let root = tree.subtree(session, 0, depth, Exposure::Bind, None)?;
                return Ok(format!(r#"{{"root":{root}}}"#));
            }
            Command::Inspect(inspection) => inspection,
        };
        let nodes = self.page.snapshot()?;
        let backend = self.dom.backend(&nodes)?;
        let mut transient = Attachment::new(client, self.dom.backend.pool.clone());
        let session = self.dom.sessions.iter_mut().find(|s| client.same_session(&s.client)).unwrap_or(&mut transient);
        let document = Document::new(nodes, backend);
        let tree = document.tree(&self.frame, self.document.url());
        match inspection {
            Inspection::Describe => {
                let index = tree.node(session, params)?;
                let node = tree.subtree(session, index, depth(params, 0)?, Exposure::Describe, None)?;
                Ok(format!(r#"{{"node":{node}}}"#))
            }
            Inspection::Children => {
                let index = frontend(&tree, session, params)?;
                let depth = depth(params, 1)?;
                if depth == 0 { return Err(Error::Invalid("Depth must be positive or -1".into())); }
                tree.expand(session, index, depth)?;
                Ok("{}".into())
            }
            Inspection::Query => {
                let scope = frontend(&tree, session, params)?;
                let [value] = fields(params, [required("selector", FieldKind::Utf16)])?;
                let Some(FieldValue::Utf16(selector)) = value else { return Err(Error::Invalid("selector".into())); };
                if selector.len() > web_protocol::MAX_SELECTOR / 2 {
                    return Err(Error::Invalid("Selector exceeds 128 KiB".into()));
                }
                let id = match self.page.query_selector(scope as u32, &selector)? {
                    None => 0,
                    Some(index) => tree.reveal(session, scope, index as usize)?,
                };
                Ok(format!(r#"{{"nodeId":{id}}}"#))
            }
            Inspection::Attributes => {
                let index = frontend(&tree, session, params)?;
                let NodeKind::Element { attributes: pairs, .. } = &tree.nodes[index].kind else {
                    return Err(Error::Unavailable("Node is not an element".into()));
                };
                Ok(format!(r#"{{"attributes":{}}}"#, attributes(pairs)))
            }
            Inspection::OuterHtml => {
                let index = tree.node(session, params)?;
                let html = self.page.outer_html(index as u32)?;
                Ok(format!(r#"{{"outerHTML":{}}}"#, quote(&html)))
            }
            Inspection::Geometry(query) => {
                tree.geometry(session, query, params, &mut self.page, self.width, self.height)
            }
        }
    }
}

#[test]
fn bindings_follow_keys_and_never_resolve_a_missing_node() {
    let snapshot = |keys: &[u32]| keys.iter().map(|&key| Node {
        key: NonZeroU32::new(key).unwrap(), parent: 0,
        kind: if key == 1 { NodeKind::Document } else { NodeKind::Text(key.to_string()) },
    }).collect::<Vec<_>>();
    let ids = NodeIds::default();
    let mut backend = Bindings::new(ids.clone());
    let mut front = Bindings::new(ids.clone());
    let first = snapshot(&[1, 2, 3]);
    let inserted = snapshot(&[1, 4, 2, 3]);
    let removed = snapshot(&[1, 4, 3]);
    let moved = snapshot(&[1, 3, 4, 2]);
    let mut dom = Dom::new(ids.clone());
    let original = dom.backend(&first).unwrap();
    let expanded = dom.backend(&inserted).unwrap();
    let late = expanded[1];
    assert!(!original.contains(&late));
    assert_eq!(expanded, [original[0], late, original[1], original[2]]);
    assert_eq!(dom.backend(&removed).unwrap(), [original[0], late, original[2]]);
    assert_eq!(dom.backend(&moved).unwrap(), [original[0], original[2], late, original[1]]);
    let mut replacement = Dom::new(ids.clone());
    replacement.inherit(dom);
    let fresh = replacement.backend(&first).unwrap();
    assert!(fresh.iter().all(|handle| !expanded.contains(handle)));
    let back = backend.bind(first[1].key).unwrap();
    let id = front.bind(first[1].key).unwrap();
    assert_ne!(back, id);
    assert!(front.lookup(&first, back).is_err());
    assert!(front.lookup(&first, 0).is_err());
    for (bindings, handle) in [(&mut backend, back), (&mut front, id)] {
        assert_eq!(bindings.lookup(&first, handle).unwrap(), 1);
        assert_eq!(bindings.lookup(&inserted, handle).unwrap(), 2);
        assert_eq!(bindings.get(&inserted[1]), 0);
        assert_ne!(bindings.bind(inserted[1].key).unwrap(), handle);
        assert!(bindings.lookup(&removed, handle).is_err());
    }
    front.unbind(first[1].key);
    assert!(front.lookup(&moved, id).is_err());
    assert_ne!(front.bind(moved[3].key).unwrap(), id);
    assert_eq!(backend.lookup(&moved, back).unwrap(), 3);
    assert_eq!(backend.bind(moved[3].key).unwrap(), back);
    let limit = NonZeroU32::new(web_protocol::MAX_NODES as u32).unwrap();
    let sparse = snapshot(&[1, limit.get(), 3]);
    let last = front.bind(limit).unwrap();
    assert_eq!(front.lookup(&sparse, last).unwrap(), 1);
    assert!(front.bind(NonZeroU32::MAX).is_err());
    ids.0.set(i32::MAX);
    assert!(front.bind(first[0].key).is_err());
    assert_eq!(front.bind(limit).unwrap(), last);
}
