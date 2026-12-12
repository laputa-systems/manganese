pub(super) mod document_redirect;
pub(super) mod document_completion;
pub(super) mod document_loader;
mod document_start;
pub(super) mod context;
pub(super) mod factory;
pub(super) mod document_request;
pub(super) mod document_response;
pub(super) mod cookie_manager;
pub(crate) mod cookie_list;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Write};
use std::net::IpAddr;

use services::{NodeLinkMemory, RouterState};
use services::parcel::{InlineParcel, RouterTransfer};
use super::{mojo::{Reply, binds, message, wide, word}, protocol};

pub(super) const BIND_SERVICE: u32 = 0x486a8d0b;
pub(super) const SET_UP_HTTP_AUTH: u32 = 0x5897af6f;
pub(super) const CONFIGURE_HTTP_AUTH_PREFS: u32 = 0x4e3f3e6d;
const START_NET_LOG: u32 = 0x68bf0b64;
pub(super) const SET_PARAMS: u32 = 0x55a4cbf2;
const GET_MANAGER: u32 = 0x4ee5ac24;
const ATTACH_NETLOG_PROXY: u32 = 0x4d76356f;
const UPDATE_CAPTURE_MODES: u32 = 0x71a32b0f;
const ADD_ENTRY: u32 = 0x56425a87;
const BIND_LISTENER: u32 = 0x73294012;

#[derive(Debug)]
struct Route {
    central: u64,
    decaying: u64,
    remaining: u64,
    incoming: u64,
    outgoing: u64,
    state: RouterState,
}

impl Route {
    fn adopt(link: &NodeLinkMemory, descriptor: &RouterTransfer) -> io::Result<Self> {
        let RouterTransfer::Bypassed { sublink, decaying, decaying_length, state_offset, outgoing } = *descriptor else {
            return Err(protocol("expected transferred central link"));
        };
        let state = link.adopt_router_state(state_offset)?;
        if decaying_length == 0 { state.mark_stable(); }
        Ok(Self { central: sublink, decaying, remaining: decaying_length, incoming: 0, outgoing, state })
    }

    fn matches(&self, sublink: u64) -> bool {
        sublink == if self.remaining == 0 { self.central } else { self.decaying }
    }

    fn check(&self, parcel: InlineParcel) -> io::Result<()> {
        if !self.matches(parcel.sublink) || self.incoming != parcel.parcel_sequence {
            return Err(protocol("unexpected native service route or sequence"));
        }
        Ok(())
    }

    fn version_reply(&mut self, bytes: &[u8]) -> io::Result<Reply> {
        if !message(bytes, u32::MAX, 1, 88) || wide(bytes, 56) != 24 || wide(bytes, 64) != 16
            || wide(bytes, 72) != 8 || wide(bytes, 80) != 8 { return Err(protocol("unsupported interface control request")); }
        let mut result = Reply::new(self.central, self.outgoing, bytes, 96);
        result.payload[56..80].copy_from_slice(&bytes[56..80]);
        result.payload[80..84].copy_from_slice(&16u32.to_le_bytes());
        super::advance(&mut self.outgoing)?;
        Ok(result)
    }

    fn delivered(&mut self) -> io::Result<()> {
        super::advance(&mut self.incoming)?;
        if self.remaining > 0 {
            self.remaining -= 1;
            if self.remaining == 0 { self.state.mark_stable(); }
        }
        Ok(())
    }
}

#[derive(Debug)]
struct InitialNetwork {
    connection: u32,
    subtype: u32,
    addresses: BTreeMap<IpAddr, [u8; 8]>,
    online: BTreeSet<i32>,
}

struct Objects<'a> {
    bytes: &'a [u8],
    next: usize,
}

