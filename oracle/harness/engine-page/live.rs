//! One initialized Ladybird document on the page worker's initial thread.
use std::ffi::{c_int, c_void};
use std::io;

use web_protocol::{Failure, FromPage, MouseAction, MouseInput, Primitive, ToPage, Utf16};

use super::{Browser, Reply, ResultOf, packet};

#[cfg(feature = "local-page")]
#[path = "inspection.rs"]
mod inspection;

#[cfg(feature = "local-page")]
#[path = "services.rs"]
mod services;

#[cfg(feature = "local-page")]
#[path = "viewport.rs"]
mod viewport;

#[cfg(feature = "requests")]
#[path = "requests.rs"]
mod requests;

#[cfg(feature = "requests")]
#[path = "tree.rs"]
mod tree;

#[cfg_attr(all(feature = "pixels", feature = "requests"), link(name = "web-probe-local-page"))]
#[cfg_attr(all(feature = "pixels", not(feature = "requests")), link(name = "web-probe-pixels"))]
#[cfg_attr(all(feature = "requests", not(feature = "pixels")), link(name = "web-probe-requests"))]
#[cfg_attr(not(any(feature = "pixels", feature = "requests")), link(name = "web-probe"))]
unsafe extern "C" {
    unsafe fn lb_initialize() -> c_int;
    unsafe fn lb_open(html: *const u8, length: usize) -> *mut c_void;
    unsafe fn lb_serialize(page: *mut c_void, output: *mut u8, capacity: usize, written: &mut usize) -> c_int;
    #[cfg(feature = "local-page")]
    unsafe fn lb_query(page: *mut c_void, scope: u32, selector: *const u16, length: usize, node: &mut u32) -> c_int;
    #[cfg(not(feature = "local-page"))]
    unsafe fn lb_eval(page: *mut c_void, source: *const u8, length: usize,
        output: *mut u8, capacity: usize, written: &mut usize) -> c_int;
    unsafe fn lb_mouse(page: *mut c_void, x: f64, y: f64, action: u32, click_count: u32) -> c_int;
    #[cfg(feature = "pixels")]
    unsafe fn lb_render(page: *mut c_void, output: *mut u8, capacity: usize, written: &mut usize) -> c_int;
    unsafe fn lb_close(page: *mut c_void);
}

pub(super) struct Host {
    page: *mut c_void,
    #[cfg(feature = "requests")]
    tree: tree::Tree,
}

impl Drop for Host {
    fn drop(&mut self) {
        // SAFETY: the initial thread owns the sole handle until drop. The
        // facade accepts null if opening the document failed or was skipped.
        unsafe { lb_close(self.page) }
    }
}

impl Host {
    pub(super) fn initialize() -> io::Result<Self> {
        // SAFETY: fresh single-threaded worker, before any page input.
        if unsafe { lb_initialize() } != 0 { return Err(io::Error::other("lb_initialize failed")); }
        #[cfg(feature = "local-page")]
        services::install()?;
        Ok(Self {
            page: std::ptr::null_mut(),
            #[cfg(feature = "requests")]
            tree: tree::Tree::default(),
        })
    }

    fn serialize(&self) -> Result<Vec<u8>, Failure> {
        let mut output = vec![0; web_protocol::MAX_DOM];
        let mut written = 0;
        // SAFETY: the document remains open, both outputs are exclusive and
        // the facade is given the exact length of the writable byte buffer.
        let status = unsafe { lb_serialize(self.page, output.as_mut_ptr(), output.len(), &mut written) };
        check(status, written, output.len())?;
        output.truncate(written);
        std::str::from_utf8(&output).map_err(|_| Failure::Internal)?;
        Ok(output)
    }

    #[cfg(not(feature = "local-page"))]
    fn string_result(&mut self, source: &str) -> Result<Vec<u8>, Failure> {
        let mut output = vec![0; web_protocol::MAX_STRING];
        let mut written = 0;
        // SAFETY: the live document is exclusively borrowed, the source and
        // writable buffers are disjoint and remain valid until the call returns.
        let status = unsafe {
            lb_eval(self.page, source.as_ptr(), source.len(), output.as_mut_ptr(), output.len(), &mut written)
        };
        check(status, written, output.len())?;
        encode_text(&output[..written])
    }

