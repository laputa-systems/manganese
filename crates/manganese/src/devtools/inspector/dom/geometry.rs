use web_protocol::{BoxModel, Rect};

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

fn hit(rect: Rect, x: f64, y: f64) -> bool {
    rect.width > 0. && rect.height > 0. && x < rect.x + rect.width && x + 1. > rect.x
        && y < rect.y + rect.height && y + 1. > rect.y
}

impl Tree<'_> {
    fn locate(&self, session: &mut Attachment, params: Option<&[u8]>, models: &[BoxModel],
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
        let found = models.iter().rev().find(|m| hit(m.border, f64::from(x), f64::from(y)))
            .or_else(|| models.first().filter(|m| self.nodes[m.node as usize].parent == 0)).ok_or_else(missing)?;
        let index = found.node as usize;
        let backend = self.backend + index as i32;
        let frontend = if session.frontend(0) != 0 {
            format!(r#","nodeId":{}"#, self.reveal(session, 0, index)?)
        } else { String::new() };
        Ok(format!(r#"{{"backendNodeId":{backend},"frameId":{}{frontend}}}"#, quote(self.frame)))
    }

    pub(super) fn geometry(&self, session: &mut Attachment, query: Geometry, params: Option<&[u8]>,
        models: &[BoxModel], width: u32, height: u32) -> Result<String> {
        match query {
            Geometry::Location => self.locate(session, params, models, width, height),
            Geometry::Metrics => metrics(models, width, height),
            Geometry::Model | Geometry::Quads | Geometry::ScrollIntoView => {
                let index = self.node(session, params)?;
                let boxes = models.iter().find(|m| m.node as usize == index);
                if matches!(query, Geometry::Quads) {
                    let quad = boxes.map(|m| quad(m.border)).unwrap_or_default();
                    return Ok(format!(r#"{{"quads":[{quad}]}}"#));
                }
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
