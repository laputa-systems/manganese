use std::cell::RefCell;
use std::io;
use std::num::NonZeroU64;
use std::rc::Rc;
use std::time::{Duration, Instant};

use devtools_endpoint::endpoint::{EventPublisher, NavigationReceiver, TargetLifetime};

use crate::child::{Role, Worker};
use web_protocol::{Failure, FromPage, Identity, Primitive, ToPage, Utf16};

use crate::identity::PageIdentity;
use crate::{interrupt, packet};

const TIMEOUT: Duration = Duration::from_secs(10);

pub struct Target {
    pub browser: Rc<NavigationReceiver>,
    pub storage: Rc<RefCell<crate::storage::Storage>>,
    pub events: EventPublisher,
    pub tab: TargetLifetime,
    pub loading: Option<crate::network::Loading>,
    pub base: Option<crate::network::Document>,
}

impl Target {
    pub fn closed(&self) -> bool {
        self.browser.is_shutdown() || self.tab.is_closed() || self.loading.as_ref().is_some_and(|load| load.stop.requested())
    }
}

struct Process {
    target: Option<Target>,
    worker: Worker,
    next: NonZeroU64,
    budget: packet::Budget,
}

impl Process {
    fn spawn(target: Option<Target>) -> io::Result<Self> {
        interrupt::checkpoint()?;
        if target.as_ref().is_some_and(Target::closed) { return Err(io::ErrorKind::ConnectionAborted.into()); }
        Ok(Self { worker: Worker::spawn(Role::Page)?, target, next: NonZeroU64::MIN, budget: packet::Budget::new() })
    }

    fn call(&mut self, request: ToPage, body: Option<&[u8]>) -> io::Result<(FromPage, Option<Vec<u8>>)> {
        self.next = self.next.checked_add(1).ok_or_else(|| io::Error::other("page request limit"))?;
        let (reply, bytes) = packet::exchange(&self.worker.socket, &request, body, Instant::now() + TIMEOUT,
            self.target.as_ref(), &mut self.budget)
            .inspect_err(|_| self.worker.terminate())?;
        match reply {
            FromPage::Failed { reason: Failure::Exception, .. } => Ok((reply, None)),
            FromPage::Failed { reason, .. } => Err(match reason {
                Failure::Interrupted => io::Error::new(io::ErrorKind::Interrupted, reason),
                Failure::Unsupported => io::Error::new(io::ErrorKind::Unsupported, reason),
                _ => io::Error::other(reason),
            }),
            _ => Ok((reply, bytes)),
        }
    }

