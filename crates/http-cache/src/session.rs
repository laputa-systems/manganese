//! The MGB1 record: a sequence of setup, request, clock, restart, entry-listing
//! and fault operations, decoded into the cache and its scripted network.

use crate::backend::{error, Fault, MemoryBackend, Operation};
use crate::cache::{hex, Cache, CacheMode, Headers, Log, NetRequest, NetResponse, Network, Request};

const SETUP: u8 = 0;
const REQUEST: u8 = 1;
const ADVANCE: u8 = 2;
const RESTART: u8 = 3;
const ENTRIES: u8 = 4;
const FAULT: u8 = 5;

const RESPONSE: u8 = 0;
const ERROR: u8 = 1;

enum Script {
    Error(i32),
    Response { status: String, headers: Vec<(Vec<u8>, Vec<u8>)>, body: Vec<u8> },
}

struct ScriptedNetwork {
    script: Vec<Script>,
    next: usize,
    log: Log,
}

impl Network for ScriptedNetwork {
    fn fetch(&mut self, request: &NetRequest) -> Result<NetResponse, i32> {
        let mut line = format!(
            "net method={} url={} headers={}",
            hex(request.method.as_bytes()),
            hex(request.url.as_bytes()),
            request.headers.lines().len()
        );
        for (name, value) in request.headers.ordered() {
            line.push(' ');
            line.push_str(&hex(name));
            line.push('=');
            line.push_str(&hex(value));
        }
        self.log.line(line);
        if self.next >= self.script.len() {
            self.log.line("net exhausted".to_owned());
            return Err(error::UNEXPECTED);
        }
        let item = self.script[self.next].clone();
        self.next += 1;
        match item {
            Script::Error(code) => Err(code),
            Script::Response { status, headers, body } => Ok(NetResponse { status, headers, body }),
        }
    }
}

impl Clone for Script {
    fn clone(&self) -> Script {
        match self {
            Script::Error(code) => Script::Error(*code),
            Script::Response { status, headers, body } => {
                Script::Response { status: status.clone(), headers: headers.clone(), body: body.clone() }
            }
        }
    }
}

struct Session {
    log: Log,
    cache: Option<Cache<MemoryBackend>>,
    max_bytes: i64,
    mode: CacheMode,
    now: i64,
}

impl Session {
    fn new() -> Session {
        Session { log: Log::new(), cache: None, max_bytes: 1 << 20, mode: CacheMode::Normal, now: 0 }
    }

    fn setup(&mut self, max_bytes: i64, mode: CacheMode) {
        self.max_bytes = max_bytes;
        self.mode = mode;
        let cache = Cache::new(MemoryBackend::new(max_bytes), mode, self.log.clone());
        self.cache = Some(cache);
    }

    fn cache(&mut self) -> &mut Cache<MemoryBackend> {
        if self.cache.is_none() {
            self.cache = Some(Cache::new(MemoryBackend::new(self.max_bytes), self.mode, self.log.clone()));
        }
        let now = self.now;
        let cache = self.cache.as_mut().expect("the cache was just created");
        cache.set_now(now);
        cache
    }

    fn restart(&mut self) {
        self.log.line("> restart".to_owned());
        let Some(cache) = self.cache.take() else { return };
        let backend = cache.into_backend();
        let mut cache = Cache::new(backend, self.mode, self.log.clone());
        cache.set_now(self.now);
        self.cache = Some(cache);
    }

    fn request(&mut self, url: String, method: String, load_flags: i32, headers: Vec<(Vec<u8>, Vec<u8>)>, body_length: usize, script: Vec<Script>) {
        self.log.line(format!("> request method={} url={} load={} body={body_length}", hex(method.as_bytes()), hex(url.as_bytes()), kind(load_flags)));
        let network_log = self.log.clone();
        let mut network = ScriptedNetwork { script, next: 0, log: network_log };
        let request = Request { url, method, load_flags, headers: Headers::from_lines(headers) };
        self.cache().execute(&request, &mut network);
    }

    fn advance(&mut self, micros: i64) {
        self.now += micros;
        self.log.line(format!("> advance {micros}"));
        if let Some(cache) = &mut self.cache {
            cache.advance(micros);
        }
    }

    fn entries(&mut self) {
        self.log.line("> entries".to_owned());
        let entries = self.cache.as_ref().map(Cache::entries).unwrap_or_default();
        self.log.line(format!("entries {}", entries.len()));
        for (key, meta, body) in entries {
            self.log.line(format!("entry {} meta={} body={}", hex(key.as_bytes()), u8::from(meta), body));
        }
    }

    fn fault(&mut self, kind: u8, key: String, stream: u8, at: u32, error: i32) -> Result<(), ()> {
        let Some(operation) = Operation::from_wire(kind) else { return Err(()) };
        self.cache().add_fault(Fault { operation, key, stream, at, error });
        Ok(())
    }
}

