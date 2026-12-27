use html5ever::ns;
use crate::sink::{Arena, Kind, Id};
use web_dom::{Tree, Data, Element, Buf};
use js_engine::Context;

pub type Result<T> = std::result::Result<T, Rejection>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    Dom(web_dom::Error),
    Allocation, Cycle, PublishedMove, PublishedEdit, Fragment, Doctype, ProcessingInstruction,
    Template, Namespace, AttributeNamespace, Reopen, Close, Append, Removal, Checkpoint,
    CloseElement, CloseDocument, ScriptBudget, Detached, Reparent, Attribute, CharacterData, Insertion,
}

impl Rejection {
    pub fn label(self) -> &'static str {
        match self {
            Self::Dom(web_dom::Error::Limit) => "dom-limit",
            Self::Dom(web_dom::Error::Unsupported(_)) => "dom-unsupported",
            Self::Allocation => "oom",
            Self::Cycle => "cycle",
            Self::PublishedMove => "published-move",
            Self::PublishedEdit => "published-edit",
            Self::Fragment => "fragment",
            Self::Doctype => "doctype",
            Self::ProcessingInstruction => "pi",
            Self::Template => "template",
            Self::Namespace => "namespace",
            Self::AttributeNamespace => "attr-namespace",
            Self::Reopen => "reopen",
            Self::Close => "close",
            Self::Append => "append",
            Self::Removal => "removal",
            Self::Checkpoint => "checkpoint",
            Self::CloseElement => "closing element",
            Self::CloseDocument => "closing document",
            Self::ScriptBudget => "script budget",
            Self::Detached => "detached",
            Self::Reparent => "reparent",
            Self::Attribute => "attribute",
            Self::CharacterData => "character-data",
            Self::Insertion => "insertion",
        }
    }
}

pub struct Bridge<'a> {
    pub tree: Tree<'a>,
    order: Vec<(Id, usize, usize)>,
}

impl<'a> Bridge<'a> {
    pub fn new(cx: &'a Context) -> Result<Self> {
        Ok(Self { tree: Tree::new(cx).map_err(|_| Rejection::Allocation)?, order: vec![(0, 0, 0)] })
    }

    pub fn project(&mut self, dom: &Arena, finish: bool) -> Result<()> {
        let mut stack = vec![(0, 0)];
        let mut index = 0;
        while let Some((id, parent)) = stack.pop() {
            if index >= dom.nodes.len() { return Err(Rejection::Cycle); }
            let node = &dom.nodes[id];
            if index < self.order.len() {
                let (prior, old_parent, revision) = self.order[index];
                if prior != id || old_parent != parent { return Err(Rejection::PublishedMove); }
                if revision != node.revision { return Err(Rejection::PublishedEdit); }
            } else {
                let data = match &node.data {
                    Kind::Document | Kind::Fragment => return Err(Rejection::Fragment),
                    Kind::Text(t) => Data::Text(t.clone()),
                    Kind::Comment(t) => Data::Comment(t.clone()),
                    Kind::Doctype(n, p, s) if n == "html" && p.is_empty() && s.is_empty() => Data::Doctype,
                    Kind::Doctype(..) => return Err(Rejection::Doctype),
                    Kind::Instruction(..) => return Err(Rejection::ProcessingInstruction),
                    Kind::Element(_, _, Some(_), _) => return Err(Rejection::Template),
                    Kind::Element(name, attrs, _, _) => {
                        if name.ns != ns!(html) { return Err(Rejection::Namespace); }
                        let mut attributes = Buf::new();
                        for a in attrs {
                            if a.name.ns != ns!() { return Err(Rejection::AttributeNamespace); }
                            attributes.push((a.name.local.to_string(), a.value.to_string()));
                        }
                        Data::Element(Element { tag: name.local.to_string(), attributes })
                    }
                };
                while self.tree.current() != parent {
                    if self.tree.current() == 0 { return Err(Rejection::Reopen); }
                    self.tree.close().map_err(|_| Rejection::Close)?;
                }
                self.tree.append(data).map_err(|_| Rejection::Append)?;
                self.order.push((id, parent, node.revision));
            }
            for &child in node.children.iter().rev() { stack.push((child, index)); }
            index += 1;
        }
        if self.order.len() != index { return Err(Rejection::Removal); }
        self.tree.checkpoint().map_err(|_| Rejection::Checkpoint)?;
        if finish {
            while self.tree.current() != 0 { self.tree.close().map_err(|_| Rejection::CloseElement)?; }
            self.tree.close().map_err(|_| Rejection::CloseDocument)?;
        }
        Ok(())
    }
}
