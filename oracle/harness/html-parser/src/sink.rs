use html5ever::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::StrTendril;
use html5ever::{QualName, Attribute, ns};
use std::borrow::Cow;
use std::cell::{Ref, RefCell};

pub type Id = usize;

pub enum Kind {
    Document,
    Fragment,
    Doctype(String, String, String),
    Text(String),
    Comment(String),
    Element(QualName, Vec<Attribute>, Option<Id>, bool),
    Instruction(String, String),
}

pub struct Node {
    pub data: Kind,
    pub children: Vec<Id>,
    pub parent: Option<Id>,
    pub revision: usize,
}

#[derive(Default)]
pub struct Arena {
    pub nodes: Vec<Node>,
}

impl Arena {
    pub fn add(&mut self, data: Kind) -> Id {
        let id = self.nodes.len();
        assert!(id < web_dom::MAX_NODES);
        self.nodes.push(Node { data, children: vec![], parent: None, revision: 0 });
        id
    }
    pub fn detach(&mut self, id: Id) {
        if let Some(parent) = self.nodes[id].parent.take() {
            let children = &mut self.nodes[parent].children;
            let position = children.iter().position(|&key| key == id).unwrap();
            children.remove(position);
        }
    }
    pub fn insert(&mut self, parent: Id, before: Option<Id>, input: NodeOrText<Id>) {
        if let NodeOrText::AppendNode(id) = input { self.detach(id); }
        let children = &self.nodes[parent].children;
        let position = match before {
            Some(id) => {
                children.iter().position(|&key| key == id).unwrap()
            }
            None => children.len(),
        };
        let id = match input {
            NodeOrText::AppendNode(id) => id,
            NodeOrText::AppendText(text) => {
                if let Some(index) = position.checked_sub(1) {
                    let prior = children[index];
                    if let Kind::Text(value) = &mut self.nodes[prior].data {
                        value.push_str(&text);
                        self.nodes[prior].revision += 1;
                        return;
                    }
                }
                self.add(Kind::Text(text.to_string()))
            }
        };
        self.nodes[id].parent = Some(parent);
        self.nodes[parent].children.insert(position, id);
    }
}

pub struct Sink(pub RefCell<Arena>);

impl Default for Sink {
    fn default() -> Self {
        let mut arena = Arena::default();
        arena.add(Kind::Document);
        Self(RefCell::new(arena))
    }
}

