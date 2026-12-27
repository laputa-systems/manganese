//! One initialized Ladybird document on the page worker's initial thread.
use std::ffi::{c_int, c_void};
use std::io;
use std::num::NonZeroU64;

use web_protocol::{Failure, FromPage, Primitive, ToPage, Utf16};

use super::{Browser, Reply, ResultOf, packet};

#[link(name = "web-probe")]
unsafe extern "C" {
    fn lb_initialize() -> c_int;
    fn lb_open(html: *const u8, length: usize) -> *mut c_void;
    fn lb_serialize(page: *mut c_void, output: *mut u8, capacity: usize, written: &mut usize) -> c_int;
    fn lb_eval(page: *mut c_void, source: *const u8, length: usize,
        output: *mut u8, capacity: usize, written: &mut usize) -> c_int;
    fn lb_close(page: *mut c_void);
}

pub(super) struct Host {
    page: *mut c_void,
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
        Ok(Self { page: std::ptr::null_mut() })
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

    fn evaluate(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Failure> {
        let units = Utf16::Script.decode(bytes).map_err(|_| Failure::Internal)?;
        let source = String::from_utf16(&units).map_err(|_| Failure::Unsupported)?;
        if source.len() > web_protocol::MAX_SCRIPT { return Err(Failure::Limit); }
        let mut output = vec![0; web_protocol::MAX_STRING];
        let mut written = 0;
        // SAFETY: the live document is exclusively borrowed, the source and
        // writable buffers are disjoint and remain valid until the call returns.
        let status = unsafe {
            lb_eval(self.page, source.as_ptr(), source.len(), output.as_mut_ptr(), output.len(), &mut written)
        };
        check(status, written, output.len())?;
        let text = std::str::from_utf8(&output[..written]).map_err(|_| Failure::Internal)?;
        let units: Vec<_> = text.encode_utf16().collect();
        Utf16::String.encode(&units).map_err(|_| Failure::Limit)
    }

    fn dispatch(&mut self, request: ToPage, data: Option<Vec<u8>>) -> Result<Reply, Failure> {
        if self.page.is_null() { return Err(Failure::Internal); }
        match (request, data) {
            (ToPage::Evaluate { id, .. }, Some(bytes)) => {
                let result = self.evaluate(&bytes)?;
                let value = Primitive::String { bytes: result.len() as u32 };
                Ok((FromPage::Evaluated { id, value }, Some(result)))
            }
            (ToPage::Serialize { id }, None) => {
                let dom = self.serialize()?;
                Ok((FromPage::Serialized { id, bytes: dom.len() as u32 }, Some(dom)))
            }
            _ => Err(Failure::Unsupported),
        }
    }

    pub(super) fn serve(mut self, socket: &io::Stdin, id: NonZeroU64, html: &[u8]) -> io::Result<()> {
        // SAFETY: initialize succeeded, the sealed fixture remains readable
        // for this one open and the returned handle is released by Drop.
        self.page = unsafe { lb_open(html.as_ptr(), html.len()) };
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
            reply = self.dispatch(request, data);
        }
    }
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

    pub(super) fn check_document(&mut self, result: Reply) -> ResultOf<()> {
        let (FromPage::Loaded { .. }, Some(dom)) = result else { return Err(format!("unexpected Commit reply {:?}", result.0).into()); };
        if !std::str::from_utf8(&dom)?.contains("<p>first</p>") { return Err("missing initial paragraph".into()); }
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
        Ok(())
    }
}
