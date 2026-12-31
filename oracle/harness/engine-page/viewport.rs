//! Device scale one in the local fixture.
use std::ffi::{c_int, c_void};
use web_protocol::{Failure, FromPage, Rect, ToPage, ViewportMetrics, encode_rects};

use super::{FramePoint, Host, Reply, check};

#[repr(C)]
#[derive(Default)]
struct Metrics {
    client_width: u32,
    client_height: u32,
    content_width: u32,
    content_height: u32,
    x: u32,
    y: u32,
}

#[repr(C)]
#[derive(Default)]
struct Bounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

type EmitRect = unsafe extern "C" fn(*mut c_void, f64, f64, f64, f64) -> bool;

#[cfg(feature = "embedded")]
type EmitBox = unsafe extern "C" fn(*mut c_void, u32, &Bounds, &Bounds, &Bounds, &Bounds) -> bool;

/// # Safety
/// The caller must exclusively lend a live, aligned Vec<web_protocol::BoxModel>
/// through context and keep all four rectangles readable throughout this call.
#[cfg(feature = "embedded")]
unsafe extern "C" fn push_box(context: *mut c_void, node: u32, content: &Bounds, padding: &Bounds, border: &Bounds, margin: &Bounds) -> bool {
    // SAFETY: lb_boxes borrows the vector exclusively and lends each rectangle for this callback.
    let boxes = unsafe { &mut *context.cast::<Vec<web_protocol::BoxModel>>() };
    if node as usize >= web_protocol::MAX_NODES || boxes.len() >= web_protocol::MAX_NODES - 1 || boxes.try_reserve(1).is_err() {
        return false;
    }
    let rect = |b: &Bounds| Rect { x: b.x, y: b.y, width: b.width, height: b.height };
    boxes.push(web_protocol::BoxModel { node, content: rect(content), padding: rect(padding), border: rect(border), margin: rect(margin) });
    true
}

/// # Safety
/// The context must point to a live, aligned Vec<Rect> exclusively
/// borrowed for the duration of this synchronous callback.
unsafe extern "C" fn push_rect(context: *mut c_void, x: f64, y: f64, width: f64, height: f64) -> bool {
    // SAFETY: lb_fragments receives the vector exclusively and calls back synchronously.
    let rects = unsafe { &mut *context.cast::<Vec<Rect>>() };
    if rects.len() == web_protocol::MAX_RECTS || rects.try_reserve(1).is_err() { return false; }
    rects.push(Rect { x, y, width, height });
    true
}

fn quads(id: std::num::NonZeroU64, status: c_int, rects: &[Rect]) -> Result<Reply, Failure> {
    check(status, 0, 0)?;
    let data = encode_rects(rects).map_err(|_| Failure::Limit)?;
    let bytes = data.len() as u32;
    Ok((FromPage::ContentQuads { id, bytes }, Some(data)))
}

fn viewport_reply(request: &ToPage, metrics: ViewportMetrics) -> Result<Reply, Failure> {
    let reply = FromPage::Viewport { id: request.id(), metrics };
    reply.validate_reply(request).map_err(|_| Failure::Internal)?;
    Ok((reply, None))
}

unsafe extern "C" {
    #[cfg(feature = "embedded")]
    unsafe fn lb_boxes(page: *mut c_void, context: *mut c_void, emit: EmitBox) -> c_int;
    unsafe fn lb_fragments(page: *mut c_void, node: u32, context: *mut c_void, emit: EmitRect) -> c_int;
    unsafe fn lb_scroll(page: *mut c_void, x: u32, y: u32) -> c_int;
    unsafe fn lb_wheel(page: *mut c_void, x: f64, y: f64, delta_x: f64, delta_y: f64, point: &mut FramePoint) -> c_int;
    unsafe fn lb_bounds(page: *mut c_void, node: u32, rect: &mut Bounds) -> c_int;
    unsafe fn lb_viewport(page: *mut c_void, width: u32, height: u32, metrics: &mut Metrics) -> c_int;
}

// Match web-page's reveal rule independently on each axis. The facade
// returns viewport-relative CSS coordinates and clamps the final offset.
fn reveal(offset: u32, client: u32, start: f64, length: f64) -> u32 {
    let end = start + length.max(1.);
    let last = end - f64::from(client);
    let delta = if start >= f64::from(client) || end <= 0. {
        (start + last) / 2.
    } else {
        0_f64.clamp(start.min(last), start.max(last))
    };
    (f64::from(offset) + delta).round() as u32
}

impl Host {
    fn bounds(&mut self, node: u32) -> Result<Rect, Failure> {
        let mut rect = Bounds::default();
        // SAFETY: the active document is borrowed on its owning thread. The output is exclusive.
        check(unsafe { lb_bounds(self.page, node, &mut rect) }, 0, 0)?;
        Ok(Rect { x: rect.x, y: rect.y, width: rect.width, height: rect.height })
    }

    fn scroll(&mut self, width: u32, height: u32, x: u32, y: u32) -> Result<ViewportMetrics, Failure> {
        // SAFETY: the active document is borrowed exclusively. The facade clamps both inputs.
        check(unsafe { lb_scroll(self.page, x, y) }, 0, 0)?;
        self.viewport(width, height)
    }