    fn dispatch(&mut self, request: ToPage, data: Option<Vec<u8>>) -> Result<Reply, Failure> {
        if self.page.is_null() { return Err(Failure::Internal); }
        #[cfg(feature = "local-page")]
        let by_value = matches!(&request, ToPage::EvaluateByValue { .. });
        match (request, data) {
            (ToPage::Evaluate { id, .. } | ToPage::EvaluateByValue { id, .. }, Some(bytes)) => {
                let units = Utf16::Script.decode(&bytes).map_err(|_| Failure::Internal)?;
                let source = String::from_utf16(&units).map_err(|_| Failure::Unsupported)?;
                if source.len() > web_protocol::MAX_SCRIPT { return Err(Failure::Limit); }
                #[cfg(feature = "local-page")]
                { self.inspect(id, &source, by_value) }
                #[cfg(not(feature = "local-page"))]
                {
                    let result = self.string_result(&source)?;
                    let value = Primitive::String { bytes: result.len() as u32 };
                    Ok((FromPage::Evaluated { id, value }, Some(result)))
                }
            }
            #[cfg(feature = "local-page")]
            (ToPage::Query { id, scope, .. }, Some(bytes)) => {
                let selector = Utf16::Selector.decode(&bytes).map_err(|_| Failure::Internal)?;
                let mut node = 0;
                // SAFETY: the active page, borrowed selector and exclusive output live for the whole call.
                let status = unsafe { lb_query(self.page, scope, selector.as_ptr(), selector.len(), &mut node) };
                check(status, 0, 0)?;
                Ok((FromPage::Selected { id, node: std::num::NonZeroU32::new(node) }, None))
            }
            #[cfg(feature = "local-page")]
            (request @ (ToPage::Viewport { .. } | ToPage::Scroll { .. } | ToPage::Reveal { .. }
                | ToPage::Wheel { .. } | ToPage::ContentQuads { .. } | ToPage::Capture { .. }), None) =>
                self.geometry(request),
            (ToPage::Mouse { id, width, height, input }, None) => {
                #[cfg(feature = "local-page")]
                self.viewport(width, height)?;
                #[cfg(not(feature = "local-page"))]
                if (width, height) != (800, 600) { return Err(Failure::Unsupported); }
                let (action, count) = match input.action() {
                    MouseAction::Move => (0, 0),
                    MouseAction::Press { click_count } => (1, click_count),
                    MouseAction::Release { click_count } => (2, click_count),
                };
                // SAFETY: the active document is exclusively borrowed on the owning thread.
                let status = unsafe { lb_mouse(self.page, input.x(), input.y(), action, count.into()) };
                match status {
                    0 => Ok((FromPage::MouseProcessed { id }, None)),
                    1 | 2 => Err(Failure::Unsupported),
                    _ => Err(Failure::Internal),
                }
            }
            #[cfg(feature = "pixels")]
            (ToPage::Render { id, width, height }, None) => {
                #[cfg(feature = "local-page")]
                let metrics = self.viewport(width, height)?;
                #[cfg(not(feature = "local-page"))]
                if (width, height) != (800, 600) { return Err(Failure::Unsupported); }
                let frame = FromPage::Frame { id, width, height };
                let mut rgba = buffer(&frame)?;
                let mut written = 0;
                // SAFETY: the open document and both writable outputs are exclusive.
                let status = unsafe { lb_render(self.page, rgba.as_mut_ptr(), rgba.len(), &mut written) };
                compose(status, written, &mut rgba)?;
                #[cfg(feature = "local-page")]
                viewport::gutters(&mut rgba, width, height, metrics);
                Ok((frame, Some(rgba)))
            }
            #[cfg(feature = "requests")]
            (request @ (ToPage::Counters { .. } | ToPage::HeapUsage { .. } | ToPage::ObserveChanges { .. }
                | ToPage::Snapshot { .. } | ToPage::DrainChanges { .. } | ToPage::DisableChanges { .. }), None) =>
                self.read_document(request),
            (ToPage::Serialize { id } | ToPage::OuterHtml { id, node: 0 }, None) => {
                let dom = self.serialize()?;
                Ok((FromPage::Serialized { id, bytes: dom.len() as u32 }, Some(dom)))
            }
            #[cfg(feature = "requests")]
            (request, data) => self.request(request, data),
            #[cfg(not(feature = "requests"))]
            _ => Err(Failure::Unsupported),
        }
    }