fn kind(load_flags: i32) -> u8 {
    match load_flags {
        0 => 0,
        value if value == crate::cache::load_flags::BYPASS_CACHE => 1,
        value if value == crate::cache::load_flags::VALIDATE_CACHE => 2,
        value if value == crate::cache::load_flags::DISABLE_CACHE => 3,
        value if value == crate::cache::load_flags::ONLY_FROM_CACHE => 4,
        value if value == crate::cache::load_flags::SUPPORT_ASYNC_REVALIDATION => 5,
        value if value == crate::cache::load_flags::BYPASS_CACHE | crate::cache::load_flags::SUPPORT_ASYNC_REVALIDATION => 6,
        _ => 0,
    }
}

fn load_flags(kind: u8) -> Option<i32> {
    Some(match kind {
        0 => crate::cache::load_flags::NORMAL,
        1 => crate::cache::load_flags::BYPASS_CACHE,
        2 => crate::cache::load_flags::VALIDATE_CACHE,
        3 => crate::cache::load_flags::DISABLE_CACHE,
        4 => crate::cache::load_flags::ONLY_FROM_CACHE,
        5 => crate::cache::load_flags::SUPPORT_ASYNC_REVALIDATION,
        6 => crate::cache::load_flags::BYPASS_CACHE | crate::cache::load_flags::SUPPORT_ASYNC_REVALIDATION,
        _ => return None,
    })
}

pub fn run(record: &[u8]) -> String {
    match execute(record) {
        Ok(text) => text,
        Err(()) => "invalid record\n".to_owned(),
    }
}

fn execute(record: &[u8]) -> Result<String, ()> {
    let mut reader = Reader::new(record);
    if reader.u8()? != 1 {
        return Err(());
    }
    let mut session = Session::new();
    while !reader.empty() {
        match reader.u8()? {
            SETUP => {
                let max_bytes = i64::from(reader.u32()?);
                let mode = reader.u8()?;
                let mode = match mode {
                    0 => CacheMode::Normal,
                    1 => CacheMode::Disable,
                    _ => return Err(()),
                };
                session.log.line(format!("> setup max_bytes={max_bytes} mode={}", u8::from(mode == CacheMode::Disable)));
                session.setup(max_bytes, mode);
            }
            REQUEST => {
                let url = reader.string()?;
                let method = reader.string()?;
                let kind = reader.u8()?;
                let load_flags = load_flags(kind).ok_or(())?;
                let count = reader.u16()?;
                let mut headers = Vec::new();
                for _ in 0..count {
                    headers.push((reader.short_bytes()?, reader.short_bytes()?));
                }
                let body = reader.long_bytes()?;
                let responses = reader.u16()?;
                let mut script = Vec::new();
                for _ in 0..responses {
                    script.push(read_response(&mut reader)?);
                }
                session.request(url, method, load_flags, headers, body.len(), script);
            }
            ADVANCE => {
                let micros = reader.i64()?;
                session.advance(micros);
            }
            RESTART => session.restart(),
            ENTRIES => session.entries(),
            FAULT => {
                let kind = reader.u8()?;
                let key = reader.string()?;
                let stream = reader.u8()?;
                let at = reader.u32()?;
                let error = reader.i32()?;
                session.fault(kind, key, stream, at, error)?;
            }
            _ => return Err(()),
        }
    }
    session.entries();
    Ok(session.log.take())
}

fn read_response(reader: &mut Reader<'_>) -> Result<Script, ()> {
    match reader.u8()? {
        ERROR => Ok(Script::Error(reader.i32()?)),
        RESPONSE => {
            let status = reader.string()?;
            let count = reader.u16()?;
            let mut headers = Vec::new();
            for _ in 0..count {
                headers.push((reader.short_bytes()?, reader.short_bytes()?));
            }
            let body = reader.long_bytes()?;
            match reader.u8()? {
                0 => Ok(Script::Response { status, headers, body }),
                1 => {
                    let _after = reader.u32()?;
                    let _error = reader.i32()?;
                    Ok(Script::Response { status, headers, body })
                }
                _ => Err(()),
            }
        }
        _ => Err(()),
    }
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data, at: 0 }
    }

    fn empty(&self) -> bool {
        self.at >= self.data.len()
    }

    fn bytes(&mut self, count: usize) -> Result<&'a [u8], ()> {
        let end = self.at.checked_add(count).ok_or(())?;
        let slice = self.data.get(self.at..end).ok_or(())?;
        self.at = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, ()> {
        Ok(self.bytes(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, ()> {
        let bytes = self.bytes(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, ()> {
        let bytes = self.bytes(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn i32(&mut self) -> Result<i32, ()> {
        Ok(self.u32()? as i32)
    }

    fn i64(&mut self) -> Result<i64, ()> {
        let bytes = self.bytes(8)?;
        Ok(i64::from_be_bytes(bytes.try_into().map_err(|_| ())?))
    }

    fn short_bytes(&mut self) -> Result<Vec<u8>, ()> {
        let count = self.u16()? as usize;
        Ok(self.bytes(count)?.to_vec())
    }

    fn long_bytes(&mut self) -> Result<Vec<u8>, ()> {
        let count = self.u32()? as usize;
        Ok(self.bytes(count)?.to_vec())
    }

    fn string(&mut self) -> Result<String, ()> {
        String::from_utf8(self.short_bytes()?).map_err(|_| ())
    }
}
