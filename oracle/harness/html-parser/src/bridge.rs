use html5ever::ns;
use crate::sink::{Arena, Kind, Id};
use web_dom::{Tree, Data, Element, Buf};
use js_engine::Context;

pub type Result<T> = std::result::Result<T, &'static str>;

pub struct Bridge<'a> {
    pub tree: Tree<'a>,
    order: Vec<(Id, usize, usize)>,
}

impl<'a> Bridge<'a> {
    pub fn new(cx: &'a Context) -> Result<Self> {
        Ok(Self { tree: Tree::new(cx).map_err(|_| "oom")?, order: vec![(0, 0, 0)] })
    }

    pub fn project(&mut self, dom: &Arena, finish: bool) -> Result<()> {
        let mut stack = vec![(0, 0)];
        let mut index = 0;
        while let Some((id, parent)) = stack.pop() {
            if index >= dom.nodes.len() { return Err("cycle"); }
            let node = &dom.nodes[id];
            if index < self.order.len() {
                let (prior, old_parent, revision) = self.order[index];
                if prior != id || old_parent != parent { return Err("published-move"); }
                if revision != node.revision { return Err("published-edit"); }
            } else {
                let data = match &node.data {
                    Kind::Document | Kind::Fragment => return Err("fragment"),
                    Kind::Text(t) => Data::Text(t.clone()),
                    Kind::Comment(t) => Data::Comment(t.clone()),
                    Kind::Doctype(n, p, s) if n == "html" && p.is_empty() && s.is_empty() => Data::Doctype,
                    Kind::Doctype(..) => return Err("doctype"),
                    Kind::Instruction(..) => return Err("pi"),
                    Kind::Element(_, _, Some(_), _) => return Err("template"),
                    Kind::Element(name, attrs, _, _) => {
                        if name.ns != ns!(html) { return Err("namespace"); }
                        let mut attributes = Buf::new();
                        for a in attrs {
                            if a.name.ns != ns!() { return Err("attr-namespace"); }
                            attributes.push((a.name.local.to_string(), a.value.to_string()));
                        }
                        Data::Element(Element { tag: name.local.to_string(), attributes })
                    }
                };
                while self.tree.current() != parent {
                    if self.tree.current() == 0 { return Err("reopen"); }
                    self.tree.close().map_err(|_| "close")?;
                }
                self.tree.append(data).map_err(|_| "append")?;
                self.order.push((id, parent, node.revision));
            }
            for &child in node.children.iter().rev() { stack.push((child, index)); }
            index += 1;
        }
        if self.order.len() != index { return Err("removal"); }
        self.tree.checkpoint().map_err(|_| "checkpoint")?;
        if finish {
            while self.tree.current() != 0 { self.tree.close().map_err(|_| "closing element")?; }
            self.tree.close().map_err(|_| "closing document")?;
        }
        Ok(())
    }
}
