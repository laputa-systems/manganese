//! Expose the computed document tree and bind light DOM nodes to existing backend IDs.
use std::collections::BTreeMap;
use std::fmt::Write;

use web_protocol::InspectorValue as Value;

use super::{Error, FieldKind, FieldValue, Result, Tab, fields, optional, quote};

struct Accessible {
    id: String,
    parent: Option<usize>,
    depth: usize,
    children: Vec<usize>,
    backend: Option<i32>,
    role: String,
    name: String,
    description: String,
}

fn index(value: &Value) -> Option<usize> {
    let Value::Number(number) = value else { return None; };
    let n = *number as usize;
    (n <= web_protocol::MAX_NODES && n as f64 == *number).then_some(n)
}

fn tree(value: &Value, mut bindings: BTreeMap<usize, i32>) -> Option<Vec<Accessible>> {
    let Value::Array(rows) = value else { return None; };
    if rows.is_empty() { return None; }
    let mut nodes: Vec<Accessible> = Vec::with_capacity(rows.len());
    let mut path = Vec::new();
    for (position, row) in rows.iter().enumerate() {
        let Value::Array(row) = row else { return None; };
        let [parent, key, Value::String(role), Value::String(name), Value::String(description)] = row.as_slice()
            else { return None; };
        let parent = match parent {
            Value::Null if position == 0 => None,
            _ => {
                let parent = index(parent)?;
                let ancestor = nodes.get_mut(parent)?;
                if path.get(ancestor.depth) != Some(&parent) { return None; }
                path.truncate(ancestor.depth + 1);
                ancestor.children.push(position);
                Some(parent)
            }
        };
        let backend = match key {
            Value::Null => None,
            _ => Some(bindings.remove(&index(key)?)?),
        };
        let id = backend.map_or_else(|| format!("ax-{position}"), |id| id.to_string());
        let role = String::from_utf16(role).ok()?;
        let role = match role.as_str() {
            _ if position == 0 => "RootWebArea".into(),
            "text leaf" => "StaticText".into(),
            "iframe" => "Iframe".into(),
            "" => "generic".into(),
            _ => role,
        };
        nodes.push(Accessible {
            id, parent, depth: path.len(), children: Vec::new(), backend, role,
            name: String::from_utf16(name).ok()?, description: String::from_utf16(description).ok()?,
        });
        path.push(position);
    }
    Some(nodes)
}

fn response(nodes: &[Accessible], depth: usize, frame: &str) -> String {
    let mut out = String::from(r#"{"nodes":["#);
    for node in nodes.iter().filter(|node| node.depth <= depth) {
        if let Some(parent) = node.parent {
            let _ = write!(out, r#",{{"parentId":"{}","#, nodes[parent].id);
        } else {
            let _ = write!(out, r#"{{"frameId":{},"#, quote(frame));
        }
        let _ = write!(out, r#""nodeId":"{}","ignored":false,"role":{{"type":"role","value":{}}},"#, node.id, quote(&node.role));
        let _ = write!(out, r#""name":{{"type":"computedString","value":{}}},"#, quote(&node.name));
        if !node.description.is_empty() {
            let _ = write!(out, r#""description":{{"type":"computedString","value":{}}},"#, quote(&node.description));
        }
        if let Some(backend) = node.backend {
            let _ = write!(out, r#""backendDOMNodeId":{backend},"#);
        }
        out.push_str(r#""childIds":["#);
        for (i, child) in node.children.iter().enumerate() {
            if i > 0 { out.push(','); }
            let _ = write!(out, r#""{}""#, nodes[*child].id);
        }
        out.push_str("]}");
    }
    out.push_str("]}");
    out
}

impl Tab {
    pub(super) fn accessibility_tree(&mut self, params: Option<&[u8]>) -> Result<String> {
        let [depth, frame] = fields(params, [optional("depth", FieldKind::Int), optional("frameId", FieldKind::String)])?;
        let depth = match depth {
            None | Some(FieldValue::Int(-1)) => usize::MAX,
            Some(FieldValue::Int(n)) if n >= 0 => n as usize,
            _ => return Err(Error::Invalid("Invalid depth".into())),
        };
        if frame.is_some_and(|id| id != FieldValue::String(self.frame.clone())) {
            return Err(Error::Unavailable("No accessibility tree for this frame".into()));
        }
        let nodes = self.page.snapshot()?;
        let backend = self.dom.backend(&nodes)?;
        let bindings = nodes.iter().map(|node| node.key.get() as usize).zip(backend).collect();
        let tree = tree(&self.page.accessibility()?, bindings)
            .ok_or_else(|| Error::Unavailable("Invalid accessibility tree".into()))?;
        Ok(response(&tree, depth, &self.frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(parent: Value, key: Value) -> Value {
        Value::Array(vec![parent, key, Value::String("textbox".encode_utf16().collect()),
            Value::String("A\"B".encode_utf16().collect()), Value::String(Vec::new())])
    }

    #[test]
    fn reject_unknown_keys_duplicate_nodes_and_closed_parents() {
        let n = Value::Number;
        let root = row(Value::Null, n(1.0));
        let bindings = BTreeMap::from([(1, 71), (2, 72)]);
        for child in [row(n(0.0), n(3.0)), row(n(0.0), n(1.0)), row(n(1.0), n(2.0)),
                      row(Value::Null, n(2.0)), row(n(0.5), n(2.0))] {
            assert!(tree(&Value::Array(vec![root.clone(), child]), bindings.clone()).is_none());
        }
        let rows = Value::Array(vec![root, row(n(0.0), n(2.0)), row(n(0.0), Value::Null), row(n(1.0), Value::Null)]);
        assert!(tree(&rows, bindings).is_none());
    }

    #[test]
    fn computed_names_and_backend_ids_survive_depth_filtering() {
        let rows = Value::Array(vec![row(Value::Null, Value::Number(1.0)), row(Value::Number(0.0), Value::Number(2.0))]);
        let nodes = tree(&rows, BTreeMap::from([(1, 71), (2, 83)])).unwrap();
        let root = response(&nodes, 0, "frame");
        assert!(root.contains(r#""childIds":["83"]"#));
        assert!(!root.contains("textbox"));
        let full = response(&nodes, 1, "frame");
        assert!(full.contains(r#""parentId":"71","nodeId":"83""#));
        assert!(full.contains(r#""backendDOMNodeId":83"#));
        assert!(full.contains(r#""value":"A\"B""#));
        assert!(devtools_endpoint::json_parser::to_cbor(full.as_bytes()).is_ok());
    }
}
