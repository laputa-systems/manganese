//! A page process has at most one peer. The host supplies both origins.
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_uint;
use std::num::NonZeroU64;

use web_protocol::{Failure, FrameAction, FrameEvent, FrameMessage, FrameViewport, FromPage, MAX_FRAME_MESSAGE};

use super::Span;

unsafe extern "C" {
    unsafe fn lb_install_frame_sink(callback: unsafe extern "C" fn(c_uint, Span, u32, u32) -> bool);
    unsafe fn lb_has_remote_frame() -> bool;
    unsafe fn lb_frame_loaded() -> bool;
    unsafe fn lb_frame_beforeunload() -> bool;
    unsafe fn lb_deliver_frame(bytes: Span) -> bool;
}

thread_local! {
    static PENDING: RefCell<VecDeque<FrameAction>> = const { RefCell::new(VecDeque::new()) };
    static CHILD_VIEWPORT: Cell<Option<FrameViewport>> = const { Cell::new(None) };
}

pub(super) fn install() {
    // SAFETY: the page thread installs this process-lifetime callback once, before scripts.
    unsafe { lb_install_frame_sink(enqueue) };
}

// The donor lends an inline URL or IPC record only for this call.
unsafe extern "C" fn enqueue(kind: c_uint, span: Span, width: u32, height: u32) -> bool {
    if kind != 1 && (width != 0 || height != 0) { return false; }
    let action = match kind {
        1 | 2 if !span.data.is_null() && (1..=MAX_FRAME_MESSAGE).contains(&span.size) => {
            // SAFETY: the facade keeps the selected bytes live until this callback returns.
            let bytes = unsafe { std::slice::from_raw_parts(span.data, span.size) };
            if kind == 1 {
                let Ok(url) = str::from_utf8(bytes) else { return false; };
                let Ok(viewport) = FrameViewport::new(width, height) else { return false; };
                FrameAction::Open { address: url.into(), viewport }
            } else {
                let Ok(message) = FrameMessage::parse(bytes) else { return false; };
                FrameAction::Post(message)
            }
        }
        3 if span.size == 0 => FrameAction::Reload,
        _ => return false,
    };
    PENDING.with_borrow_mut(|queue| {
        if queue.len() >= 16 { return false; }
        queue.push_back(action);
        true
    })
}

pub(super) fn child_viewport() -> Option<FrameViewport> { CHILD_VIEWPORT.get() }

pub(super) fn take(id: NonZeroU64) -> Option<FromPage> {
    // SAFETY: read the live parent container on its page thread outside script execution.
    let action = if child_viewport().is_some() && !unsafe { lb_has_remote_frame() } {
        CHILD_VIEWPORT.set(None);
        PENDING.with_borrow_mut(VecDeque::clear);
        FrameAction::Remove
    } else {
        let next = PENDING.with_borrow_mut(VecDeque::pop_front)?;
        if let FrameAction::Open { viewport, .. } = next { CHILD_VIEWPORT.set(Some(viewport)); }
        next
    };
    Some(FromPage::RemoteFrame { id, action })
}

pub(super) fn deliver(event: FrameEvent) -> Result<(), Failure> {
    let accepted = match event {
        // SAFETY: the owner runs on the page thread without a live queue borrow.
        FrameEvent::Loaded => unsafe { lb_frame_loaded() },
        // SAFETY: the child runs on the page thread without a live queue borrow.
        FrameEvent::BeforeUnload => unsafe { lb_frame_beforeunload() },
        FrameEvent::Post(record) => {
            let bytes = record.bytes();
            let span = Span { data: bytes.as_ptr(), size: bytes.len() };
            // SAFETY: the page thread lends the validated bytes for the synchronous copy.
            unsafe { lb_deliver_frame(span) }
        }
    };
    if !accepted { return Err(Failure::Unsupported); }
    Ok(())
}
