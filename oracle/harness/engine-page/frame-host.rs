//! A tab can host one child on the other loopback site. A reload replaces
//! the process. Removing the frame or replacing the page drops the pair.
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Instant;

use devtools_endpoint::endpoint::EventPublisher;
use web_protocol::{FrameAction, FrameEvent, FrameMessage, FrameViewport, MouseInput, WheelInput};

use super::{Page, PageIdentity, PageRequest, Tab};
use crate::browser::ChildSurface;
use crate::network::{Load, remote_frame};

const MAX_PENDING: usize = 16;
pub(super) const MAX_ACTIONS: usize = 2 * MAX_PENDING + 2;

#[derive(Default)]
pub(super) enum Child {
    #[default]
    Vacant,
    Loading {
        request: Pin<Box<dyn Future<Output = io::Result<Load>>>>,
        viewport: FrameViewport,
        pending: Vec<FrameMessage>,
    },
    Active { page: Box<Page>, address: String, viewport: FrameViewport },
    Refused(FrameViewport),
    Removed,
}

impl Child {
    pub(super) fn surface(&mut self) -> Option<ChildSurface<'_>> {
        match self {
            Self::Active { page, viewport, .. } => Some(ChildSurface::Ready(page, *viewport)),
            Self::Loading { viewport, .. } | Self::Refused(viewport) => Some(ChildSurface::Empty(*viewport)),
            Self::Vacant | Self::Removed => None,
        }
    }

    fn input_target(&mut self, x: u32, y: u32) -> io::Result<Option<(&mut Page, FrameViewport)>> {
        match self.surface() {
            Some(ChildSurface::Ready(page, view)) if view.contains(x, y) => Ok(Some((page, view))),
            Some(ChildSurface::Empty(view)) if view.contains(x, y) => Ok(None),
            _ => Err(invalid()),
        }
    }

    pub(super) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Load>> {
        match self {
            Self::Loading { request, .. } => request.as_mut().poll(cx),
            _ => Poll::Pending,
        }
    }
}

fn invalid() -> io::Error { io::ErrorKind::InvalidData.into() }

impl Tab {
    pub(super) fn dispatch_mouse(&mut self, input: MouseInput) -> io::Result<()> {
        if let Some((x, y)) = self.page.mouse(self.width, self.height, input)?
            && let Some((child, view)) = self.child.input_target(x, y)? {
            let event = MouseInput::new(x.into(), y.into(), input.action()).map_err(|_| invalid())?;
            if child.mouse(view.width(), view.height(), event)?.is_some() { return Err(invalid()); }
        }
        Ok(())
    }

    pub(super) fn dispatch_wheel(&mut self, input: WheelInput) -> io::Result<()> {
        if let Some((x, y)) = self.page.wheel(self.width, self.height, input)?
            && let Some((child, view)) = self.child.input_target(x, y)? {
            let event = WheelInput::new(x.into(), y.into(), input.delta_x(), input.delta_y()).map_err(|_| invalid())?;
            if child.wheel(view.width(), view.height(), event)?.is_some() { return Err(invalid()); }
        }
        Ok(())
    }

    pub(super) fn wake(&self) -> Option<Instant> {
        let Child::Active { page, .. } = &self.child else { return self.page.wake; };
        self.page.wake.into_iter().chain(page.wake).min()
    }

    fn load_child(&mut self, events: &EventPublisher, address: String, viewport: FrameViewport) -> io::Result<()> {
        let parent = self.page.network_document().ok_or_else(invalid)?.clone();
        let request = remote_frame(events.clone(), self.frame.clone(), self.loader.clone(), parent, address);
        self.child = Child::Loading { request: Box::pin(request), viewport, pending: Vec::new() };
        Ok(())
    }

    pub(super) fn commit_child(&mut self, events: &EventPublisher, result: io::Result<Load>) -> io::Result<()> {
        let Child::Loading { viewport, pending, .. } = std::mem::take(&mut self.child) else {
            return Err(invalid());
        };
        self.child = Child::Refused(viewport);
        let document = result?;
        self.sync_identity(events, None)?;
        let identity = PageIdentity::resolve(self.agent.as_deref()).map_err(io::Error::other)?;
        let mut settings = self.overrides.selected();
        settings.width = viewport.width();
        settings.height = viewport.height();
        let mut page = self.page.load_frame(&document, identity.navigator, &settings)?;
        for message in pending { page.frame_event(FrameEvent::Post(message))?; }
        self.child = Child::Active { page: Box::new(page), address: document.url.to_string(), viewport };
        self.page.frame_event(FrameEvent::Loaded)?;
        self.poll_requests(events)
    }

    pub(super) fn parent_action(&mut self, events: &EventPublisher, action: FrameAction) -> io::Result<()> {
        match (&mut self.child, action) {
            (Child::Vacant, FrameAction::Open { address, viewport }) => self.load_child(events, address, viewport)?,
            (Child::Active { page, .. }, FrameAction::Post(message)) => page.frame_event(FrameEvent::Post(message))?,
            (Child::Loading { pending, .. }, FrameAction::Post(message)) if pending.len() < MAX_PENDING => pending.push(message),
            (Child::Refused(_), FrameAction::Post(_)) => {}
            (Child::Loading { .. } | Child::Active { .. } | Child::Refused(_), FrameAction::Remove) => self.child = Child::Removed,
            _ => return Err(invalid()),
        }
        Ok(())
    }

    pub(super) fn next_request(&mut self, events: &EventPublisher, remaining: &mut usize) -> io::Result<Option<PageRequest>> {
        loop {
            if let Some(request) = self.page.take_request()? {
                if let (PageRequest::Navigate { .. }, Child::Active { page, .. }) = (&request, &mut self.child) {
                    page.frame_event(FrameEvent::BeforeUnload)?;
                }
                return Ok(Some(request));
            }
            let Child::Active { page, address, viewport } = &mut self.child else { return Ok(None); };
            let Some(action) = page.take_request()? else { return Ok(None); };
            *remaining = remaining.checked_sub(1).ok_or_else(invalid)?;
            match action {
                PageRequest::RemoteFrame(FrameAction::Post(message)) => self.page.frame_event(FrameEvent::Post(message))?,
                PageRequest::RemoteFrame(FrameAction::Reload) => {
                    page.frame_event(FrameEvent::BeforeUnload)?;
                    let (address, viewport) = (address.clone(), *viewport);
                    self.load_child(events, address, viewport)?;
                }
                _ => return Err(io::ErrorKind::Unsupported.into()),
            }
        }
    }
}
