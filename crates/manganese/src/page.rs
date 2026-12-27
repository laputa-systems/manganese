mod cookies;
mod storage;
mod turn;

use std::collections::BTreeMap;
use std::io;
use std::num::{NonZeroU32, NonZeroU64};

use js_engine::{BigInt, Context, EvaluationError, JsString, Stop, Value};
use web_page::{Answer, Error, FormResponse, Host, NavigatorIdentity, Page, Viewport};
use web_protocol::{Failure, FetchFailure, FromPage, Primitive, ToPage, Utf16};

use crate::packet;

struct Resources<'a> {
    socket: &'a io::Stdin,
    address: &'a str,
    id: NonZeroU64,
    serial: NonZeroU32,
}

impl Host for Resources<'_> {
    type Bytes = Vec<u8>;

    fn document_address(&self) -> Option<&str> { Some(self.address) }

    fn cookie_hooks(&self) -> Option<web_page::CookieHooks> { Some(cookies::HOOKS) }

    fn storage_hooks(&self) -> Option<web_page::StorageHooks> { Some(storage::HOOKS) }

    fn load(&mut self, _: &str, reference: &str, destination: web_page::Destination)
        -> Result<web_page::Resource<Self::Bytes>, Error> {
        let serial = self.serial;
        self.serial = serial.checked_add(1).ok_or(Error::Limit)?;
        if reference.len() > web_protocol::MAX_REFERENCE { return Err(Error::Limit); }
        let fetch = FromPage::Fetch { id: self.id, serial, destination, reference: reference.into() };
        fetch.attachment_len().map_err(|_| Error::Unsupported("resource reference"))?;
        packet::reply(self.socket, &fetch, None).map_err(|_| Error::Failed("resource request"))?;
        let (reply, data) = packet::request(self.socket).map_err(|_| Error::Failed("resource response"))?;
        reply.validate_fetch_reply(&fetch).map_err(|_| Error::Failed("unexpected resource reply"))?;
        match reply {
            ToPage::Fetched { path, .. } => Ok(web_page::Resource {
                path,
                source: web_page::Source::Bytes(data.ok_or(Error::Failed("missing resource body"))?),
            }),
            ToPage::FetchFailed { reason, .. } => Err(match reason {
                FetchFailure::Limit => Error::Limit,
                FetchFailure::Resource => Error::Unavailable(reason.to_string()),
                FetchFailure::Unsupported => Error::Unsupported("external resource"),
                FetchFailure::Internal => Error::Failed("browser resource load"),
            }),
            _ => Err(Error::Failed("unexpected browser request")),
        }
    }

    fn submit_form(&mut self, _: &str, _: &str, _: &[u8]) -> Result<FormResponse, Error> {
        Err(Error::Unsupported("form navigation"))
    }

    fn publish(&mut self, _: &str, _: u32, _: &[u16]) -> Result<(), Error> {
        Err(Error::Unsupported("script binding"))
    }

    fn present(&mut self, _: Answer<'_>) -> Result<(), Error> {
        Err(Error::Failed("unexpected shell output"))
    }
}

fn failure(error: Error) -> Failure {
    match error {
        Error::Limit => Failure::Limit,
        Error::Unsupported(_) => Failure::Unsupported,
        Error::Unavailable(_) => Failure::Resource,
        Error::Interrupted => Failure::Interrupted,
        Error::Failed(_) | Error::CookieHost | Error::StorageHost => Failure::Internal,
    }
}

fn script_failure(cx: &Context) -> Failure {
    cx.take_stop().map_or(Failure::Exception, stopped)
}

fn stopped(reason: Stop) -> Failure {
    match reason {
        Stop::Memory => Failure::Limit,
        Stop::Unsupported(_) => Failure::Unsupported,
        Stop::Terminated => Failure::Interrupted,
    }
}