    pub(super) fn serve(mut self, socket: &io::Stdin, commit: ToPage, html: &[u8]) -> io::Result<()> {
        let id = commit.id();
        {
            #[cfg(feature = "local-page")]
            let _turn = services::Turn::begin(&commit)?;
            // SAFETY: initialize succeeded, the sealed fixture remains readable
            // for this one open and the returned handle is released by Drop.
            self.page = unsafe { lb_open(html.as_ptr(), html.len()) };
        }
        let mut last = id;
        let mut reply = if self.page.is_null() { Err(Failure::Internal) } else {
            self.serialize().map(|dom| (FromPage::Loaded { id, bytes: dom.len() as u32 }, Some(dom)))
        };
        loop {
            let (message, attachment) = reply.unwrap_or_else(|reason| (FromPage::Failed { id: last, reason }, None));
            packet::reply(socket, &message, attachment.as_deref())?;
            let (request, data) = packet::request(socket)?;
            if request.id() <= last { return Err(io::ErrorKind::InvalidData.into()); }
            last = request.id();
            if let ToPage::Stop { id } = request {
                drop(self);
                return packet::reply(socket, &FromPage::Stopped { id }, None);
            }
            #[cfg(feature = "local-page")]
            let _turn = services::Turn::begin(&request)?;
            reply = self.dispatch(request, data);
        }
    }
}

fn encode_text(bytes: &[u8]) -> Result<Vec<u8>, Failure> {
    let text = std::str::from_utf8(bytes).map_err(|_| Failure::Internal)?;
    let units: Vec<_> = text.encode_utf16().collect();
    Utf16::String.encode(&units).map_err(|_| Failure::Limit)
}

#[cfg(feature = "pixels")]
fn buffer(frame: &FromPage) -> Result<Vec<u8>, Failure> {
    let size = frame.attachment_len().map_err(|_| Failure::Limit)?.ok_or(Failure::Internal)?;
    Ok(vec![0; size])
}

#[cfg(feature = "pixels")]
fn compose(status: c_int, written: usize, rgba: &mut [u8]) -> Result<(), Failure> {
    check(status, written, rgba.len())?;
    if written != rgba.len() { return Err(Failure::Internal); }
    // The facade supplies premultiplied bytes. The page canvas is opaque white.
    for pixel in rgba.chunks_exact_mut(4) {
        let background = 255 - pixel[3];
        for channel in &mut pixel[..3] {
            *channel = channel.checked_add(background).ok_or(Failure::Internal)?;
        }
        pixel[3] = 255;
    }
    Ok(())
}

fn check(status: c_int, written: usize, capacity: usize) -> Result<(), Failure> {
    match status {
        0 if written <= capacity => Ok(()),
        2 => Err(Failure::Unsupported),
        3 => Err(Failure::Limit),
        _ => Err(Failure::Internal),
    }
}

impl Browser {
    fn evaluate(&mut self, source: &str, expected: &str) -> ResultOf<()> {
        let source = Utf16::Script.encode(&source.encode_utf16().collect::<Vec<_>>())?;
        let request = ToPage::Evaluate { id: self.next_id, bytes: source.len().try_into()? };
        let response = self.exchange(request, Some(&source))?;
        let (FromPage::Evaluated { value: Primitive::String { .. }, .. }, Some(data)) = response else {
            return Err(format!("unexpected Evaluate reply {:?}", response.0).into());
        };
        let actual = String::from_utf16(&Utf16::String.decode(&data)?)?;
        if actual != expected { return Err(format!("expected {expected:?}, received {actual:?}").into()); }
        println!("Evaluate: {actual:?}");
        Ok(())
    }

