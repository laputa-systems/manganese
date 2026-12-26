mod geometry;

use std::cell::Cell;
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

enum Geometry { Model, Quads, Location, ScrollIntoView, Metrics }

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
            "Page.getLayoutMetrics" => Self::Inspect(Inspection::Geometry(Geometry::Metrics)),
            _ => return Err(Error::Unknown),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Exposure { Bind, Describe }

#[derive(Clone, Default)]
pub(in crate::devtools) struct NodeIds(Rc<Cell<i32>>);

impl NodeIds {
    fn reserve(&self, count: usize) -> Result<i32> {
        let last = self.0.get();
        let end = last.checked_add(count as i32)
            .ok_or_else(|| Error::Unavailable("Node ID limit reached".into()))?;
        self.0.set(end);
        Ok(last + 1)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Binding { Hidden, Exposed, Expanded }

struct Attachment {
    client: RendererClient,
    whitespace: bool,
    start: i32,
    bindings: Vec<Binding>,
}

fn missing() -> Error { Error::Unavailable("Could not find node with given id".into()) }

impl Attachment {
    fn new(client: &RendererClient) -> Self {
        Self { client: client.clone(), whitespace: false, start: 0, bindings: Vec::new() }
    }

    fn lookup(&self, id: i32) -> Result<usize> {
        let index = id.checked_sub(self.start).ok_or_else(missing)? as usize;
        match self.bindings.get(index) {
            Some(Binding::Exposed | Binding::Expanded) => Ok(index),
            _ => Err(missing()),
        }
    }

    fn frontend(&self, index: usize) -> i32 {
        match self.bindings.get(index) {
            Some(Binding::Exposed | Binding::Expanded) => self.start + index as i32,
            _ => 0,
        }
    }
}

pub(in crate::devtools) struct Dom {
    ids: NodeIds,
    backend: Option<(i32, usize)>,
    sessions: Vec<Attachment>,
}

impl Dom {
    pub(in crate::devtools) fn new(ids: NodeIds) -> Self {
        Self { ids, backend: None, sessions: Vec::new() }
    }

    pub(in crate::devtools) fn inherit(&mut self, previous: Self) {
        self.sessions = previous.sessions.into_iter().filter(|entry| entry.client.is_active()).collect();
        for session in &mut self.sessions { session.bindings.clear(); }
    }

    pub(in crate::devtools) fn updated(&self) {
        for session in &self.sessions {
            session.client.notify(br#"{"method":"DOM.documentUpdated","params":{}}"#);
        }
    }

    fn session(&mut self, client: &RendererClient) -> &mut Attachment {
        if let Some(index) = self.sessions.iter().position(|s| client.same_session(&s.client)) {
            return &mut self.sessions[index];
        }
        self.sessions.push(Attachment::new(client));
        self.sessions.last_mut().expect("just inserted the attachment")
    }

    fn backend(&mut self, count: usize) -> Result<i32> {
        if let Some((start, size)) = self.backend {
            if size == count { return Ok(start); }
            return Err(Error::Unavailable("Document structure changed".into()));
        }
        let start = self.ids.reserve(count)?;
        self.backend = Some((start, count));
        Ok(start)
    }
}

struct Tree<'a> {
    nodes: Vec<Node>,
    children: Vec<Vec<usize>>,
    backend: i32,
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

impl<'a> Tree<'a> {
    fn new(nodes: Vec<Node>, backend: i32, frame: &'a str, url: &'a str, include_space: bool) -> Self {
        let mut children = vec![Vec::new(); nodes.len()];
        for (index, node) in nodes.iter().enumerate().skip(1) {
            if !include_space && matches!(&node.kind, NodeKind::Text(text) if whitespace(text)) { continue; }
            children[node.parent as usize].push(index);
        }
        Self { nodes, children, backend, frame, url }
    }

    fn node(&self, session: &Attachment, params: Option<&[u8]>) -> Result<usize> {
        let [front, back, object] = fields(params, [
            optional("nodeId", FieldKind::Int), optional("backendNodeId", FieldKind::Int),
            optional("objectId", FieldKind::String),
        ])?;
        match (front, back, object) {
            (Some(FieldValue::Int(id)), None, None) => session.lookup(id),
            (None, Some(FieldValue::Int(id)), None) => {
                let index = id.checked_sub(self.backend).ok_or_else(missing)? as usize;
                if index < self.nodes.len() { Ok(index) } else { Err(missing()) }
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
        let backend = self.backend + index as i32;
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
                    if bind && session.bindings[index] == Binding::Hidden { session.bindings[index] = Binding::Exposed; }
                    let id = session.frontend(index);
                    self.header(&mut out, index, id, parent);
                    if matches!(self.nodes[index].kind, NodeKind::Document | NodeKind::Element { .. }) {
                        let children = &self.children[index];
                        out.push_str(&format!(r#","childNodeCount":{}"#, children.len()));
                        let text = matches!(children.as_slice(), [only] if matches!(self.nodes[*only].kind, NodeKind::Text(_)));
                        if depth > 0 || text {
                            if bind { session.bindings[index] = Binding::Expanded; }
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
            if depth == 0 || self.children[index].is_empty() { continue; }
            if session.bindings[index] == Binding::Expanded {
                if depth > 1 {
                    work.extend(self.children[index].iter().rev().map(|child| (*child, depth - 1)));
                }
                continue;
            }
            let parent = session.frontend(index);
            let mut event = format!(r#"{{"method":"DOM.setChildNodes","params":{{"parentId":{parent},"nodes":["#);
            for (n, &child) in self.children[index].iter().enumerate() {
                if n > 0 { event.push(','); }
                event.push_str(&self.subtree(session, child, depth - 1, Exposure::Bind, Some(parent))?);
            }
            event.push_str("]}}");
            session.client.notify(event.as_bytes());
            session.bindings[index] = Binding::Expanded;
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
            if session.frontend(current) == 0 { parents.push(parent); }
            current = parent;
        }
        for parent in parents.into_iter().rev() { self.expand(session, parent, 1)?; }
        Ok(session.frontend(node))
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

fn frontend(session: &Attachment, params: Option<&[u8]>) -> Result<usize> {
    let [id] = fields(params, [required("nodeId", FieldKind::Int)])?;
    let Some(FieldValue::Int(id)) = id else { return Err(Error::Invalid("nodeId".into())); };
    session.lookup(id)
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
                let session = self.dom.session(client);
                if session.whitespace != include {
                    session.bindings.clear();
                    session.whitespace = include;
                }
                return Ok("{}".into());
            }
            Command::Disable => {
                self.dom.sessions.retain(|s| !client.same_session(&s.client));
                return Ok("{}".into());
            }
            Command::Counters => {
                let (nodes, listeners) = self.page.counters()?;
                return Ok(format!(r#"{{"documents":1,"nodes":{nodes},"jsEventListeners":{listeners}}}"#));
            }
            Command::Document => {
                let depth = depth(params, 2)?;
                let nodes = self.page.snapshot()?;
                let count = nodes.len();
                let backend = self.dom.backend(count)?;
                let start = self.dom.ids.reserve(count)?;
                let session = self.dom.session(client);
                let tree = Tree::new(nodes, backend, &self.frame, self.document.url(), session.whitespace);
                session.start = start;
                session.bindings = vec![Binding::Hidden; count];
                let root = tree.subtree(session, 0, depth, Exposure::Bind, None)?;
                return Ok(format!(r#"{{"root":{root}}}"#));
            }
            Command::Inspect(inspection) => inspection,
        };
        let nodes = self.page.snapshot()?;
        let backend = self.dom.backend(nodes.len())?;
        let mut transient = Attachment::new(client);
        let session = self.dom.sessions.iter_mut().find(|s| client.same_session(&s.client)).unwrap_or(&mut transient);
        let tree = Tree::new(nodes, backend, &self.frame, self.document.url(), session.whitespace);
        match inspection {
            Inspection::Describe => {
                let index = tree.node(session, params)?;
                let node = tree.subtree(session, index, depth(params, 0)?, Exposure::Describe, None)?;
                Ok(format!(r#"{{"node":{node}}}"#))
            }
            Inspection::Children => {
                let index = frontend(session, params)?;
                let depth = depth(params, 1)?;
                if depth == 0 { return Err(Error::Invalid("Depth must be positive or -1".into())); }
                tree.expand(session, index, depth)?;
                Ok("{}".into())
            }
            Inspection::Query => {
                let scope = frontend(session, params)?;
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
                let index = frontend(session, params)?;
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
                let models = self.page.boxes(self.width, self.height, &tree.nodes)?;
                tree.geometry(session, query, params, &models, self.width, self.height)
            }
        }
    }
}