fn primitive(cx: &Context, result: Value) -> Result<(Primitive, Option<Vec<u8>>), Failure> {
    let primitive = if result.same_bits(Value::undefined()) {
        Primitive::Undefined
    } else if result.same_bits(Value::null()) {
        Primitive::Null
    } else if let Some(value) = result.as_bool() {
        Primitive::Boolean(value)
    } else if let Some(n) = result.as_number() {
        Primitive::Number(n.to_bits())
    } else if let Some(integer) = result.downcast::<BigInt>() {
        let number = integer.borrow().ok_or(Failure::Internal)?.number.get();
        let number = number.get();
        if number.bit_len() > 4 * web_protocol::MAX_BIGINT_BYTES { return Err(Failure::Limit); }
        let decimal = number.to_radix(10, || cx.poll()).map_err(|_| script_failure(cx))?
            .ok_or(Failure::Limit)?;
        if decimal.len() > web_protocol::MAX_BIGINT_BYTES { return Err(Failure::Limit); }
        return Ok((Primitive::BigInt { bytes: decimal.len() as u32 }, Some(decimal.into_bytes())));
    } else if result.downcast::<JsString>().is_some() {
        let data = cx.with_str(result, |units| Utf16::String.encode(units))
            .map_err(|_| script_failure(cx))?.map_err(|_| Failure::Limit)?;
        return Ok((Primitive::String { bytes: data.len() as u32 }, Some(data)));
    } else {
        return Err(Failure::Unsupported);
    };
    Ok((primitive, None))
}