impl Objects<'_> {
    fn skip_to(&mut self, pointer: usize) -> io::Result<()> {
        let address = pointer.checked_add(wide(self.bytes, pointer) as usize)
            .filter(|&at| at >= self.next && at % 8 == 0 && at <= self.bytes.len() - 8)
            .ok_or_else(|| protocol("invalid network parameter pointer"))?;
        self.next = address;
        Ok(())
    }

    fn claim(&mut self, pointer: usize) -> io::Result<(usize, usize, u32)> {
        let at = self.next;
        if wide(self.bytes, pointer) != (at - pointer) as u64 || self.bytes.len() - at < 8 {
            return Err(protocol("invalid network parameter pointer"));
        }
        let size = word(self.bytes, at) as usize;
        if size < 8 || size.next_multiple_of(8) > self.bytes.len() - at { return Err(protocol("invalid network parameter extent")); }
        self.next += size.next_multiple_of(8);
        Ok((at, size, word(self.bytes, at + 4)))
    }

    fn structure(&mut self, pointer: usize, size: usize) -> io::Result<usize> {
        let (at, actual, version) = self.claim(pointer)?;
        if (actual, version) != (size, 0) { return Err(protocol("unsupported network parameter structure")); }
        Ok(at)
    }

    fn array(&mut self, pointer: usize, stride: usize) -> io::Result<(usize, usize)> {
        let (at, size, count) = self.claim(pointer)?;
        if size != 8 + count as usize * stride { return Err(protocol("invalid network parameter array")); }
        Ok((at + 8, count as usize))
    }
}

fn initial_network(bytes: &[u8]) -> io::Result<InitialNetwork> {
    if bytes.len() < 72 || !message(bytes, SET_PARAMS, 0, bytes.len()) || wide(bytes, 56) != 16 {
        return Err(protocol("invalid NetworkService SetParams"));
    }
    let mut objects = Objects { bytes, next: 72 };
    let params = objects.structure(64, 48)?;
    let mut config = InitialNetwork { connection: word(bytes, params + 8), subtype: word(bytes, params + 12),
        addresses: BTreeMap::new(), online: BTreeSet::new() };
    if config.connection > 8 || config.subtype > 32 || wide(bytes, params + 32) != 0 || wide(bytes, params + 40) != 1 {
        return Err(protocol("unsupported network connection or transferred remote indices"));
    }
    if wide(bytes, params + 16) != 0 {
        let initial = objects.structure(params + 16, 24)?;
        let wrapper = objects.structure(initial + 8, 16)?;
        let map = objects.structure(wrapper + 8, 24)?;
        let (keys, count) = objects.array(map + 8, 8)?;
        let mut addresses = Vec::with_capacity(count);
        for i in 0..count {
            let ip = objects.structure(keys + 8 * i, 16)?;
            let (at, len) = objects.array(ip + 8, 1)?;
            let address = match len {
                4 => IpAddr::from(<[u8; 4]>::try_from(&bytes[at..at + 4]).unwrap()),
                16 => IpAddr::from(<[u8; 16]>::try_from(&bytes[at..at + 16]).unwrap()),
                _ => return Err(protocol("unsupported initial interface address")),
            };
            addresses.push(address);
        }
        let (values, length) = objects.array(map + 16, 8)?;
        if length != count { return Err(protocol("network interface map length mismatch")); }
        for (i, address) in addresses.into_iter().enumerate() {
            let value = objects.structure(values + 8 * i, 16)?;
            if config.addresses.insert(address, bytes[value + 8..value + 16].try_into().unwrap()).is_some() {
                return Err(protocol("duplicate interface address"));
            }
        }
        let links = objects.structure(initial + 16, 16)?;
        let (start, length) = objects.array(links + 8, 4)?;
        for i in 0..length { config.online.insert(word(bytes, start + i * 4) as i32); }
    }
    if objects.array(params + 24, 8)?.1 != 0 || objects.next != bytes.len() {
        return Err(protocol("unsupported network service environment"));
    }
    Ok(config)
}

#[derive(Debug)]
struct Parameters {
    _network: InitialNetwork,
    _observer: Route,
    _resolver: Route,
}

#[derive(Debug)]
struct NetLogProxy {
    _source: Route,
    sink: Route,
}

#[derive(Debug)]
pub(super) struct FileLog {
    file: File,
    has_events: bool,
}

impl Objects<'_> {
    fn string(&mut self, pointer: usize) -> io::Result<String> {
        let (at, len) = self.array(pointer, 1)?;
        std::str::from_utf8(&self.bytes[at..at + len]).map(str::to_owned).map_err(|_| protocol("invalid network parameter string"))
    }
}

