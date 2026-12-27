#[cfg(test)]
mod tests;

use std::io;
use std::num::NonZeroU32;

use web_protocol::{Change, Changes, Node, NodeKind, MAX_DOM, MAX_NODES};

use super::{Attachment, Document, Error, Exposure, RendererClient, Result, Tab, Tree, quote, whitespace};

fn invalid() -> Error { Error::Page(io::ErrorKind::InvalidData.into()) }

fn full() -> Error { Error::Unavailable("DOM snapshot limit reached".into()) }

#[derive(Default)]
struct Events {
    bytes: usize,
    pending: Vec<(RendererClient, String)>,
}

impl Events {
    fn send(&mut self, session: &Attachment, method: &str, params: String) -> Result<()> {
        let message = format!(r#"{{"method":"DOM.{method}","params":{{{params}}}}}"#);
        self.bytes += message.len();
        if self.bytes > MAX_DOM { return Err(Error::Unavailable("DOM event limit reached".into())); }
        self.pending.push((session.client.clone(), message));
        Ok(())
    }

    fn publish(self) {
        for (client, message) in self.pending { client.notify(message.as_bytes()); }
    }
}

impl Attachment {
    fn forget(&mut self, tree: &Tree<'_>, root: usize) {
        let mut work = vec![root];
        while let Some(index) = work.pop() {
            let key = tree.nodes[index].key;
            self.bindings.unbind(key);
            if self.expanded.remove(&key) { work.extend_from_slice(&tree.children[index]); }
        }
    }
}

enum ChildChange { Inserted, Removed }

impl Tree<'_> {
    fn child_changed(&self, events: &mut Events, session: &mut Attachment, index: usize, change: ChildChange) -> Result<()> {
        let node = &self.nodes[index];
        let parent = node.parent as usize;
        let parent_id = session.bindings.get(&self.nodes[parent]);
        if parent_id == 0 { return Ok(()); }
        if !session.expanded.contains(&self.nodes[parent].key) {
            let count = self.shown(parent, session).len();
            return events.send(session, "childNodeCountUpdated", format!(r#""nodeId":{parent_id},"childNodeCount":{count}"#));
        }
        if matches!(change, ChildChange::Removed) {
            let id = session.bindings.get(node);
            if id == 0 { return Err(invalid()); }
            session.forget(self, index);
            return events.send(session, "childNodeRemoved", format!(r#""parentNodeId":{parent_id},"nodeId":{id}"#));
        }
        let children = self.shown(parent, session);
        let at = children.iter().position(|&n| n == index).ok_or_else(invalid)?;
        let previous = if at == 0 { 0 } else {
            let id = session.bindings.get(&self.nodes[children[at - 1]]);
            if id == 0 { return Err(invalid()); }
            id
        };
        let child = self.subtree(session, index, 0, Exposure::Bind, None)?;
        events.send(session, "childNodeInserted",
            format!(r#""parentNodeId":{parent_id},"previousNodeId":{previous},"node":{child}"#))
    }
}

fn payload(node: &Node) -> Result<usize> {
    match &node.kind {
        NodeKind::Document | NodeKind::Doctype => Ok(0),
        NodeKind::Element { tag, attributes } => NodeKind::element_payload_len(tag, attributes),
        NodeKind::Text(text) | NodeKind::Comment(text) => NodeKind::text_payload_len(text),
    }.map_err(|error| match error {
        web_protocol::Error::AttachmentTooLarge => full(),
        _ => invalid(),
    })
}

impl Document {
    fn check_move(&self, index: usize, parent: usize, before: Option<usize>) -> Result<()> {
        if !matches!(self.nodes[parent].kind, NodeKind::Document | NodeKind::Element { .. })
            || before.is_some_and(|i| self.nodes[i].parent as usize != parent)
            || matches!(self.nodes[index].kind, NodeKind::Document | NodeKind::Doctype)
            || (parent == 0 && !matches!(self.nodes[index].kind, NodeKind::Comment(_))) {
            return Err(invalid());
        }
        let mut ancestor = parent;
        while ancestor != 0 {
            if ancestor == index { return Err(invalid()); }
            ancestor = self.nodes[ancestor].parent as usize;
        }
        Ok(())
    }

    fn apply(&mut self, edits: Vec<Change>, sessions: &mut [Attachment], frame: &str, url: &str) -> Result<Events> {
        let mut events = Events::default();
        let mut positions = vec![None; MAX_NODES + 1];
        let mut size = Node::snapshot_overhead(self.nodes.len()).map_err(|_| invalid())?;
        for (index, node) in self.nodes.iter().enumerate() {
            let slot = positions.get_mut(node.key.get() as usize).ok_or_else(invalid)?;
            if slot.replace(index).is_some() { return Err(invalid()); }
            size += payload(node)?;
        }
        let position = |key: NonZeroU32| {
            positions.get(key.get() as usize).copied().flatten().ok_or_else(invalid)
        };
        for edit in edits {
            match edit {
                Change::Attribute { node, name, value } => {
                    let index = position(node)?;
                    let element = &mut self.nodes[index];
                    size -= payload(element)?;
                    let NodeKind::Element { attributes, .. } = &mut element.kind else { return Err(invalid()); };
                    let slot = attributes.iter().position(|(key, _)| key == &name);
                    match (slot, &value) {
                        (Some(i), Some(text)) if attributes[i].1 != *text => attributes[i].1 = text.clone(),
                        (None, Some(text)) => attributes.push((name.clone(), text.clone())),
                        (Some(i), None) => { attributes.remove(i); }
                        _ => return Err(invalid()),
                    }
                    size += payload(element)?;
                    for session in sessions.iter() {
                        let id = session.bindings.get(element);
                        if id == 0 { continue; }
                        let mut params = format!(r#""nodeId":{id},"name":{}"#, quote(&name));
                        if let Some(text) = &value {
                            params.push_str(&format!(r#","value":{}"#, quote(text)));
                            events.send(session, "attributeModified", params)?;
                        } else {
                            events.send(session, "attributeRemoved", params)?;
                        }
                    }
                }
                Change::CharacterData { node, data } => {
                    let index = position(node)?;
                    let previous = self.hidden[index];
                    let target = &mut self.nodes[index];
                    size -= payload(target)?;
                    size += NodeKind::text_payload_len(&data).map_err(|_| invalid())?;
                    self.hidden[index] = matches!(target.kind, NodeKind::Text(_)) && whitespace(&data);
                    let (NodeKind::Text(text) | NodeKind::Comment(text)) = &mut target.kind else {
                        return Err(invalid());
                    };
                    *text = data;
                    let value = quote(text);
                    let tree = self.tree(frame, url);
                    for session in sessions.iter_mut() {
                        if !session.whitespace && previous != self.hidden[index] {
                            let change = if previous { ChildChange::Inserted } else { ChildChange::Removed };
                            tree.child_changed(&mut events, session, index, change)?;
                        } else {
                            let id = session.bindings.get(&self.nodes[index]);
                            if id == 0 { continue; }
                            events.send(session, "characterDataModified",
                                format!(r#""nodeId":{id},"characterData":{value}"#))?;
                        }
                    }
                }
                Change::Move { node, parent, before } => {
                    let index = position(node)?;
                    let parent = position(parent)?;
                    let before = before.map(position).transpose()?;
                    self.check_move(index, parent, before)?;
                    let old = self.nodes[index].parent as usize;
                    let from = self.children[old].iter().position(|&i| i == index).ok_or_else(invalid)?;
                    self.children[old].remove(from);
                    for session in sessions.iter_mut() {
                        if !session.whitespace && self.hidden[index] { continue; }
                        self.tree(frame, url).child_changed(&mut events, session, index, ChildChange::Removed)?;
                    }
                    let children = &mut self.children[parent];
                    let at = match before {
                        Some(next) => children.iter().position(|&i| i == next).ok_or_else(invalid)?,
                        None => children.len(),
                    };
                    children.insert(at, index);
                    self.nodes[index].parent = parent as u32;
                    for session in sessions.iter_mut() {
                        if !session.whitespace && self.hidden[index] { continue; }
                        self.tree(frame, url).child_changed(&mut events, session, index, ChildChange::Inserted)?;
                    }
                }
            }
            if size > MAX_DOM { return Err(full()); }
        }
        Ok(events)
    }
}

impl Tab {
    pub(in crate::devtools) fn report_changes(&mut self) -> io::Result<()> {
        let Some(observed) = self.dom.observed.as_mut() else { return Ok(()); };
        self.dom.sessions.retain(|s| s.client.is_active());
        if self.dom.sessions.is_empty() {
            self.dom.observed = None;
            return self.page.disable_changes();
        }
        let error = match self.page.drain_changes() {
            Ok(Changes::Batch(edits)) if edits.is_empty() => return Ok(()),
            Ok(Changes::Batch(edits)) => match observed.apply(edits, &mut self.dom.sessions, &self.frame, self.document.url()) {
                Ok(events) => {
                    events.publish();
                    return Ok(());
                }
                Err(Error::Page(error)) => Some(error),
                Err(Error::Unavailable(_)) => None,
                Err(error @ (Error::Unknown | Error::Invalid(_) | Error::Copy(_))) => {
                    Some(io::Error::new(io::ErrorKind::InvalidData, error.message().1.into_owned()))
                }
            },
            Ok(Changes::Overflow) => None,
            Ok(Changes::Disabled) => Some(io::ErrorKind::InvalidData.into()),
            Err(error) => Some(error),
        };
        self.dom.observed = None;
        for session in &mut self.dom.sessions { session.reset(); }
        self.dom.updated();
        if let Some(error) = error {
            self.page.terminate();
            return Err(error);
        }
        self.page.disable_changes()
    }
}
