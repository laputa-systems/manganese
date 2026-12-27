use std::collections::VecDeque;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use devtools_endpoint::endpoint::monotonic_timestamp;
use devtools_endpoint::registry::{IdSource, RandomIds};
use serde_json::{Value, json};

use crate::{Result, text};

const ENTRIES: usize = 32;
const MAX_BYTES: usize = 4 << 20;

enum Capture {
    Pending(Vec<u8>),
    Unavailable,
    Complete(Vec<u8>),
}

struct Transfer {
    key: String,
    request: String,
    kind: Resource,
    url: String,
    capture: Capture,
    finished: bool,
}

#[derive(Default)]
pub struct Network {
    requests: VecDeque<Transfer>,
}

#[derive(Clone, Copy)]
enum Resource { Document, Xhr, Fetch, Script, Image, Other }

impl Resource {
    fn parse(packet: &Value) -> Result<Self> {
        if packet["navigation"].as_bool().ok_or("missing navigation flag")? {
            return Ok(Self::Document);
        }
        Ok(match packet["initiator"].as_str() {
            Some("xmlhttprequest") => Self::Xhr,
            Some("fetch") => Self::Fetch,
            Some("script") => Self::Script,
            Some("img") => Self::Image,
            _ => Self::Other,
        })
    }

    fn cdp(self) -> &'static str {
        match self {
            Self::Document => "Document",
            Self::Xhr => "XHR",
            Self::Fetch => "Fetch",
            Self::Script => "Script",
            Self::Image => "Image",
            Self::Other => "Other",
        }
    }
}

enum Phase { Headers, Body, End }

impl Network {
    pub fn body(&self, request: &str) -> Result<Value> {
        let transfer = self.requests.iter().find(|transfer| transfer.request == request)
            .ok_or("unknown network request")?;
        let Capture::Complete(bytes) = &transfer.capture else {
            return Err("response body unavailable".into());
        };
        Ok(json!({"body":STANDARD.encode(bytes),"base64Encoded":true}))
    }

    pub fn packet(&mut self, context: &str, loader: &str, packet: &Value) -> Result<Option<Value>> {
        let key = text(packet, "request")?;
        let timestamp = monotonic_timestamp();
        let phase = match text(packet, "phase")? {
            "headers" => Phase::Headers,
            "body" => Phase::Body,
            "end" => Phase::End,
            "start" => return self.start(context, loader, packet, key, timestamp),
            other => return Err(format!("unknown inspection phase {other}").into()),
        };
        let remaining = MAX_BYTES - self.requests.iter().map(|record| match &record.capture {
            Capture::Complete(bytes) | Capture::Pending(bytes) => bytes.len(),
            Capture::Unavailable => 0,
        }).sum::<usize>();
        let record = self.requests.iter_mut().find(|record| record.key == key && !record.finished)
            .ok_or("missing active transfer")?;
        let id = &record.request;
        let kind = record.kind.cdp();
        let event = match phase {
            Phase::Headers => json!({"method":"Network.responseReceived","params":{
                "requestId":id,"frameId":context,"loaderId":loader,"type":kind,"timestamp":timestamp,
                "response":{"url":record.url,"status":packet["status"].as_u64().ok_or("missing status")?}
            }}),
            Phase::Body => {
                if let Capture::Pending(bytes) = &mut record.capture {
                    let chunk = STANDARD.decode(text(packet, "base64")?)?;
                    if chunk.len() <= remaining {
                        bytes.extend_from_slice(&chunk);
                    } else {
                        record.capture = Capture::Unavailable;
                    }
                }
                return Ok(None);
            }
            Phase::End => {
                let failed = packet["failed"].as_bool().ok_or("missing transfer result")?;
                let canceled = packet["canceled"].as_bool().ok_or("missing cancellation status")?;
                let count = packet["bytes"].as_u64().ok_or("missing transfer size")?;
                record.finished = true;
                let previous = std::mem::replace(&mut record.capture, Capture::Unavailable);
                if failed {
                    let error = if canceled { "net::ERR_ABORTED" } else { "net::ERR_FAILED" };
                    json!({"method":"Network.loadingFailed","params":{
                        "requestId":id,"type":kind,"timestamp":timestamp,"canceled":canceled,"errorText":error
                    }})
                } else {
                    if let Capture::Pending(bytes) = previous && bytes.len() as u64 == count {
                        record.capture = Capture::Complete(bytes);
                    }
                    json!({"method":"Network.loadingFinished","params":{
                        "requestId":id,"timestamp":timestamp,"encodedDataLength":count
                    }})
                }
            }
        };
        Ok(Some(event))
    }