fn auth_preferences(bytes: &[u8]) -> io::Result<super::AuthPreferences> {
    if bytes.len() < 72 || !message(bytes, CONFIGURE_HTTP_AUTH_PREFS, 0, bytes.len()) || wide(bytes, 56) != 16 {
        return Err(protocol("invalid dynamic HTTP auth configuration"));
    }
    let mut objects = Objects { bytes, next: 72 };
    let params = objects.structure(64, 56)?;
    let mut prefs = super::AuthPreferences::default();
    if wide(bytes, params + 8) != 0 {
        prefs.basic = false;
        prefs.digest = false;
        let (schemes, count) = objects.array(params + 8, 8)?;
        for i in 0..count {
            match objects.string(schemes + i * 8)?.as_str() {
                "basic" => prefs.basic = true,
                "digest" => prefs.digest = true,
                _ => (),
            }
        }
    }
    if objects.array(params + 16, 8)?.1 != 0 || !objects.string(params + 24)?.is_empty()
        || !objects.string(params + 32)?.is_empty() || !objects.string(params + 48)?.is_empty()
        || objects.next != bytes.len() || wide(bytes, params + 40) & !0x3f != 0 {
        return Err(protocol("unsupported HTTP auth preferences"));
    }
    prefs.basic_over_http = bytes[params + 40] & 0x20 != 0;
    Ok(prefs)
}

fn client_info(bytes: &[u8]) -> io::Result<BTreeMap<String, String>> {
    if bytes.len() < 104 || !message(bytes, START_NET_LOG, 0, bytes.len()) || wide(bytes, 56) != 48
        || wide(bytes, 72) != u64::MAX || wide(bytes, 80) != 1 || wide(bytes, 96) != 0 {
        return Err(protocol("unsupported StartNetLog configuration"));
    }
    let mut objects = Objects { bytes, next: 104 };
    let file = objects.structure(64, 16)?;
    if wide(bytes, file + 8) != 0 { return Err(protocol("invalid NetLog file index")); }
    let dictionary = objects.structure(88, 16)?;
    let map = objects.structure(dictionary + 8, 24)?;
    let (keys, count) = objects.array(map + 8, 8)?;
    if count != 1 || objects.string(keys)? != "clientInfo" { return Err(protocol("unsupported NetLog constant")); }
    let (values, count) = objects.array(map + 16, 16)?;
    if count != 1 || wide(bytes, values) != (6u64 << 32 | 16) { return Err(protocol("expected NetLog client dictionary")); }
    let dictionary = objects.structure(values + 8, 16)?;
    let map = objects.structure(dictionary + 8, 24)?;
    let (keys, count) = objects.array(map + 8, 8)?;
    let keys = (0..count).map(|i| objects.string(keys + 8 * i)).collect::<io::Result<Vec<_>>>()?;
    let (values, count) = objects.array(map + 16, 16)?;
    if keys.len() != count { return Err(protocol("NetLog client dictionary length mismatch")); }
    let mut info = BTreeMap::new();
    for (i, key) in keys.into_iter().enumerate() {
        let value = values + i * 16;
        if wide(bytes, value) != (4u64 << 32 | 16) || info.insert(key, objects.string(value + 8)?).is_some() {
            return Err(protocol("invalid NetLog client property"));
        }
    }
    if objects.next != bytes.len() { return Err(protocol("unexpected trailing NetLog constants")); }
    Ok(info)
}