    pub(super) fn geometry(&mut self, request: ToPage) -> Result<Reply, Failure> {
        let id = request.id();
        let metrics = match request {
            ToPage::Viewport { width, height, .. } => self.viewport(width, height)?,
            ToPage::Scroll { width, height, x, y, .. } => {
                self.viewport(width, height)?;
                self.scroll(width, height, x, y)?
            }
            ToPage::Reveal { width, height, node, .. } => {
                let m = self.viewport(width, height)?;
                let b = self.bounds(node)?;
                let x = reveal(m.x, m.client_width, b.x, b.width);
                let y = reveal(m.y, m.client_height, b.y, b.height);
                self.scroll(width, height, x, y)?
            }
            #[cfg(feature = "embedded")]
            ToPage::Boxes { width, height, .. } => {
                self.viewport(width, height)?;
                let mut boxes = Vec::<web_protocol::BoxModel>::new();
                // SAFETY: the active page and vector are exclusive for the synchronous traversal.
                check(unsafe { lb_boxes(self.page, (&raw mut boxes).cast(), push_box) }, 0, 0)?;
                let data = web_protocol::encode_boxes(&boxes).map_err(|_| Failure::Limit)?;
                return Ok((FromPage::Boxes { id, bytes: data.len() as u32 }, Some(data)));
            }
            ToPage::ContentQuads { width, height, node, .. } => {
                self.viewport(width, height)?;
                let mut rects = Vec::<Rect>::new();
                let context = std::ptr::from_mut(&mut rects).cast();
                // SAFETY: the document and vector are exclusively borrowed until the final fragment.
                let status = unsafe { lb_fragments(self.page, node, context, push_rect) };
                return quads(id, status, &rects);
            }
            ToPage::Wheel { width, height, input, .. } => {
                self.viewport(width, height)?;
                let mut point = FramePoint::default();
                // SAFETY: dispatch owns the page and the point until the call returns.
                let status = unsafe { lb_wheel(self.page, input.x(), input.y(), input.delta_x(), input.delta_y(), &mut point) };
                match status {
                    0 => {}
                    3 => return Ok((FromPage::FrameInput { id, x: point.x, y: point.y }, None)),
                    1 | 2 => return Err(Failure::Unsupported),
                    _ => return Err(Failure::Internal),
                }
                return Ok((FromPage::WheelProcessed { id }, None));
            }
            ToPage::Capture { width, height, content_width: w, content_height: h, .. } => {
                let m = self.viewport(width, height)?;
                if (m.content_width, m.content_height) != (w, h) { return Err(Failure::Unsupported); }
                let (frame, rgba) = self.pixels(id, w, h, super::Paint::Document)?;
                return Ok((frame, Some(rgba)));
            }
            _ => return Err(Failure::Unsupported),
        };
        viewport_reply(&request, metrics)
    }

    pub(super) fn viewport(&mut self, width: u32, height: u32) -> Result<ViewportMetrics, Failure> {
        let mut metrics = Metrics::default();
        // SAFETY: dispatch owns the open page. The output is exclusive and the dimensions were decoded by web-protocol.
        match unsafe { lb_viewport(self.page, width, height, &mut metrics) } {
            0 if metrics.client_width <= width && metrics.client_height <= height => Ok(ViewportMetrics {
                client_width: metrics.client_width, client_height: metrics.client_height,
                content_width: metrics.content_width, content_height: metrics.content_height,
                x: metrics.x, y: metrics.y,
            }),
            2 => Err(Failure::Unsupported),
            _ => Err(Failure::Internal),
        }
    }
}

// A scale-one track and proportional thumb occupy the reserved client margins.
pub(super) fn gutters(frame: &mut [u8], width: u32, height: u32, m: ViewportMetrics) {
    if width == m.client_width && height == m.client_height { return; }
    for (vertical, client, content, offset, start, end) in [
        (true, m.client_height, m.content_height, m.y, m.client_width, width),
        (false, m.client_width, m.content_width, m.x, m.client_height, height),
    ] {
        if content < client || start >= end { continue; }
        let thumb = if content == client { 0 } else {
            (u64::from(client).pow(2) / u64::from(content)).max(17).min(u64::from(client)) as u32
        };
        let travel = u64::from(client - thumb) * u64::from(offset) / u64::from((content - client).max(1));
        for cross in start..end {
            for along in 0..client {
                let (x, y) = if vertical { (cross, along) } else { (along, cross) };
                let in_thumb = (travel..travel + u64::from(thumb)).contains(&u64::from(along));
                let shade = if in_thumb && cross - start >= 3 && end - cross > 3 { 139 } else { 252 };
                let index = (y as usize * width as usize + x as usize) * 4;
                frame[index..index + 4].copy_from_slice(&[shade, shade, shade, 255]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU64;

    #[test]
    fn last_fragment_and_refusal() {
        let mut rects = vec![Rect { x: 1., y: 2., width: 3., height: 4. }; web_protocol::MAX_RECTS - 1];
        let mut emit = || {
            let ctx = std::ptr::from_mut(&mut rects).cast();
            // SAFETY: the local vector is exclusively borrowed and outlives the callback.
            unsafe { push_rect(ctx, 5., 6., 7., 8.) }
        };
        assert!(emit());
        assert!(!emit());
        assert_eq!(rects.len(), web_protocol::MAX_RECTS);
        let id = NonZeroU64::MIN;
        assert!(matches!(quads(id, 3, &rects), Err(Failure::Limit)));
        let (_, Some(data)) = quads(id, 0, &rects).unwrap() else { panic!("missing quads"); };
        assert_eq!(web_protocol::decode_rects(&data).unwrap(), rects);
    }

    #[test]
    fn viewport_must_match_the_requested_scroll() {
        let request = ToPage::Scroll { id: NonZeroU64::MIN, width: 800, height: 600, x: 0, y: 500 };
        let mut metrics = ViewportMetrics {
            client_width: 785, client_height: 600, content_width: 785, content_height: 900, x: 0, y: 300,
        };
        assert!(viewport_reply(&request, metrics).is_ok());
        metrics.y = 299;
        assert!(matches!(viewport_reply(&request, metrics), Err(Failure::Internal)));
    }
}