fn evaluate(cx: &Context, page: &Page<'_>, id: NonZeroU64, source: &[u16], by_value: bool)
    -> Result<(FromPage, Option<Vec<u8>>), Failure> {
    match page.evaluate(source) {
        Ok(result) => match primitive(cx, result) {
            Ok((value, data)) => Ok((FromPage::Evaluated { id, value }, data)),
            Err(Failure::Unsupported) if by_value => {
                let inspected = page.inspect_value(result);
                if let Some(reason) = cx.take_stop() { return Err(stopped(reason)); }
                match inspected {
                    Ok(value) => {
                        let data = web_protocol::encode_value(&value).map_err(|_| Failure::Internal)?;
                        Ok((FromPage::ByValue { id, bytes: data.len() as u32 }, Some(data)))
                    }
                    Err(reason) => Ok((FromPage::ValueError { id, reason }, None)),
                }
            }
            Err(reason) => Err(reason),
        },
        Err(EvaluationError::Runtime(error)) => {
            let thrown = error.exception().map_err(|_| script_failure(cx))?;
            let (value, data) = match primitive(cx, thrown) {
                Err(Failure::Unsupported) => return Err(Failure::Exception),
                other => other?,
            };
            Ok((FromPage::Thrown { id, value }, data))
        }
        Err(EvaluationError::Parse(_)) => Err(script_failure(cx)),
    }
}

pub fn run() -> io::Result<()> {
    let socket = crate::child::channel()?;
    let cx = Context::new(32 << 20, false).map_err(|_| io::Error::other("page heap"))?;
    let file_size = web_protocol::MAX_DOM.max(4 * web_protocol::MAX_PIXELS);
    crate::child::restrict(sandbox::page_filter(), 12, file_size as u64)?;
    let matched = font_match::match_family("Noto Sans", font_match::Style::REGULAR)
        .ok_or_else(|| io::Error::other("missing default font"))?;
    let fonts = web_font::Fonts::new(matched.bytes(), matched.face_index())
        .map_err(|_| io::Error::other("invalid default font"))?;
    let mut page: Option<Page<'_>> = None;
    let mut initial = None;
    let mut address = None;
    let mut last = 0;
    let mut pending = BTreeMap::new();
    let mut preloads = Vec::new();
    let mut remaining = web_protocol::MAX_SCRIPT;
    loop {
        let (request, data) = packet::request(&socket)?;
        let id = request.id();
        if id.get() <= last { return Err(io::ErrorKind::InvalidData.into()); }
        last = id.get();
        let _turn = turn::Turn::begin(id)?;
        let reason = match request {
            ToPage::SetIdentity { identity, .. } => {
                if let Some(page) = &mut page {
                    let languages: Vec<_> = identity.languages().iter().map(String::as_str).collect();
                    let result = NavigatorIdentity::new(identity.user_agent(), identity.platform(), &languages)
                        .and_then(|value| page.set_identity(value));
                    if let Err(error) = result {
                        packet::reply(&socket, &FromPage::Failed { id, reason: failure(error) }, None)?;
                        continue;
                    }
                } else {
                    initial = Some(identity);
                }
                packet::reply(&socket, &FromPage::IdentitySet { id }, None)?;
                continue;
            }
            ToPage::SetAddress { .. } if page.is_none() && address.is_none() && initial.is_some() => {
                let bytes = data.ok_or(io::ErrorKind::InvalidData)?;
                let url = request.address_text(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
                address = Some(url.to_owned());
                packet::reply(&socket, &FromPage::AddressSet { id }, None)?;
                continue;
            }
            ToPage::Preload { .. } if page.is_none() && address.is_some() => {
                let source = data.ok_or(io::ErrorKind::InvalidData)?;
                if preloads.len() == web_protocol::MAX_PRELOADS || source.len() > remaining {
                    Failure::Limit
                } else {
                    remaining -= source.len();
                    preloads.push(Utf16::Script.decode(&source).map_err(|_| io::ErrorKind::InvalidData)?);
                    packet::reply(&socket, &FromPage::Prepared { id }, None)?;
                    continue;
                }
            }
            ToPage::Commit { path, .. } if page.is_none() => {
                let html = data.ok_or(io::ErrorKind::InvalidData)?;
                let address = address.take().ok_or(io::ErrorKind::InvalidData)?;
                let mut resources = Resources { socket: &socket, address: &address, id, serial: NonZeroU32::MIN };
                let scripts = std::mem::take(&mut preloads);
                let sources: Vec<_> = scripts.iter().map(Vec::as_slice).collect();
                let initial = initial.take().ok_or(io::ErrorKind::InvalidData)?;
                let languages: Vec<_> = initial.languages().iter().map(String::as_str).collect();
                let identity = NavigatorIdentity::new(initial.user_agent(), initial.platform(), &languages)
                    .map_err(|_| io::ErrorKind::InvalidData)?;
                let result = Page::load_with_identity(&cx, &path, &html, &mut resources, &sources, identity).and_then(|next| {
                    let dom = next.serialize()?;
                    if dom.len() > web_protocol::MAX_DOM { return Err(Error::Limit); }
                    page = Some(next);
                    Ok(dom)
                });
                match result {
                    Ok(dom) => {
                        let bytes = dom.len() as u32;
                        packet::reply(&socket, &FromPage::Loaded { id, bytes }, Some(dom.as_bytes()))?;
                        continue;
                    }
                    Err(error) => failure(error),
                }
            }
            ToPage::Title { .. } => {
                let page = page.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                match page.title() {
                    Ok(title) => {
                        let units = title.encode_utf16().collect::<Vec<_>>();
                        let data = Utf16::String.encode(&units).map_err(|_| io::ErrorKind::InvalidData)?;
                        let bytes = data.len() as u32;
                        packet::reply(&socket, &FromPage::Title { id, bytes }, Some(&data))?;
                        continue;
                    }
                    Err(error) => failure(error),
                }
            }
            ToPage::TakeRequest { .. } => {
                let page = page.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                if pending.len() >= devtools_endpoint::endpoint::MAX_ACTIVE_SUBRESOURCES {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                match page.take_request() {
                    Ok(Some(request)) => {
                        let message = FromPage::Request { id, serial: request.serial, reference: request.reference };
                        if pending.contains_key(&request.serial) { return Err(io::ErrorKind::InvalidData.into()); }
                        packet::reply(&socket, &message, None)?;
                        pending.insert(request.serial, message);
                        continue;
                    }
                    Ok(None) => {
                        packet::reply(&socket, &FromPage::Idle { id }, None)?;
                        continue;
                    }
                    Err(error) => failure(error),
                }
            }
            ToPage::CheckRequest { serial, .. } => {
                let page = page.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                if !pending.contains_key(&serial) {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                match page.request_state(serial) {
                    Ok(state) => {
                        packet::reply(&socket, &FromPage::RequestState { id, serial, state }, None)?;
                        continue;
                    }
                    Err(error) => failure(error),
                }
            }
            ToPage::Response { serial, .. } | ToPage::NetworkError { serial, .. } => {
                let page = page.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                let queued = pending.remove(&serial).ok_or(io::ErrorKind::InvalidData)?;
                request.validate_completion(&queued).map_err(|_| io::ErrorKind::InvalidData)?;
                let response = if let ToPage::Response { status, .. } = request {
                    let body = data.as_deref().ok_or(io::ErrorKind::InvalidData)?;
                    let text = request.response_text(body).map_err(|_| io::ErrorKind::InvalidData)?;
                    Ok(web_page::TextResponse { status, text })
                } else { Err(web_page::NetworkError) };
                match page.complete_request(serial, response) {
                    Ok(()) => {
                        packet::reply(&socket, &FromPage::Completed { id }, None)?;
                        continue;
                    }
                    Err(error) => failure(error),
                }
            }
            ToPage::Mouse { width, height, .. } | ToPage::Wheel { width, height, .. } => {
                let page = page.as_mut().ok_or(io::ErrorKind::InvalidData)?;
                let view = Viewport { width, height, scale: 1 };
                let result = fonts.frame().map_err(Error::from).and_then(|mut font| match request {
                    ToPage::Mouse { input, .. } => page.mouse(view, &mut font, input)
                        .map(|()| FromPage::MouseProcessed { id }),
                    ToPage::Wheel { input, .. } => page.wheel(view, &mut font, input)
                        .map(|()| FromPage::WheelProcessed { id }),
                    _ => unreachable!(),
                });
                match result {
                    Ok(message) => {
                        packet::reply(&socket, &message, None)?;
                        continue;
                    }
                    Err(error) => failure(error),
                }
            }

            ToPage::HeapUsage { .. } if page.is_some() => {
                let heap = cx.heap();
                let used = heap.used();
                let allocated = heap.allocated();
                if allocated > web_protocol::MAX_HEAP_BYTES as usize {
                    Failure::Limit
                } else {
                    let used = u32::try_from(used).map_err(|_| io::ErrorKind::InvalidData)?;
                    packet::reply(&socket, &FromPage::HeapUsage { id, used, allocated: allocated as u32 }, None)?;
                    continue;
                }
            }
            ToPage::CollectGarbage { .. } if page.is_some() => {
                cx.heap().collect();
                packet::reply(&socket, &FromPage::GarbageCollected { id }, None)?;
                continue;
            }
            ToPage::Counters { .. } => {
                let page = page.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                match page.counters() {
                    Ok((nodes, listeners)) => {
                        packet::reply(&socket, &FromPage::Counters { id, nodes, listeners }, None)?;
                        continue;
                    }
                    Err(error) => failure(error),
                }
            }
            ToPage::Snapshot { .. } | ToPage::ObserveChanges { .. } => {
                let page = page.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                let nodes = if matches!(request, ToPage::ObserveChanges { .. }) {
                    page.observe_changes()
                } else {
                    page.snapshot()
                };
                match nodes.and_then(|nodes| {
                    web_protocol::encode_snapshot(nodes.as_slice()).map_err(|_| Error::Limit)
                }) {
                    Ok(data) => {
                        let bytes = data.len() as u32;
                        packet::reply(&socket, &FromPage::Snapshot { id, bytes }, Some(&data))?;
                        continue;
                    }
                    Err(error) => failure(error),
                }
            }
            ToPage::DrainChanges { .. } => {
                let page = page.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                match web_protocol::encode_changes(&page.drain_protocol_changes()) {
                    Ok(data) => {
                        let bytes = data.len() as u32;
                        packet::reply(&socket, &FromPage::Changes { id, bytes }, Some(&data))?;
                        continue;
                    }
                    Err(web_protocol::Error::AttachmentTooLarge) => Failure::Limit,
                    Err(_) => Failure::Internal,
                }
            }
            ToPage::DisableChanges { .. } => {
                page.as_ref().ok_or(io::ErrorKind::InvalidData)?.disable_changes();
                packet::reply(&socket, &FromPage::ChangesDisabled { id }, None)?;
                continue;
            }
            ToPage::CreateWorld { .. } | ToPage::EvaluateWorld { .. }
            | ToPage::EvaluateWorldByValue { .. } => Failure::Unsupported,
            ToPage::Query { scope, .. } => {
                let page = page.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                let selector = Utf16::Selector.decode(&data.ok_or(io::ErrorKind::InvalidData)?)
                    .map_err(|_| io::ErrorKind::InvalidData)?;
                match page.query_selector(scope, &selector) {
                    Ok(node) => {
                        packet::reply(&socket, &FromPage::Selected { id, node }, None)?;
                        continue;
                    }
                    Err(error) => failure(error),
                }
            }
            ToPage::Serialize { .. } | ToPage::OuterHtml { .. } => {
                let page = page.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                let result = match request {
                    ToPage::OuterHtml { node, .. } => page.outer_html(node),
                    _ => page.serialize(),
                };
                match result {
                    Ok(dom) if dom.len() <= web_protocol::MAX_DOM => {
                        let bytes = dom.len() as u32;
                        packet::reply(&socket, &FromPage::Serialized { id, bytes }, Some(dom.as_bytes()))?;
                        continue;
                    }
                    Ok(_) => Failure::Limit,
                    Err(error) => failure(error),
                }
            }
            ToPage::Boxes { width, height, .. } | ToPage::HitTest { width, height, .. }
            | ToPage::ClientRects { width, height, .. } | ToPage::Viewport { width, height, .. }
            | ToPage::ContentQuads { width, height, .. } | ToPage::InspectorBounds { width, height, .. }
            | ToPage::Scroll { width, height, .. } | ToPage::Reveal { width, height, .. } => {
                let page = page.as_mut().ok_or(io::ErrorKind::InvalidData)?;
                let result = fonts.frame().map_err(Error::from).and_then(|mut font| {
                    let view = Viewport { width, height, scale: 1 };
                    let metrics = match request {
                        ToPage::HitTest { x, y, .. } => {
                            let node = page.hit_test(view, &mut font, f64::from(x), f64::from(y))?;
                            return Ok((FromPage::HitTest { id, node }, None));
                        }
                        ToPage::ClientRects { node, .. } => {
                            let rects = page.client_rects(view, &mut font, node)?;
                            let data = web_protocol::encode_rects(rects.as_slice()).map_err(|_| Error::Limit)?;
                            return Ok((FromPage::ClientRects { id, bytes: data.len() as u32 }, Some(data)));
                        }
                        ToPage::ContentQuads { node, .. } => {
                            let rects = page.content_quads(view, &mut font, node)?;
                            let data = web_protocol::encode_rects(rects.as_slice()).map_err(|_| Error::Limit)?;
                            return Ok((FromPage::ContentQuads { id, bytes: data.len() as u32 }, Some(data)));
                        }
                        ToPage::InspectorBounds { node, .. } => {
                            let bounds = page.inspector_bounds(view, &mut font, node)?;
                            let data = web_protocol::encode_rects(bounds.as_slice()).map_err(|_| Error::Limit)?;
                            return Ok((FromPage::InspectorBounds { id, bytes: data.len() as u32 }, Some(data)));
                        }
                        ToPage::Boxes { .. } => {
                            let boxes = page.boxes(view, &mut font)?;
                            let data = web_protocol::encode_boxes(boxes.as_slice()).map_err(|_| Error::Limit)?;
                            return Ok((FromPage::Boxes { id, bytes: data.len() as u32 }, Some(data)));
                        }
                        ToPage::Viewport { .. } => page.viewport(view, &mut font)?,
                        ToPage::Scroll { x, y, .. } => page.scroll(view, &mut font, x, y)?,
                        ToPage::Reveal { node, .. } => page.reveal(view, &mut font, node)?,
                        _ => return Err(Error::Failed("invalid geometry request")),
                    };
                    Ok((FromPage::Viewport { id, metrics }, None))
                });
                match result {
                    Ok((reply, data)) => {
                        packet::reply(&socket, &reply, data.as_deref())?;
                        continue;
                    }
                    Err(error) => failure(error),
                }
            }
            ToPage::Render { width, height, .. } | ToPage::Capture { width, height, .. } => {
                let page = page.as_mut().ok_or(io::ErrorKind::InvalidData)?;
                let view = Viewport { width, height, scale: 1 };
                let rendered = fonts.frame().map_err(Error::from).and_then(|mut font| {
                    if let ToPage::Capture { content_width, content_height, .. } = request {
                        let pixels = page.capture_with_text(view, &mut font, content_width, content_height)?;
                        Ok((pixels, content_width, content_height))
                    } else {
                        Ok((page.render_with_text(view, &mut font)?, width, height))
                    }
                });
                match rendered {
                    Ok((pixels, width, height)) => {
                        packet::reply(&socket, &FromPage::Frame { id, width, height }, Some(pixels.as_slice()))?;
                        continue;
                    }
                    Err(error) => failure(error),
                }
            }
            ToPage::Evaluate { .. } | ToPage::EvaluateByValue { .. } | ToPage::Execute { .. } => {
                let page = page.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                let source = Utf16::Script.decode(&data.ok_or(io::ErrorKind::InvalidData)?)
                    .map_err(|_| io::ErrorKind::InvalidData)?;
                let result = if matches!(request, ToPage::Execute { .. }) {
                    page.evaluate(&source).map(|_| (FromPage::Executed { id }, None))
                        .map_err(|_| script_failure(&cx))
                } else {
                    evaluate(&cx, page, id, &source, matches!(request, ToPage::EvaluateByValue { .. }))
                };
                match (page.cookie_error(), page.storage_error()) {
                    (Some(web_page::CookieError::Internal), _) | (_, Some(web_page::StorageError::Internal)) => Failure::Internal,
                    (Some(web_page::CookieError::Limit), _) | (_, Some(web_page::StorageError::Limit)) => Failure::Limit,
                    (None | Some(web_page::CookieError::Denied),
                        None | Some(web_page::StorageError::Denied | web_page::StorageError::Quota)) => match result {
                        Ok((message, bytes)) => {
                            packet::reply(&socket, &message, bytes.as_deref())?;
                            continue;
                        }
                        Err(reason) => reason,
                    },
                }
            }
            ToPage::Stop { .. } => return packet::reply(&socket, &FromPage::Stopped { id }, None),
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        packet::reply(&socket, &FromPage::Failed { id, reason }, None)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn kernel_applies_worker_policies() {
        if std::env::var_os("MANGANESE_POLICY_CHILD").is_none() {
            for role in ["page", "network"] {
                let status = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "page::tests::kernel_applies_worker_policies"])
                    .env("MANGANESE_POLICY_CHILD", role).status().unwrap();
                assert_eq!(status.code(), Some(42), "{role}");
            }
            return;
        }

        let _cx = Context::new(32 << 20, false).unwrap();
        // SAFETY: this dedicated test process cannot wake the test runner after filtering.
        unsafe { libc::alarm(10); }
        if std::env::var("MANGANESE_POLICY_CHILD").unwrap() == "network" {
            crate::child::restrict(sandbox::native_network_filter(), 24, 18 << 20).unwrap();
        } else {
            crate::child::restrict(sandbox::page_filter(), 12, 8 << 20).unwrap();
        }
        let denied = |error: io::Error| assert_eq!(error.raw_os_error(), Some(libc::EPERM));
        denied(std::fs::File::open("/proc/self/status").unwrap_err());
        denied(std::net::TcpListener::bind("127.0.0.1:0").unwrap_err());
        // SAFETY: no socket descriptor or address is supplied. The filter must reject the call.
        assert_eq!(unsafe { libc::syscall(libc::SYS_connect, -1, 0, 0) }, -1);
        denied(io::Error::last_os_error());
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        let rw = libc::PROT_READ | libc::PROT_WRITE;
        // SAFETY: the kernel picks a fresh anonymous page and ignores the descriptor.
        let area = unsafe { libc::mmap(std::ptr::null_mut(), 4096, rw, flags, -1, 0) };
        assert_ne!(area, libc::MAP_FAILED);
        // SAFETY: area is our entire live page, with no outstanding references.
        assert_eq!(unsafe { libc::mprotect(area, 4096, libc::PROT_EXEC | libc::PROT_READ) }, -1);
        denied(io::Error::last_os_error());
        // SAFETY: area is still mapped, and nothing uses it after this call.
        assert_eq!(unsafe { libc::munmap(area, 4096) }, 0);
        // SAFETY: request a new anonymous page. Read the kernel error directly
        // because musl can translate EPERM to ENOMEM for anonymous mmap.
        let executable = unsafe { libc::syscall(libc::SYS_mmap, 0, 4096, rw | libc::PROT_EXEC, flags, -1, 0) };
        assert_eq!(executable, -1);
        denied(io::Error::last_os_error());
        // SAFETY: a null argument with size zero cannot create a child.
        assert_eq!(unsafe { libc::syscall(libc::SYS_clone3, 0, 0) }, -1);
        denied(io::Error::last_os_error());
        // SAFETY: only this disposable subprocess exits. The parent checks its status.
        unsafe { libc::_exit(42); }
    }
}