    fn set_identity(&mut self, identity: Identity) -> io::Result<()> {
        let message = ToPage::SetIdentity { id: self.next, identity };
        match self.call(message, None)?.0 {
            FromPage::IdentitySet { .. } => Ok(()),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    fn stop(mut self) -> io::Result<()> {
        self.call(ToPage::Stop { id: self.next }, None)?;
        smol::block_on(self.worker.finish(Instant::now() + TIMEOUT))
    }
}

#[derive(Debug, PartialEq)]
pub enum Evaluation {
    Returned(Value),
    ByValue(web_protocol::InspectorValue),
    ValueError(web_protocol::ValueFailure),
    Thrown(Option<Value>),
}

#[derive(Debug, PartialEq)]
pub enum Value {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
    BigInt(String),
    String(Vec<u16>),
}

#[derive(Debug)]
pub(crate) struct Counters {
    pub nodes: u32,
    pub listeners: u32,
}

pub(crate) struct HeapUsage {
    pub used: u32,
    pub allocated: u32,
}

pub struct Page {
    process: Process,
}

#[derive(Debug)]
pub enum Capture { Viewport, Document }

fn decode_primitive(value: Primitive, data: Option<Vec<u8>>) -> io::Result<Value> {
    Ok(match value {
        Primitive::Undefined => Value::Undefined,
        Primitive::Null => Value::Null,
        Primitive::Boolean(value) => Value::Boolean(value),
        Primitive::Number(bits) => Value::Number(f64::from_bits(bits)),
        Primitive::String { .. } => Value::String(decode_string(data)?),
        Primitive::BigInt { .. } => {
            let bytes = data.ok_or(io::ErrorKind::InvalidData)?;
            let text = value.bigint_text(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            Value::BigInt(text.to_owned())
        }
    })
}

fn decode_string(data: Option<Vec<u8>>) -> io::Result<Vec<u16>> {
    Utf16::String.decode(&data.ok_or(io::ErrorKind::InvalidData)?)
        .map_err(|_| io::ErrorKind::InvalidData.into())
}

fn element(nodes: &[web_protocol::Node], node: u32) -> io::Result<usize> {
    let index = node as usize;
    match nodes.get(index).map(|node| &node.kind) {
        Some(web_protocol::NodeKind::Element { .. }) => Ok(index),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "layout reference is not a document element")),
    }
}

fn decode_models(data: &[u8], nodes: &[web_protocol::Node]) -> io::Result<Vec<web_protocol::BoxModel>> {
    let models = web_protocol::decode_boxes(data).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    for model in &models { element(nodes, model.node)?; }
    Ok(models)
}

impl Page {
    pub fn committed(&mut self) {
        if let Some(target) = &mut self.process.target { target.loading = None; }
    }

    pub fn network_document(&self) -> Option<&crate::network::Document> {
        self.process.target.as_ref()?.base.as_ref()
    }

    pub fn base(&self) -> Option<&url_parser::Url> {
        Some(&self.network_document()?.url)
    }