    fn check_mouse(&mut self) -> ResultOf<()> {
        self.evaluate(concat!(
            "item.style.cssText='margin:0;position:absolute;left:40px;top:30px;width:80px;height:50px';",
            "let clicks=[]; document.addEventListener('click',e=>{",
            "clicks.push([e.isTrusted,e.target===item,e.clientX,e.clientY].join(':'));",
            "if(e.target===item)item.textContent='clicked';}); 'ready'"), "ready")?;
        for x in [120.0, 50.0] {
            for action in [MouseAction::Move, MouseAction::Press { click_count: 1 }, MouseAction::Release { click_count: 1 }] {
                let input = MouseInput::new(x, 40.0, action)?;
                let request = ToPage::Mouse { id: self.next_id, width: 800, height: 600, input };
                let result = self.exchange(request, None)?;
                if !matches!(result, (FromPage::MouseProcessed { .. }, None)) {
                    return Err(format!("unexpected Mouse reply {:?}", result.0).into());
                }
            }
        }
        self.evaluate("clicks.join('|')+'|'+item.textContent", "true:false:120:40|true:true:50:40|clicked")
    }

    #[cfg(feature = "pixels")]
    fn check_frame(&mut self, color: &str, expected: [u8; 4]) -> ResultOf<()> {
        self.evaluate(&format!("item.style.backgroundColor='{color}'; 'paint'"), "paint")?;
        self.check_pixels(expected).map(|_| ())
    }

    #[cfg(feature = "pixels")]
    fn check_pixels(&mut self, expected: [u8; 4]) -> ResultOf<usize> {
        let request = ToPage::Render { id: self.next_id, width: 800, height: 600 };
        let reply = self.exchange(request, None)?;
        let (FromPage::Frame { .. }, Some(rgba)) = reply else {
            return Err(format!("unexpected Render reply {:?}", reply.0).into());
        };
        for (x, y, value) in [(48, 72, expected), (121, 72, [255; 4])] {
            let index = (y * 800 + x) * 4;
            let pixel = &rgba[index..index + 4];
            if pixel != value { return Err(format!("at ({x},{y}) expected {value:?}, got {pixel:?}").into()); }
        }
        let ink = rgba.chunks_exact(800 * 4).skip(30).take(24)
            .flat_map(|row| row[40 * 4..104 * 4].chunks_exact(4))
            .filter(|pixel| *pixel == [255; 4]).count();
        println!("Frame: {} bytes, foreground {expected:?} on white, {ink} white text pixels", rgba.len());
        Ok(ink)
    }

    pub(super) fn check_document(&mut self, result: Reply) -> ResultOf<()> {
        let (FromPage::Loaded { .. }, Some(dom)) = result else { return Err(format!("unexpected Commit reply {:?}", result.0).into()); };
        if !std::str::from_utf8(&dom)?.contains("<p>first</p>") { return Err("missing initial paragraph".into()); }
        #[cfg(feature = "requests")]
        self.check_identity()?;
        #[cfg(feature = "requests")]
        self.check_tree()?;
        #[cfg(feature = "local-page")]
        self.check_inspection()?;
        self.evaluate("let item = document.querySelector('p'); item.textContent", "first")?;
        self.evaluate("item.style.width = '47px'; item.textContent='λ🪶'", "λ🪶")?;
        self.evaluate("String(item === document.querySelector('p')) + ':' + item.offsetWidth + ':' + item.textContent",
            "true:47:λ🪶")?;
        let response = self.exchange(ToPage::Serialize { id: self.next_id }, None)?;
        let (FromPage::Serialized { .. }, Some(dom)) = response else {
            return Err(format!("unexpected Serialize reply {:?}", response.0).into());
        };
        let text = std::str::from_utf8(&dom)?;
        if !text.contains(">λ🪶</p>") { return Err("lost DOM mutation".into()); }
        println!("Serialize: {text}");
        self.check_mouse()?;
        #[cfg(feature = "requests")]
        self.check_request()?;
        #[cfg(feature = "pixels")]
        {
            self.evaluate("item.textContent=''", "")?;
            self.check_frame("#c8280a", [200, 40, 10, 255])?;
            self.check_frame("#ff000080", [255, 127, 127, 255])?;
            let blue = [5, 172, 222, 255];
            self.check_frame("#05acde", blue)?;
            self.evaluate("item.style.font='20px/24px SerenitySans'; item.style.color='white'; item.textContent='Hello'", "Hello")?;
            let ink = self.check_pixels(blue)?;
            if ink != 163 { return Err(format!("expected 163 solid text pixels, got {ink}").into()); }
            self.evaluate("item.textContent=''", "")?;
            if self.check_pixels(blue)? != 0 { return Err("stale text pixels".into()); }
        }
        Ok(())
    }
}
