use web_protocol::{BoxModel, NodeKind, Rect};

use crate::browser::Page;

use super::{Attachment, Error, FieldKind, FieldValue, Geometry, Result, Tree, fields, optional, quote, required};

fn quad(rect: Rect) -> String {
    let Rect { x, y, width, height } = rect;
    let right = x + width;
    let bottom = y + height;
    format!("[{x},{y},{right},{y},{right},{bottom},{x},{bottom}]")
}

fn model([content, padding, border, margin]: [Rect; 4], width: f64, height: f64) -> String {
    format!(
        r#"{{"model":{{"content":{},"padding":{},"border":{},"margin":{},"width":{width},"height":{height}}}}}"#,
        quad(content), quad(padding), quad(border), quad(margin),
    )
}

fn viewport(width: u32, height: u32) -> Rect {
    Rect { x: 0., y: 0., width: f64::from(width), height: f64::from(height) }
}

impl Tree<'_> {
    fn locate(&self, session: &mut Attachment, params: Option<&[u8]>, page: &mut Page,
        width: u32, height: u32) -> Result<String> {
        let [x, y, _, _] = fields(params, [
            required("x", FieldKind::Int), required("y", FieldKind::Int),
            optional("includeUserAgentShadowDOM", FieldKind::Bool), optional("ignorePointerEventsNone", FieldKind::Bool),
        ])?;
        let (Some(FieldValue::Int(x)), Some(FieldValue::Int(y))) = (x, y) else {
            return Err(Error::Invalid("Expected integer coordinates".into()));
        };
        let missing = || Error::Unavailable("No node found at given location".into());
        if x < 0 || y < 0 || x as u32 >= width || y as u32 >= height { return Err(missing()); }
        let index = match page.hit_test(width, height, x as u32, y as u32, &self.nodes)? {
            Some(index) => index,
            None => {
                let view = page.viewport(width, height)?;
                if x as u32 >= view.client_width || y as u32 >= view.client_height { return Err(missing()); }
                self.nodes.iter().position(|node| node.parent == 0
                    && matches!(&node.kind, NodeKind::Element { tag, .. } if tag == "html")).ok_or_else(missing)?
            }
        };
        let backend = self.backend[index];
        let frontend = if session.bindings.get(&self.nodes[0]) != 0 {
            format!(r#","nodeId":{}"#, self.reveal(session, 0, index)?)
        } else { String::new() };
        Ok(format!(r#"{{"backendNodeId":{backend},"frameId":{}{frontend}}}"#, quote(self.frame)))
    }

    pub(super) fn geometry(&self, session: &mut Attachment, query: Geometry, params: Option<&[u8]>,
        page: &mut Page, width: u32, height: u32) -> Result<String> {
        match query {
            Geometry::Location => self.locate(session, params, page, width, height),
            Geometry::Quads => {
                let index = self.node(session, params)?;
                let rects = match self.nodes[index].kind {
                    NodeKind::Document => vec![viewport(width, height)],
                    NodeKind::Text(_) | NodeKind::Element { .. } => page.content_quads(width, height, index as u32)?,
                    NodeKind::Doctype | NodeKind::Comment(_) => Vec::new(),
                };
                let mut out = String::from(r#"{"quads":["#);
                for (n, rect) in rects.into_iter().enumerate() {
                    if n != 0 { out.push(','); }
                    out.push_str(&quad(rect));
                }
                out.push_str("]}");
                Ok(out)
            }
            Geometry::Model => {
                let index = self.node(session, params)?;
                let missing = || Error::Unavailable("Could not compute box model.".into());
                match self.nodes[index].kind {
                    NodeKind::Document => {
                        let rect = viewport(width, height);
                        Ok(model([rect; 4], rect.width, rect.height))
                    }
                    NodeKind::Text(_) => {
                        let rect = page.inspector_bounds(width, height, index as u32)?.ok_or_else(missing)?;
                        let w = (rect.x + rect.width).ceil() - rect.x.floor();
                        let h = (rect.y + rect.height).ceil() - rect.y.floor();
                        Ok(model([rect; 4], w, h))
                    }
                    NodeKind::Element { .. } => {
                        let boxes = page.boxes(width, height, &self.nodes)?;
                        let BoxModel { content, padding, border, margin, .. } = boxes.into_iter()
                            .find(|m| m.node as usize == index).ok_or_else(missing)?;
                        Ok(model([content, padding, border, margin], border.width.round(), border.height.round()))
                    }
                    NodeKind::Doctype | NodeKind::Comment(_) => Err(missing()),
                }
            }
            Geometry::ScrollIntoView => {
                let index = self.node(session, params)?;
                if !matches!(self.nodes[index].kind, NodeKind::Element { .. }) {
                    return Err(Error::Unavailable("Node is not an element".into()));
                }
                let [rect] = fields(params, [optional("rect", FieldKind::Object)])?;
                if rect.is_some() { return Err(Error::Unavailable("Partial scroll targets are unsupported".into())); }
                page.reveal(width, height, index as u32)?;
                Ok("{}".into())
            }
        }
    }
}