    fn start(&mut self, context: &str, loader: &str, packet: &Value, key: &str, timestamp: f64) -> Result<Option<Value>> {
        if self.requests.iter().any(|record| !record.finished && record.key == key) {
            return Err("duplicate active transfer".into());
        }
        let kind = Resource::parse(packet)?;
        let url = text(packet, "url")?;
        let method = text(packet, "method")?;
        if self.requests.len() == ENTRIES {
            let old = self.requests.iter().position(|record| record.finished).ok_or("too many active transfers")?;
            self.requests.remove(old);
        }
        let request = RandomIds.target_id();
        let event = json!({"method":"Network.requestWillBeSent","params":{
            "requestId":request,"loaderId":loader,"frameId":context,"type":kind.cdp(),"timestamp":timestamp,
            "request":{"url":url,"method":method}
        }});
        self.requests.push_back(Transfer {
            key: key.to_owned(), request, kind, url: url.to_owned(), capture: Capture::Pending(Vec::new()), finished: false,
        });
        Ok(Some(event))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start() -> Value {
        json!({"phase":"start","request":"1","url":"http://127.0.0.1/menu","method":"GET","navigation":true})
    }

    #[test]
    fn bodies_are_confined_to_one_page_and_one_completed_request() {
        let mut a = Network::default();
        let mut b = Network::default();
        let opened = a.packet("a","x",&start()).unwrap().unwrap();
        assert!(a.packet("a","x",&start()).is_err());
        let other = b.packet("b","y",&start()).unwrap().unwrap();
        let id = text(&opened["params"],"requestId").unwrap();
        assert_ne!(id, text(&other["params"],"requestId").unwrap());
        let part = json!({"phase":"body","request":"1","base64":"YQ=="});
        let mut end = json!({"phase":"end","request":"1","failed":false,"canceled":false,"bytes":2});
        a.packet("a","x",&part).unwrap();
        assert!(a.body(id).is_err());
        a.packet("a","x",&part).unwrap();
        a.packet("a","x",&end).unwrap();
        assert_eq!(a.body(id).unwrap()["body"], "YWE=");
        assert!(b.body(id).is_err());
        assert!(a.packet("a","x",&end).is_err());
        end["failed"] = true.into();
        end["canceled"] = true.into();
        let failed = b.packet("b","y",&end).unwrap().unwrap();
        assert_eq!(failed["params"]["errorText"],"net::ERR_ABORTED");
        assert!(b.body(text(&other["params"],"requestId").unwrap()).is_err());
    }

    #[test]
    fn unknown_events_leave_the_transfer_open() {
        let mut net = Network::default();
        net.packet("a","x",&start()).unwrap();
        assert!(net.packet("a","x",&json!({"phase":"unexpected","request":"1"})).is_err());
        let end = json!({"phase":"end","request":"1","failed":false,"canceled":false,"bytes":0});
        assert!(net.packet("a","x",&end).unwrap().is_some());
    }

    #[test]
    fn a_short_body_never_looks_complete() {
        let mut net = Network::default();
        let request = net.packet("a","x",&start()).unwrap().unwrap();
        net.packet("a","x",&json!({"phase":"end","request":"1","failed":false,"canceled":false,"bytes":1})).unwrap();
        assert!(net.body(text(&request["params"],"requestId").unwrap()).is_err());
    }
}
