use web_protocol::{BoxModel, NodeKind, Rect};

use crate::browser::Page;

use super::{Attachment, Error, FieldKind, FieldValue, Geometry, Result, Tree, fields, optional, quote, required};

fn quad(rect: Rect) -> String {
    let Rect { x, y, width, height } = rect;
    let right = x + width;
    let bottom = y + height;
    format!("[{x},{y},{right},{y},{right},{bottom},{x},{bottom}]")
}

fn model(boxes: &BoxModel) -> String {
    let BoxModel { content, padding, border, margin, .. } = *boxes;
    format!(
        r#"{{"model":{{"content":{},"padding":{},"border":{},"margin":{},"width":{},"height":{}}}}}"#,
        quad(content), quad(padding), quad(border), quad(margin), border.width.round(), border.height.round(),
    )
}

fn metrics(models: &[BoxModel], width: u32, height: u32) -> Result<String> {
    if models.iter().any(|m| {
        let rect = m.border;
        rect.x + rect.width > f64::from(width) || rect.y + rect.height > f64::from(height)
    }) {
        return Err(Error::Unavailable("Scrollable viewports are unsupported".into()));
    }
    let layout = format!(r#"{{"pageX":0,"pageY":0,"clientWidth":{width},"clientHeight":{height}}}"#);
    let visual = format!(r#"{{"offsetX":0,"offsetY":0,"pageX":0,"pageY":0,"clientWidth":{width},"clientHeight":{height},"scale":1,"zoom":1}}"#);
    let content = format!(r#"{{"x":0,"y":0,"width":{width},"height":{height}}}"#);
    Ok(format!(
        r#"{{"layoutViewport":{layout},"visualViewport":{visual},"contentSize":{content},"cssLayoutViewport":{layout},"cssVisualViewport":{visual},"cssContentSize":{content}}}"#,
    ))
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
        let index = page.hit_test(width, height, x as u32, y as u32, &self.nodes)?
            .or_else(|| self.nodes.iter().position(|node| node.parent == 0
                && matches!(&node.kind, NodeKind::Element { tag, .. } if tag == "html")))
            .ok_or_else(missing)?;
        let backend = self.backend + index as i32;
        let frontend = if session.frontend(0) != 0 {
            format!(r#","nodeId":{}"#, self.reveal(session, 0, index)?)
        } else { String::new() };
        Ok(format!(r#"{{"backendNodeId":{backend},"frameId":{}{frontend}}}"#, quote(self.frame)))
    }

    pub(super) fn geometry(&self, session: &mut Attachment, query: Geometry, params: Option<&[u8]>,
        page: &mut Page, width: u32, height: u32) -> Result<String> {
        match query {
            Geometry::Location => self.locate(session, params, page, width, height),
            Geometry::Metrics => metrics(&page.boxes(width, height, &self.nodes)?, width, height),
            Geometry::Quads => {
                let index = self.node(session, params)?;
                if !matches!(self.nodes[index].kind, NodeKind::Element { .. }) {
                    return Ok(r#"{"quads":[]}"#.into());
                }
                let rects = page.client_rects(width, height, index as u32)?;
                let mut out = String::from(r#"{"quads":["#);
                for (n, rect) in rects.into_iter().enumerate() {
                    if n != 0 { out.push(','); }
                    out.push_str(&quad(rect));
                }
                out.push_str("]}");
                Ok(out)
            }
            Geometry::Model | Geometry::ScrollIntoView => {
                let index = self.node(session, params)?;
                let models = page.boxes(width, height, &self.nodes)?;
                let boxes = models.iter().find(|m| m.node as usize == index);
                let boxes = boxes.ok_or_else(|| Error::Unavailable("Could not compute box model.".into()))?;
                if matches!(query, Geometry::Model) { return Ok(model(boxes)); }
                let [rect] = fields(params, [optional("rect", FieldKind::Object)])?;
                if rect.is_some() { return Err(Error::Unavailable("Partial scroll targets are unsupported".into())); }
                let rect = boxes.border;
                if rect.x < 0. || rect.y < 0. || rect.x + rect.width > f64::from(width)
                    || rect.y + rect.height > f64::from(height) {
                    return Err(Error::Unavailable("Scrolling is unsupported".into()));
                }
                Ok("{}".into())
            }
        }
    }
}