impl TreeSink for Sink {
    type Handle = Id;
    type Output = Arena;
    type ElemName<'a> = Ref<'a, QualName>;
    fn finish(self) -> Arena { self.0.into_inner() }
    fn get_document(&self) -> Id { 0 }
    fn parse_error(&self, _: Cow<'static, str>) {}
    fn same_node(&self, a: &Id, b: &Id) -> bool { a == b }
    fn elem_name(&self, id: &Id) -> Ref<'_, QualName> {
        Ref::map(self.0.borrow(), |dom| match &dom.nodes[*id].data {
            Kind::Element(name, ..) => name,
            _ => panic!("non-element"),
        })
    }
    fn set_quirks_mode(&self, _: QuirksMode) {}
    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> Id {
        let mut dom = self.0.borrow_mut();
        let fragment = flags.template.then(|| dom.add(Kind::Fragment));
        dom.add(Kind::Element(name, attrs, fragment, flags.mathml_annotation_xml_integration_point))
    }
    fn is_mathml_annotation_xml_integration_point(&self, id: &Id) -> bool {
        matches!(self.0.borrow().nodes[*id].data, Kind::Element(_, _, _, true))
    }
    fn create_comment(&self, value: StrTendril) -> Id {
        self.0.borrow_mut().add(Kind::Comment(value.to_string()))
    }
    fn create_pi(&self, target: StrTendril, contents: StrTendril) -> Id {
        self.0.borrow_mut().add(Kind::Instruction(target.to_string(), contents.to_string()))
    }
    fn append(&self, parent: &Id, child: NodeOrText<Id>) {
        self.0.borrow_mut().insert(*parent, None, child);
    }
    fn append_based_on_parent_node(&self, elem: &Id, previous: &Id, child: NodeOrText<Id>) {
        let parent = self.0.borrow().nodes[*elem].parent;
        if let Some(p) = parent {
            self.0.borrow_mut().insert(p, Some(*elem), child);
        } else {
            self.append(previous, child);
        }
    }
    fn append_doctype_to_document(&self, name: StrTendril, public: StrTendril, system: StrTendril) {
        let mut dom = self.0.borrow_mut();
        let node = dom.add(Kind::Doctype(name.to_string(), public.to_string(), system.to_string()));
        dom.insert(0, None, NodeOrText::AppendNode(node));
    }
    fn get_template_contents(&self, id: &Id) -> Id {
        match self.0.borrow().nodes[*id].data {
            Kind::Element(_, _, Some(fragment), _) => fragment,
            _ => panic!("template missing"),
        }
    }
    fn append_before_sibling(&self, sib: &Id, input: NodeOrText<Id>) {
        let mut dom = self.0.borrow_mut();
        let p = dom.nodes[*sib].parent.unwrap();
        dom.insert(p, Some(*sib), input);
    }
    fn add_attrs_if_missing(&self, id: &Id, attrs: Vec<Attribute>) {
        let mut dom = self.0.borrow_mut();
        let Kind::Element(_, original, ..) = &mut dom.nodes[*id].data else { panic!() };
        let start = original.len();
        for attr in attrs {
            if !original.iter().any(|a| a.name == attr.name) { original.push(attr); }
        }
        if start != original.len() { dom.nodes[*id].revision += 1; }
    }
    fn remove_from_parent(&self, target: &Id) { self.0.borrow_mut().detach(*target); }
    fn reparent_children(&self, node: &Id, parent: &Id) {
        let mut dom = self.0.borrow_mut();
        let children = std::mem::take(&mut dom.nodes[*node].children);
        for id in &children { dom.nodes[*id].parent = Some(*parent); }
        dom.nodes[*parent].children.extend(children);
    }
}

fn qname(q: &QualName) -> String {
    let prefix = if q.ns == ns!(html) || q.ns == ns!() { "" }
        else if q.ns == ns!(svg) { "svg " }
        else if q.ns == ns!(mathml) { "math " }
        else if q.ns == ns!(xml) { "xml " }
        else if q.ns == ns!(xmlns) { "xmlns " }
        else if q.ns == ns!(xlink) { "xlink " }
        else { panic!("unknown namespace") };
    format!("{prefix}{}", q.local)
}

impl Arena {
    pub fn dump(&self) -> String {
        let mut text = String::from("#document");
        let mut stack = vec![(0, 0)];
        while let Some((id, depth)) = stack.pop() {
            let node = &self.nodes[id];
            match &node.data {
                Kind::Document => {}
                Kind::Fragment => super::line(&mut text, depth, "content"),
                Kind::Text(s) => super::line(&mut text, depth, &format!("\"{s}\"")),
                Kind::Comment(s) => super::line(&mut text, depth, &format!("<!-- {s} -->")),
                Kind::Instruction(target, body) => super::line(&mut text, depth, &format!("<?{target} {body}?>")),
                Kind::Doctype(name, public, system) => {
                    let ids = if public.is_empty() && system.is_empty() { String::new() }
                        else { format!(" \"{public}\" \"{system}\"") };
                    super::line(&mut text, depth, &format!("<!DOCTYPE {name}{ids}>"));
                }
                Kind::Element(name, attrs, template, _) => {
                    super::line(&mut text, depth, &format!("<{}>", qname(name)));
                    super::attrs(&mut text, depth, attrs.iter().map(|a| (qname(&a.name), a.value.to_string())).collect());
                    if let Some(child) = template { stack.push((*child, depth + 1)); }
                }
            }
            for &child in node.children.iter().rev() { stack.push((child, depth+1)); }
        }
        text
    }
}