    pub fn load(
        address: &str, path: String, html: &[u8], target: Option<(Target, Identity)>, scripts: &[String],
    ) -> io::Result<(Self, String)> {
        if html.len() > web_protocol::MAX_HTML { return Err(io::ErrorKind::InvalidInput.into()); }
        if scripts.len() > web_protocol::MAX_PRELOADS {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Too many document-start scripts"));
        }
        let (target, navigator) = match target {
            Some((target, navigator)) => (Some(target), navigator),
            None => (None, PageIdentity::resolve(None).map_err(io::Error::other)?.navigator),
        };
        let mut process = Process::spawn(target)?;
        process.set_identity(navigator)?;
        let bytes = u32::try_from(address.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        let message = ToPage::SetAddress { id: process.next, bytes };
        message.address_text(address.as_bytes()).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let (FromPage::AddressSet { .. }, _) = process.call(message, Some(address.as_bytes()))? else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let mut remaining = web_protocol::MAX_SCRIPT;
        for script in scripts {
            let units = script.encode_utf16().collect::<Vec<_>>();
            let data = Utf16::Script.encode(&units).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            remaining = remaining.checked_sub(data.len()).ok_or_else(||
                io::Error::new(io::ErrorKind::InvalidInput, "Document-start scripts exceed 1 MiB"))?;
            process.call(ToPage::Preload { id: process.next, bytes: data.len() as u32 }, Some(&data))?;
        }
        let commit = ToPage::Commit { id: process.next, path, bytes: html.len() as u32 };
        let dom = process.call(commit, Some(html))?.1.ok_or(io::ErrorKind::InvalidData)?;
        let dom = String::from_utf8(dom).map_err(|_| io::ErrorKind::InvalidData)?;
        Ok((Self { process }, dom))
    }

    pub fn set_identity(&mut self, identity: PageIdentity) -> io::Result<()> {
        self.process.set_identity(identity.navigator)?;
        if let Some(base) = self.process.target.as_mut().and_then(|target| target.base.as_mut()) {
            base.agent = identity.headers;
        }
        Ok(())
    }

    pub fn mouse(&mut self, width: u32, height: u32, input: web_protocol::MouseInput) -> io::Result<()> {
        let (reply, _) = self.process.call(ToPage::Mouse { id: self.process.next, width, height, input }, None)?;
        match reply {
            FromPage::MouseProcessed { .. } => Ok(()),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }


    pub fn wheel(&mut self, width: u32, height: u32, input: web_protocol::WheelInput) -> io::Result<()> {
        let (reply, _) = self.process.call(ToPage::Wheel { id: self.process.next, width, height, input }, None)?;
        match reply {
            FromPage::WheelProcessed { .. } => Ok(()),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn take_request(&mut self) -> io::Result<Option<(NonZeroU64, String)>> {
        let (reply, _) = self.process.call(ToPage::TakeRequest { id: self.process.next }, None)?;
        match reply {
            FromPage::Idle { .. } => Ok(None),
            FromPage::Request { serial, reference, .. } => Ok(Some((serial, reference))),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn request_state(&mut self, serial: NonZeroU64) -> io::Result<web_protocol::RequestState> {
        let message = ToPage::CheckRequest { id: self.process.next, serial };
        match self.process.call(message, None)?.0 {
            FromPage::RequestState { state, .. } => Ok(state),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn complete_request(&mut self, serial: NonZeroU64, result: io::Result<crate::network::Load>) -> io::Result<()> {
        let id = self.process.next;
        let (message, data) = match &result {
            Ok(load) if self.process.budget.charge(load.body.len()) => {
                let status = load.status;
                let bytes = u32::try_from(load.body.len()).map_err(|_| io::ErrorKind::InvalidData)?;
                (ToPage::Response { id, serial, status, bytes }, Some(load.body.as_slice()))
            }
            _ => (ToPage::NetworkError { id, serial }, None),
        };
        match self.process.call(message, data)?.0 {
            FromPage::Completed { .. } => Ok(()),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn heap_usage(&mut self) -> io::Result<HeapUsage> {
        match self.process.call(ToPage::HeapUsage { id: self.process.next }, None)?.0 {
            FromPage::HeapUsage { used, allocated, .. } => Ok(HeapUsage { used, allocated }),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn collect_garbage(&mut self) -> io::Result<()> {
        match self.process.call(ToPage::CollectGarbage { id: self.process.next }, None)?.0 {
            FromPage::GarbageCollected { .. } => Ok(()),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn counters(&mut self) -> io::Result<Counters> {
        match self.process.call(ToPage::Counters { id: self.process.next }, None)?.0 {
            FromPage::Counters { nodes, listeners, .. } => Ok(Counters { nodes, listeners }),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn snapshot(&mut self) -> io::Result<Vec<web_protocol::Node>> {
        self.read_snapshot(ToPage::Snapshot { id: self.process.next })
    }

    pub fn observe_changes(&mut self) -> io::Result<Vec<web_protocol::Node>> {
        self.read_snapshot(ToPage::ObserveChanges { id: self.process.next })
    }

    pub fn drain_changes(&mut self) -> io::Result<web_protocol::Changes> {
        let (_, bytes) = self.process.call(ToPage::DrainChanges { id: self.process.next }, None)?;
        web_protocol::decode_changes(&bytes.ok_or(io::ErrorKind::InvalidData)?)
            .inspect_err(|_| self.process.worker.terminate())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    pub fn terminate(&mut self) { self.process.worker.terminate(); }

    pub fn disable_changes(&mut self) -> io::Result<()> {
        let (reply, _) = self.process.call(ToPage::DisableChanges { id: self.process.next }, None)?;
        match reply {
            FromPage::ChangesDisabled { .. } => Ok(()),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    fn read_snapshot(&mut self, request: ToPage) -> io::Result<Vec<web_protocol::Node>> {
        let (_, bytes) = self.process.call(request, None)?;
        web_protocol::decode_snapshot(&bytes.ok_or(io::ErrorKind::InvalidData)?)
            .inspect_err(|_| self.process.worker.terminate())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    pub fn viewport(&mut self, width: u32, height: u32) -> io::Result<web_protocol::ViewportMetrics> {
        let command = ToPage::Viewport { id: self.process.next, width, height };
        match self.process.call(command, None)?.0 {
            FromPage::Viewport { metrics, .. } => Ok(metrics),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn reveal(&mut self, width: u32, height: u32, node: u32) -> io::Result<()> {
        let command = ToPage::Reveal { id: self.process.next, width, height, node };
        match self.process.call(command, None)?.0 {
            FromPage::Viewport { .. } => Ok(()),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn boxes(&mut self, width: u32, height: u32, nodes: &[web_protocol::Node]) -> io::Result<Vec<web_protocol::BoxModel>> {
        let (_, bytes) = self.process.call(ToPage::Boxes { id: self.process.next, width, height }, None)?;
        decode_models(&bytes.ok_or(io::ErrorKind::InvalidData)?, nodes)
            .inspect_err(|_| self.process.worker.terminate())
    }

    pub fn hit_test(&mut self, width: u32, height: u32, x: u32, y: u32, nodes: &[web_protocol::Node])
        -> io::Result<Option<usize>> {
        let command = ToPage::HitTest { id: self.process.next, width, height, x, y };
        let FromPage::HitTest { node, .. } = self.process.call(command, None)?.0 else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        node.map(|id| element(nodes, id.get())).transpose()
            .inspect_err(|_| self.process.worker.terminate())
    }

    fn rects(&mut self, request: ToPage) -> io::Result<Vec<web_protocol::Rect>> {
        let (_, bytes) = self.process.call(request, None)?;
        bytes.ok_or(web_protocol::Error::Truncated)
            .and_then(|data| web_protocol::decode_rects(&data))
            .inspect_err(|_| self.process.worker.terminate())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    pub fn content_quads(&mut self, width: u32, height: u32, node: u32) -> io::Result<Vec<web_protocol::Rect>> {
        self.rects(ToPage::ContentQuads { id: self.process.next, width, height, node })
    }

    pub fn inspector_bounds(&mut self, width: u32, height: u32, node: u32) -> io::Result<Option<web_protocol::Rect>> {
        let mut rects = self.rects(ToPage::InspectorBounds { id: self.process.next, width, height, node })?;
        Ok(rects.pop())
    }

    pub fn query_selector(&mut self, scope: u32, selector: &[u16]) -> io::Result<Option<u32>> {
        let data = Utf16::Selector.encode(selector).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let command = ToPage::Query { id: self.process.next, scope, bytes: data.len() as u32 };
        match self.process.call(command, Some(&data))?.0 {
            FromPage::Selected { node, .. } => Ok(node.map(|id| id.get())),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn outer_html(&mut self, node: u32) -> io::Result<String> {
        let (_, bytes) = self.process.call(ToPage::OuterHtml { id: self.process.next, node }, None)?;
        String::from_utf8(bytes.ok_or(io::ErrorKind::InvalidData)?).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    pub fn title(&mut self) -> io::Result<String> {
        let reply = self.process.call(ToPage::Title { id: self.process.next }, None)?;
        let units = decode_string(reply.1)?;
        String::from_utf16(&units).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    pub fn screenshot(&mut self, width: u32, height: u32, area: Capture) -> io::Result<Vec<u8>> {
        let request = match area {
            Capture::Viewport => ToPage::Render { id: self.process.next, width, height },
            Capture::Document => {
                let metrics = self.viewport(width, height)?;
                ToPage::Capture {
                    id: self.process.next, width, height,
                    content_width: metrics.content_width, content_height: metrics.content_height,
                }
            }
        };
        request.attachment_len().map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let (FromPage::Frame { width, height, .. }, Some(pixels)) = self.process.call(request, None)? else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        if !pixels.chunks_exact(4).all(|p| p[3] == 255) {
            self.process.worker.terminate();
            return Err(io::ErrorKind::InvalidData.into());
        }
        crate::png(width, height, &pixels)
    }

    pub fn execute(&mut self, source: &str) -> io::Result<()> {
        let units: Vec<_> = source.encode_utf16().collect();
        let data = Utf16::Script.encode(&units).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let request = ToPage::Execute { id: self.process.next, bytes: data.len() as u32 };
        match self.process.call(request, Some(&data))?.0 {
            FromPage::Executed { .. } | FromPage::Failed { reason: Failure::Exception, .. } => Ok(()),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn evaluate(&mut self, source: &[u16], by_value: bool) -> io::Result<Evaluation> {
        let data = Utf16::Script.encode(source).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let id = self.process.next;
        let bytes = data.len() as u32;
        let request = if by_value { ToPage::EvaluateByValue { id, bytes } } else { ToPage::Evaluate { id, bytes } };
        let (reply, data) = self.process.call(request, Some(&data))?;
        if let FromPage::ByValue { .. } = reply {
            return data.as_deref().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
                .and_then(|bytes| web_protocol::decode_value(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)))
                .map(Evaluation::ByValue).inspect_err(|_| self.process.worker.terminate());
        }
        let decode = |value| decode_primitive(value, data).inspect_err(|_| self.process.worker.terminate());
        match reply {
            FromPage::Evaluated { value, .. } => Ok(Evaluation::Returned(decode(value)?)),
            FromPage::ValueError { reason, .. } => Ok(Evaluation::ValueError(reason)),
            FromPage::Thrown { value, .. } => Ok(Evaluation::Thrown(Some(decode(value)?))),
            FromPage::Failed { reason: Failure::Exception, .. } => Ok(Evaluation::Thrown(None)),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn stop(self) -> io::Result<()> { self.process.stop() }
}

#[test]
fn inspector_rejects_noncanonical_bigint_attachments() {
    let value = Primitive::BigInt { bytes: 2 };
    for data in [None, Some(b"9".to_vec()), Some(b"01".to_vec()), Some(b"-0".to_vec()),
        Some(b"1n".to_vec()), Some(vec![0xff, 0xfe])] {
        assert!(matches!(decode_primitive(value, data), Err(error) if error.kind() == io::ErrorKind::InvalidData));
    }
    assert!(matches!(decode_primitive(value, Some(b"-2".to_vec())), Ok(Value::BigInt(text)) if text == "-2"));
    let max = web_protocol::MAX_BIGINT_BYTES;
    let decode = |size: usize| decode_primitive(Primitive::BigInt { bytes: size as u32 }, Some(vec![b'9'; size]));
    assert!(matches!(decode(max), Ok(Value::BigInt(text)) if text.len() == max));
    assert!(matches!(decode(max + 1), Err(error) if error.kind() == io::ErrorKind::InvalidData));
}

#[test]
fn a_box_must_reference_an_element_of_this_document() {
    use std::num::NonZeroU32;
    use web_protocol::{BoxModel, Node, NodeKind, Rect, encode_boxes};

    let nodes = [
        Node { key: NonZeroU32::new(1).unwrap(), parent: 0, kind: NodeKind::Document },
        Node { key: NonZeroU32::new(2).unwrap(), parent: 0, kind: NodeKind::Element { tag: "html".into(), attributes: Vec::new() } },
        Node { key: NonZeroU32::new(3).unwrap(), parent: 1, kind: NodeKind::Text("sample".into()) },
    ];
    let rect = Rect { x: 0., y: 0., width: 24., height: 12. };
    let bytes = |node| encode_boxes(&[BoxModel { node, content: rect, padding: rect, border: rect, margin: rect }]).unwrap();
    assert_eq!(decode_models(&bytes(1), &nodes).unwrap()[0].border, rect);
    for invalid in [bytes(2), bytes(3), vec![]] {
        assert_eq!(decode_models(&invalid, &nodes).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}