pub(super) fn add_entry(log: &crate::NetLog, output: Option<&mut FileLog>, bytes: &[u8]) -> io::Result<()> {
    if !message(bytes, ADD_ENTRY, 0, 208) || wide(bytes, 56) != 40 || word(bytes, 64) != 497
        || wide(bytes, 72) != 24 || wide(bytes, 80) != 56 || wide(bytes, 88) != 64
        || wide(bytes, 96) != 24 || word(bytes, 104) != 25 || word(bytes, 108) == 0 || wide(bytes, 112) != 8
        || wide(bytes, 120) != 16 || wide(bytes, 136) != 16 || wide(bytes, 152) != 16 || wide(bytes, 160) != 8
        || wide(bytes, 168) != 24 || wide(bytes, 176) != 16 || wide(bytes, 184) != 16
        || wide(bytes, 192) != 8 || wide(bytes, 200) != 8 {
        return Err(protocol("unsupported proxied NetLog event"));
    }
    let source = crate::SourceType::CertVerifyProcCreated;
    let id = word(bytes, 108) as usize;
    match word(bytes, 68) {
        0 => log.begin(source, id, "CERT_VERIFY_PROC_CREATED"),
        1 => log.end(source, id, "CERT_VERIFY_PROC_CREATED"),
        _ => return Err(protocol("unexpected certificate verifier event phase")),
    }
    if let Some(log) = output {
        let entry = serde_json_lenient::json!({
            "type": word(bytes, 64), "phase": word(bytes, 68) + 1,
            "time": ((wide(bytes, 144) as i64) / 1000).to_string(),
            "source": {"type": word(bytes, 104), "id": word(bytes, 108) as i32,
                "start_time": ((wide(bytes, 128) as i64) / 1000).to_string()}
        });
        if log.has_events { log.file.write_all(b",")?; }
        log.file.write_all(&serde_json_lenient::to_vec(&entry)?)?;
        log.has_events = true;
    }
    Ok(())
}

#[derive(Debug, Default)]
pub(super) struct NetworkBinding {
    service: Option<Route>,
    params: Option<Parameters>,
    context: Option<Route>,
    cookie_manager: Option<Route>,
    cookie_lifetime: Option<std::sync::Arc<CookieManagerLifetime>>,
    cookie_tail: Option<smol::channel::Receiver<()>>,
    factory: Option<factory::BrowserFactory>,
    manager: Option<Route>,
    listener: Option<u32>,
    auth_initialized: bool,
    proxy: Option<NetLogProxy>,
    log: crate::NetLog,
    pub(super) output: LogOutput,
}

#[derive(Debug, Default)]
struct CookieManagerLifetime {
    closed: std::sync::atomic::AtomicBool,
    pending: std::sync::atomic::AtomicUsize,
}

