use profile_cookies::{CanonicalCookie, PartitionKey};
use url_parser::Url;

use crate::cookie::{CookieOptions, create, describe, source_type};
use crate::jar::{Jar, PartitionCollection};
use crate::status::InclusionStatus;

const CREATE: u8 = 0;
const INSERT: u8 = 1;
const GET: u8 = 2;
const DELETE: u8 = 3;
const DELETE_ALL: u8 = 4;
const GET_ALL: u8 = 5;
const REOPEN: u8 = 6;
const ADVANCE: u8 = 7;

struct Reader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    fn u8(&mut self) -> Option<u8> {
        let value = *self.data.get(self.position)?;
        self.position += 1;
        Some(value)
    }

    fn u16(&mut self) -> Option<u16> {
        if self.position + 2 > self.data.len() {
            return None;
        }
        let value = u16::from_be_bytes([self.data[self.position], self.data[self.position + 1]]);
        self.position += 2;
        Some(value)
    }

    fn u32(&mut self) -> Option<u32> {
        if self.position + 4 > self.data.len() {
            return None;
        }
        let value = u32::from_be_bytes([
            self.data[self.position],
            self.data[self.position + 1],
            self.data[self.position + 2],
            self.data[self.position + 3],
        ]);
        self.position += 4;
        Some(value)
    }

    fn i64(&mut self) -> Option<i64> {
        let high = u64::from(self.u32()?);
        let low = u64::from(self.u32()?);
        Some(((high << 32) | low) as i64)
    }

    fn string(&mut self) -> Option<String> {
        let length = usize::from(self.u16()?);
        if self.position + length > self.data.len() {
            return None;
        }
        let bytes = &self.data[self.position..self.position + length];
        self.position += length;
        std::str::from_utf8(bytes).ok().map(str::to_owned)
    }

    fn empty(&self) -> bool {
        self.position == self.data.len()
    }
}

fn partition(reader: &mut Reader<'_>) -> Option<Option<PartitionKey>> {
    let present = reader.u8()?;
    if present > 1 {
        return None;
    }
    if present == 0 {
        return Some(None);
    }
    let site = reader.string()?;
    let ancestor = reader.u8()?;
    if ancestor > 1 {
        return None;
    }
    Some(Some(PartitionKey { top_level_site: crate::cookie::schemeful_site(&site), has_cross_site_ancestor: ancestor == 1 }))
}

fn parse_url(value: &str) -> Option<Url> {
    Url::parse(value).ok()
}

fn status_line(status: &InclusionStatus) -> String {
    format!("status {}\n", status.describe())
}

fn describe_or_dash(cookie: Option<&CanonicalCookie>) -> String {
    match cookie {
        Some(cookie) => describe(cookie),
        None => "-".to_string(),
    }
}

/// One MGB1 record's cookie state, backed by an isolated scratch persistent store.
pub struct Session {
    jar: Jar,
}

impl Session {
    /// Opens a fresh scratch store for one record; returns `None` when the store cannot be created.
    pub fn try_new() -> Option<Self> {
        let store = crate::store::PersistentStore::open()?;
        Some(Self { jar: Jar::from_open_store(store, Vec::new(), crate::cookie::WINDOWS_TO_UNIX_EPOCH_MICROS) })
    }

    fn now(&self) -> i64 {
        self.jar.now()
    }