pub(crate) struct CookieQuery {
    pub(super) query: cookie_list::Query,
    pub(super) request: Vec<u8>,
    pub(super) route: u64,
    pub(super) sequence: u64,
    pub(super) previous: Option<smol::channel::Receiver<()>>,
    done: smol::channel::Sender<()>,
    lifetime: std::sync::Arc<CookieManagerLifetime>,
}
impl CookieQuery {
    pub(super) fn closed(&self) -> bool { self.lifetime.closed.load(std::sync::atomic::Ordering::Relaxed) }
}
impl Drop for CookieQuery {
    fn drop(&mut self) {
        self.done.close();
        self.lifetime.pending.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

#[derive(Debug)]
pub(crate) struct BoundDocument {
    pub(super) request: document_loader::DocumentGet,
    loader: Route,
    client: Route,
}

impl BoundDocument {
    pub(super) fn endpoints(&self) -> (u64, u64) { (self.loader.central, self.client.central) }

    pub(super) fn allocations(&self) -> [(u64, u64, u32); 2] {
        [(&self.loader), (&self.client)].map(|route| (route.central, route.decaying, route.state.offset()))
    }
}

pub(super) type LogOutput = std::sync::Arc<std::sync::Mutex<Option<FileLog>>>;

impl NetworkBinding {
    pub(super) fn start_log(&mut self, parcel: InlineParcel, bytes: &[u8], file: File) -> io::Result<()> {
        let route = self.service.as_mut().ok_or_else(|| protocol("missing NetworkService for file grant"))?;
        route.check(parcel)?;
        if self.params.is_none() || self.output.lock().map_err(|_| protocol("NetLog stopped"))?.is_some() || self.proxy.is_some() || !file.metadata()?.is_file() {
            return Err(protocol("unexpected NetLog file grant"));
        }
        let info = client_info(bytes)?;
        *self.output.lock().map_err(|_| protocol("NetLog stopped"))? = Some(FileLog::new(file, info)?);
        route.delivered()
    }
}

impl FileLog {
    pub(super) fn new(mut file: File, info: BTreeMap<String, String>) -> io::Result<Self> {
        let constants = serde_json_lenient::json!({
            "clientInfo": info, "logCaptureMode": "Default", "logFormatVersion": 1,
            "logEventPhase": {"PHASE_BEGIN": 1, "PHASE_END": 2, "PHASE_NONE": 0},
            "logEventTypes": {"CERT_VERIFY_PROC_CREATED": 497}, "logSourceType": {"CERT_VERIFY_PROC_CREATED": 25}
        });
        file.write_all(b"{\"constants\":")?;
        file.write_all(&serde_json_lenient::to_vec(&constants)?)?;
        file.write_all(b",\"events\":[")?;
        Ok(Self { file, has_events: false })
    }
}

impl NetworkBinding {
    pub(super) fn finish_log(&mut self) -> io::Result<()> {
        if let Some(mut log) = self.output.lock().map_err(|_| protocol("NetLog stopped"))?.take() {
            log.file.write_all(b"]}")?;
            log.file.flush()?;
        }
        Ok(())
    }

    pub(super) fn close_factory_receiver(&mut self, close: services::parcel::RouteClosed) -> io::Result<u32> {
        let factory = self.factory.as_mut().ok_or_else(|| protocol("closure without a document factory"))?;
        let index = factory.receivers.iter().position(|route| route.central == close.sublink)
            .ok_or_else(|| protocol("closure for unknown document factory receiver"))?;
        let route = &factory.receivers[index];
        if route.remaining != 0 || route.incoming != close.sequence_length {
            return Err(protocol("document factory closed before its final parcel"));
        }
        let offset = factory.receivers.swap_remove(index).state.offset();
        if factory.receivers.is_empty() { self.factory = None; }
        Ok(offset)
    }

    pub(super) fn close_cookie_manager(&mut self, close: services::parcel::RouteClosed) -> io::Result<Option<u32>> {
        let Some(route) = self.cookie_manager.as_ref().filter(|route| route.central == close.sublink) else { return Ok(None); };
        if route.remaining != 0 || route.incoming != close.sequence_length {
            return Err(protocol("CookieManager closed before its final parcel"));
        }
        if let Some(lifetime) = self.cookie_lifetime.take() { lifetime.closed.store(true, std::sync::atomic::Ordering::Relaxed); }
        self.cookie_tail.take();
        Ok(self.cookie_manager.take().map(|route| route.state.offset()))
    }

    pub(super) fn cookie_query(&mut self, parcel: InlineParcel, bytes: &[u8], routers: &[RouterTransfer]) -> io::Result<Option<CookieQuery>> {
        let Some(manager) = &mut self.cookie_manager else { return Ok(None); };
        if !manager.matches(parcel.sublink) || bytes.get(12..16) != Some(&cookie_list::GET_COOKIE_LIST.to_le_bytes()) { return Ok(None); }
        manager.check(parcel)?;
        if !routers.is_empty() { return Err(protocol("unexpected CookieManager handles")); }
        let query = cookie_list::decode(bytes)?;
        let lifetime = self.cookie_lifetime.as_ref().ok_or_else(|| protocol("missing CookieManager lifetime"))?.clone();
        if lifetime.pending.load(std::sync::atomic::Ordering::Relaxed) >= super::MAX_ACTIVE_REQUESTS {
            return Err(protocol("too many pending CookieManager queries"));
        }
        lifetime.pending.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (done, next) = smol::channel::bounded(1);
        let previous = self.cookie_tail.replace(next);
        let result = CookieQuery { query, request: bytes.to_vec(), route: manager.central, sequence: manager.outgoing, previous, done, lifetime };
        super::advance(&mut manager.outgoing)?;
        manager.delivered()?;
        Ok(Some(result))
    }

    pub(super) fn document_factory(&self, sublink: u64) -> bool {
        self.factory.iter().flat_map(|factory| &factory.receivers).any(|route| route.matches(sublink))
    }

    pub(super) fn start_document(&mut self, parcel: InlineParcel, bytes: &[u8], routers: Vec<RouterTransfer>,
        link: &NodeLinkMemory, context: &context::NetworkContextHeaders) -> io::Result<BoundDocument> {
        let factory = self.factory.iter_mut().flat_map(|factory| &mut factory.receivers)
            .find(|route| route.matches(parcel.sublink)).ok_or_else(|| protocol("missing document factory"))?;
        factory.check(parcel)?;
        let start = document_loader::DocumentLoaderStart::decode(bytes, routers, context)?;
        let loader = Route::adopt(link, &start.loader)?;
        let client = Route::adopt(link, &start.client)?;
        factory.delivered()?;
        Ok(BoundDocument { request: start.request, loader, client })
    }

    pub(super) fn accepts(&self, sublink: u64, payload: &[u8]) -> bool {
        sublink == 1 && payload.len() >= 16 && word(payload, 12) == BIND_SERVICE
            || self.proxy.as_ref().is_some_and(|proxy| proxy.sink.matches(sublink))
            || self.document_factory(sublink)
            || self.service.iter().chain(&self.context).chain(&self.manager).chain(&self.cookie_manager).any(|route| route.matches(sublink))
    }

    pub(super) fn dispatch(&mut self, link: &NodeLinkMemory, parcel: InlineParcel, bytes: &[u8], routers: &[RouterTransfer],
        socket: &super::Socket) -> io::Result<Option<Reply>> {
        if parcel.sublink == 1 {
            let [descriptor] = routers else { return Err(protocol("expected one network service receiver")); };
            if self.service.is_some() || !binds(bytes, BIND_SERVICE, b"network.mojom.NetworkService") {
                return Err(protocol("unsupported network service bind"));
            }
            self.service = Some(Route::adopt(link, descriptor)?);
            return Ok(None);
        }
        if let Some(proxy) = &mut self.proxy {
            if proxy.sink.matches(parcel.sublink) {
                proxy.sink.check(parcel)?;
                if !routers.is_empty() { return Err(protocol("unexpected handles on NetLog entry")); }
                add_entry(&self.log, self.output.lock().map_err(|_| protocol("NetLog stopped"))?.as_mut(), bytes)?;
                proxy.sink.delivered()?;
                return Ok(None);
            }
        }
        if let Some(manager) = &mut self.manager {
            if manager.matches(parcel.sublink) {
                manager.check(parcel)?;
                if self.listener.is_some() || !routers.is_empty() || bytes.len() != 88 || word(bytes, 12) != BIND_LISTENER
                    || wide(bytes, 0) != (3u64 << 32 | 56) || word(bytes, 8) != 0 || word(bytes, 16) != 0
                    || wide(bytes, 32) != 24 || wide(bytes, 40) != 32 || wide(bytes, 56) != 16 || wide(bytes, 64) != 0
                    || wide(bytes, 72) != (1u64 << 32 | 12) || !(0x8000_0001..u32::MAX).contains(&word(bytes, 80)) {
                    return Err(protocol("invalid network interface change listener"));
                }
                manager.delivered()?;
                self.listener = Some(word(bytes, 80));
                return Ok(None);
            }
        }
        if let Some(manager) = &mut self.cookie_manager && manager.matches(parcel.sublink) {
            manager.check(parcel)?;
            if !routers.is_empty() { return Err(protocol("unexpected CookieManager handles")); }
            if self.cookie_lifetime.as_ref().is_some_and(|lifetime| lifetime.pending.load(std::sync::atomic::Ordering::Relaxed) != 0) {
                return Err(protocol("concurrent CookieManager request is not yet supported"));
            }
            if bytes.get(12..16) == Some(&u32::MAX.to_le_bytes()) {
                let reply = manager.version_reply(bytes)?;
                manager.delivered()?;
                return Ok(Some(reply));
            }
            let cookies = socket.worker_cookies.borrow_mut().cookies()?;
            let reply = cookie_manager::all_cookies_reply(manager.central, manager.outgoing, bytes, &cookies)?;
            super::advance(&mut manager.outgoing)?;
            manager.delivered()?;
            return Ok(Some(reply));
        }
        if let Some(context) = &mut self.context && context.matches(parcel.sublink) {
            context.check(parcel)?;
            let reply = match routers {
                [] => Some(context.version_reply(bytes)?),
                [receiver] if cookie_manager::bind_request(bytes) && self.cookie_manager.is_none() => {
                    socket.worker_cookies.borrow_mut().activate()?;
                    self.cookie_manager = Some(Route::adopt(link, receiver)?);
                    self.cookie_lifetime = Some(std::sync::Arc::new(CookieManagerLifetime::default()));
                    None
                }
                [receiver] if self.factory.is_none() => {
                    self.factory = Some(factory::BrowserFactory::bind(bytes, Route::adopt(link, receiver)?)?);
                    None
                }
                _ => return Err(protocol("unsupported document factory bind")),
            };
            context.delivered()?;
            return Ok(reply);
        }
        if let Some(factory) = &mut self.factory
            && let Some(route) = factory.receivers.iter_mut().find(|route| route.matches(parcel.sublink)) {
            route.check(parcel)?;
            match routers {
                [] => {
                    let reply = route.version_reply(bytes)?;
                    route.delivered()?;
                    return Ok(Some(reply));
                }
                [receiver] if factory::clones(bytes) => {
                    let clone = Route::adopt(link, receiver)?;
                    route.delivered()?;
                    factory.receivers.push(clone);
                    return Ok(None);
                }
                _ => return Err(protocol("unsupported document factory method")),
            }
        }
        let route = self.service.as_mut().ok_or_else(|| protocol("missing network service"))?;
        route.check(parcel)?;
        let mut reply = None;
        match routers {
            [observer, resolver] if self.params.is_none() => {
                let observer = Route::adopt(link, observer)?;
                let resolver = Route::adopt(link, resolver)?;
                self.params = Some(Parameters { _network: initial_network(bytes)?, _observer: observer, _resolver: resolver });
            }
            [source, sink] if self.proxy.is_none() && message(bytes, ATTACH_NETLOG_PROXY, 0, 80) => {
                if wide(bytes, 56) != 24 || wide(bytes, 64) != 0 || wide(bytes, 72) != 1 {
                    return Err(protocol("invalid NetLog proxy remote indices"));
                }
                let mut source = Route::adopt(link, source)?;
                let sink = Route::adopt(link, sink)?;
                let mut update = Reply::notification(source.central, source.outgoing, UPDATE_CAPTURE_MODES, 72);
                update.payload[56..60].copy_from_slice(&16u32.to_le_bytes());
                update.payload[64] = if self.output.lock().map_err(|_| protocol("NetLog stopped"))?.is_some() { 1 << 1 } else { 0 };
                super::advance(&mut source.outgoing)?;
                self.proxy = Some(NetLogProxy { _source: source, sink });
                reply = Some(update);
            }
            [receiver] if self.params.is_some() && bytes.len() >= 56 && word(bytes, 12) == context::CREATE_NETWORK_CONTEXT => {
                let headers = context::NetworkContextHeaders::decode(bytes)?;
                let context = Route::adopt(link, receiver)?;
                socket.context_headers.set(headers).map_err(|_| protocol("document context already bound"))?;
                self.context = Some(context);
            }
            [manager] if self.params.is_some() && self.manager.is_none() => {
                if !message(bytes, GET_MANAGER, 0, 72) || wide(bytes, 56) != 16 || wide(bytes, 64) != 0 {
                    return Err(protocol("invalid network change manager request"));
                }
                self.manager = Some(Route::adopt(link, manager)?);
            }
            [] if self.params.is_some() && !self.auth_initialized && message(bytes, SET_UP_HTTP_AUTH, 0, 96) => {
                if wide(bytes, 56) != 16 || wide(bytes, 64) != 8 || wide(bytes, 72) != 16
                    || wide(bytes, 80) != 8 || wide(bytes, 88) != 8 {
                    return Err(protocol("unsupported HTTP auth library configuration"));
                }
                self.auth_initialized = true;
            }
            [] if self.auth_initialized && bytes.len() >= 16 && word(bytes, 12) == CONFIGURE_HTTP_AUTH_PREFS => {
                let prefs = auth_preferences(bytes)?;
                *socket.auth_preferences.lock().expect("auth preferences mutex poisoned") = prefs;
            }
            [] if message(bytes, u32::MAX, 1, 88) => reply = Some(route.version_reply(bytes)?),
            _ => return Err(protocol("unsupported NetworkService request")),
        }
        route.delivered()?;
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_http_auth_preferences_select_the_allowed_server_challenge() {
        use crate::http_auth::Challenge;
        let both = include_bytes!("../../../services/tests/data/hydrogen-configure-http-auth.bin").as_slice();
        let basic = include_bytes!("../../../services/tests/data/hydrogen-configure-http-auth-basic.bin").as_slice();
        let digest = include_bytes!("../../../services/tests/data/hydrogen-configure-http-auth-digest.bin").as_slice();
        let fields = [(b"WWW-Authenticate".as_slice(), b"Basic realm=basic".as_slice()),
            (b"WWW-Authenticate".as_slice(), b"Digest realm=digest, nonce=nonce".as_slice())];
        let http = url::Url::parse("http://auth.test").unwrap();
        let https = url::Url::parse("https://auth.test").unwrap();
        let realms = |prefs, url: &url::Url| Challenge::offered_by_preference(prefs, url, &fields)
            .map(|challenge| challenge.scope().0.to_owned()).collect::<Vec<_>>();
        for (packet, expected) in [(both, vec!["digest", "basic"]), (basic, vec!["basic"]), (digest, vec!["digest"])] {
            assert_eq!(realms(auth_preferences(&packet[120..]).unwrap(), &http), expected);
        }
        let mut restricted = basic[120..].to_vec();
        restricted[112] &= !0x20;
        let prefs = auth_preferences(&restricted).unwrap();
        assert!(realms(prefs, &http).is_empty());
        assert_eq!(realms(prefs, &https), ["basic"]);
    }

    #[test]
    fn file_logging_decodes_the_browser_constants_and_rejects_other_configurations() {
        let packet = include_bytes!("../../../services/tests/data/hydrogen-start-netlog.bin");
        let size = word(packet, 116) as usize;
        let bytes = &packet[120..120 + size];
        assert_eq!(client_info(bytes).unwrap()["name"], "Chromium");
        for at in [64, 72, 80, 84, 88, 96, 112, 192, 212] {
            let mut invalid = bytes.to_vec();
            invalid[at] ^= 1;
            assert!(client_info(&invalid).is_err(), "invalid StartNetLog field {at}");
        }
    }

    #[test]
    fn proxied_verifier_events_use_the_same_netlog_observer() {
        let begin = include_bytes!("../../../services/tests/data/hydrogen-netlog-entry-begin.bin");
        let end = include_bytes!("../../../services/tests/data/hydrogen-netlog-entry-end.bin");
        let log = crate::NetLog::enabled();
        let disabled = crate::NetLog::disabled();
        for entry in [begin, end] {
            add_entry(&log, None, &entry[120..]).unwrap();
            add_entry(&disabled, None, &entry[120..]).unwrap();
        }
        assert_eq!(log.render(), ["CERT_VERIFY_PROC_CREATED|PHASE_BEGIN|CERT_VERIFY_PROC_CREATED|1|",
            "CERT_VERIFY_PROC_CREATED|PHASE_END|CERT_VERIFY_PROC_CREATED|1|"]);
        assert!(disabled.render().is_empty());
        let mut invalid = begin[120..].to_vec();
        invalid[108..112].fill(0);
        assert!(add_entry(&log, None, &invalid).is_err());
        assert_eq!(log.render().len(), 2);
    }

    #[test]
    fn set_params_loads_the_frozen_interface_map_and_rejects_invalid_references() {
        let packet = include_bytes!("../../../services/tests/data/hydrogen-network-set-params.bin");
        let bytes = &packet[120..488];
        let params = initial_network(bytes).unwrap();
        assert_eq!((params.connection, params.subtype), (6, 0));
        assert!(params.online.is_empty());
        assert_eq!(params.addresses.len(), 2);
        for (address, family, prefix) in [("127.0.0.1", 2, 8), ("::1", 10, 128)] {
            let value = params.addresses[&address.parse::<IpAddr>().unwrap()];
            assert_eq!((value[0], value[1], word(&value, 4)), (family, prefix, 1));
        }
        for at in [64, 88, 96, 112, 128, 168, 192, 224] {
            let mut bad = bytes.to_vec();
            bad[at] ^= 16;
            assert!(initial_network(&bad).is_err(), "invalid field at {at}");
        }
    }
}