    /// Executes one MGB1 record and returns the peer's textual response; a malformed record yields `invalid record`.
    pub fn execute(&mut self, input: &[u8]) -> String {
        let mut reader = Reader::new(input);
        if reader.u8() != Some(1) {
            return "invalid record\n".to_string();
        }
        let mut out = String::new();
        while !reader.empty() {
            let Some(op) = reader.u8() else { return "invalid record\n".to_string() };
            match op {
                CREATE => {
                    let Some(url) = reader.string() else { return "invalid record\n".to_string() };
                    let Some(line) = reader.string() else { return "invalid record\n".to_string() };
                    let Some(source) = reader.u8() else { return "invalid record\n".to_string() };
                    let Some(key) = partition(&mut reader) else { return "invalid record\n".to_string() };
                    out.push_str(&self.create(&url, &line, source, key));
                }
                INSERT => {
                    let Some(url) = reader.string() else { return "invalid record\n".to_string() };
                    let Some(line) = reader.string() else { return "invalid record\n".to_string() };
                    let Some(source) = reader.u8() else { return "invalid record\n".to_string() };
                    let Some(key) = partition(&mut reader) else { return "invalid record\n".to_string() };
                    let Some(flags) = reader.u8() else { return "invalid record\n".to_string() };
                    let Some(context) = reader.u8() else { return "invalid record\n".to_string() };
                    if context > 3 {
                        return "invalid record\n".to_string();
                    }
                    out.push_str(&self.insert(&url, &line, source, key, flags, context));
                }
                GET => {
                    let Some(url) = reader.string() else { return "invalid record\n".to_string() };
                    let Some(flags) = reader.u8() else { return "invalid record\n".to_string() };
                    let Some(context) = reader.u8() else { return "invalid record\n".to_string() };
                    let Some(mode) = reader.u8() else { return "invalid record\n".to_string() };
                    if context > 3 || mode > 2 {
                        return "invalid record\n".to_string();
                    }
                    let collection = if mode == 1 {
                        PartitionCollection::All
                    } else if mode == 2 {
                        let Some(key) = partition(&mut reader) else { return "invalid record\n".to_string() };
                        PartitionCollection::One(key)
                    } else {
                        PartitionCollection::Empty
                    };
                    out.push_str(&self.get(&url, flags, context, collection));
                }
                DELETE => {
                    let Some(name) = reader.string() else { return "invalid record\n".to_string() };
                    let Some(domain) = reader.string() else { return "invalid record\n".to_string() };
                    let Some(path) = reader.string() else { return "invalid record\n".to_string() };
                    let Some(port) = reader.u32() else { return "invalid record\n".to_string() };
                    let port = port as i32;
                    let Some(scheme) = reader.u8() else { return "invalid record\n".to_string() };
                    if scheme > 2 {
                        return "invalid record\n".to_string();
                    }
                    let Some(value) = reader.string() else { return "invalid record\n".to_string() };
                    let Some(key) = partition(&mut reader) else { return "invalid record\n".to_string() };
                    out.push_str(&format!("delete {}\n", self.jar.delete(&name, &domain, &path, port, i32::from(scheme), &value, key.as_ref())));
                }
                DELETE_ALL => {
                    out.push_str(&format!("deleteall {}\n", self.jar.delete_all()));
                }
                GET_ALL => {
                    let cookies = self.jar.all(self.now());
                    out.push_str(&format!("all {}\n", cookies.len()));
                    for cookie in cookies {
                        out.push_str(&format!("c {}\n", describe(&cookie)));
                    }
                }
                REOPEN => {
                    self.jar.reopen();
                    out.push_str("reopen\n");
                }
                ADVANCE => {
                    let Some(micros) = reader.i64() else { return "invalid record\n".to_string() };
                    self.jar.advance(micros);
                    out.push_str("advance\n");
                }
                _ => return "invalid record\n".to_string(),
            }
        }
        out
    }

    fn create(&self, url: &str, line: &str, source: u8, key: Option<PartitionKey>) -> String {
        let Some(url) = parse_url(url) else {
            let mut status = InclusionStatus::default();
            status.add_exclusion(crate::status::exclusion::FAILURE_TO_STORE);
            return format!("create reject\n{}cookie -\n", status_line(&status));
        };
        let result = create(&url, line, self.now(), key, source_type(source));
        format!(
            "create {}\n{}{}",
            if result.cookie.is_some() { "ok" } else { "reject" },
            status_line(&result.status),
            format!("cookie {}\n", describe_or_dash(result.cookie.as_ref()))
        )
    }

    fn insert(&mut self, url: &str, line: &str, source: u8, key: Option<PartitionKey>, flags: u8, context: u8) -> String {
        let Some(url) = parse_url(url) else {
            let mut status = InclusionStatus::default();
            status.add_exclusion(crate::status::exclusion::FAILURE_TO_STORE);
            return format!(
                "insert create=reject\n{}cookie -\naccess include=0 status {} effective=-1 secure=0\n",
                status_line(&status),
                InclusionStatus::default().describe()
            );
        };
        let result = create(&url, line, self.now(), key, source_type(source));
        let options = CookieOptions::from_bits(flags, context);
        let Some(cookie) = result.cookie.clone() else {
            return format!(
                "insert create=reject\n{}cookie -\naccess include=0 status {} effective=-1 secure=0\n",
                status_line(&result.status),
                InclusionStatus::default().describe()
            );
        };
        let access = self.jar.set(cookie.clone(), &url, &options);
        format!(
            "insert create=ok\n{}cookie {}\naccess include={} effective={} secure={}\n",
            status_line(&result.status),
            describe(&cookie),
            u8::from(access.include()),
            access.effective_same_site.numeric(),
            u8::from(access.allowed_to_access_secure_cookies),
        )
    }

    fn get(&mut self, url: &str, flags: u8, context: u8, collection: PartitionCollection) -> String {
        let Some(url) = parse_url(url) else { return String::from("get included 0 excluded 0\nline \n") };
        let options = CookieOptions::from_bits(flags, context);
        let (included, excluded) = self.jar.get(&url, &options, collection);
        let mut out = format!("get included {} excluded {}\n", included.len(), excluded.len());
        for (cookie, access) in &included {
            out.push_str(&format!(
                "inc {} eff={} status={}\n",
                describe(cookie),
                access.effective_same_site.numeric(),
                access.status.describe()
            ));
        }
        for (cookie, access) in &excluded {
            out.push_str(&format!(
                "exc {} eff={} status={}\n",
                describe(cookie),
                access.effective_same_site.numeric(),
                access.status.describe()
            ));
        }
        let line = self.jar.line(&included);
        out.push_str(&format!("line {}\n", hex(line.as_bytes())));
        out
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}
