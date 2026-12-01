//! The MGB1 record for the fetch box: a sequence of setup, request, cookie,
//! clock and entry operations. Requests carry the Fetch-level inputs (cache
//! mode, credentials mode, referrer and policy, priority, cancellation) and
//! the scripted network responses the request path consumes.

#[derive(Clone, Debug)]
pub enum ScriptResponse {
    Response { status: String, headers: Vec<(Vec<u8>, Vec<u8>)>, body: Vec<u8> },
    Error(i32),
    Pending,
}

#[derive(Clone, Debug)]
pub struct RequestSpec {
    pub url: String,
    pub method: String,
    pub cache_mode: u8,
    pub credentials: u8,
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    pub chunks: Vec<Vec<u8>>,
    pub chunked: bool,
    pub priority: u16,
    pub referrer: String,
    pub referrer_policy: u8,
    pub abort: u8,
    pub abort_arg: u32,
    pub responses: Vec<ScriptResponse>,
}

#[derive(Clone, Debug)]
pub enum Op {
    Setup { max_bytes: u32, mode: u8 },
    Request(RequestSpec),
    Cookie { url: String, line: String },
    Advance(i64),
    Entries,
}

pub struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Reader { data, at: 0 }
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        let slice = self.data.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|bytes| bytes[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|bytes| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn i32(&mut self) -> Option<i32> {
        self.u32().map(|value| value as i32)
    }

    fn i64(&mut self) -> Option<i64> {
        self.take(8).map(|bytes| i64::from_be_bytes(bytes.try_into().expect("eight bytes")))
    }

    fn short(&mut self) -> Option<Vec<u8>> {
        let size = usize::from(self.u16()?);
        self.take(size).map(<[u8]>::to_vec)
    }

    fn long(&mut self) -> Option<Vec<u8>> {
        let size = self.u32()? as usize;
        self.take(size).map(<[u8]>::to_vec)
    }

    fn short_text(&mut self) -> Option<String> {
        String::from_utf8(self.short()?).ok()
    }

    fn empty(&self) -> bool {
        self.at == self.data.len()
    }
}

fn response(reader: &mut Reader<'_>) -> Option<ScriptResponse> {
    match reader.u8()? {
        0 => {
            let status = reader.short_text()?;
            let count = reader.u16()?;
            let mut headers = Vec::with_capacity(usize::from(count));
            for _ in 0..count {
                let name = reader.short()?;
                let value = reader.short()?;
                headers.push((name, value));
            }
            let body = reader.long()?;
            if reader.u8()? > 1 {
                return None;
            }
            Some(ScriptResponse::Response { status, headers, body })
        }
        1 => Some(ScriptResponse::Error(reader.i32()?)),
        2 => Some(ScriptResponse::Pending),
        _ => None,
    }
}

pub fn decode(record: &[u8]) -> Option<Vec<Op>> {
    let mut reader = Reader::new(record);
    if reader.u8()? != 1 {
        return None;
    }
    let mut ops = Vec::new();
    while !reader.empty() {
        let op = match reader.u8()? {
            0 => {
                let max_bytes = reader.u32()?;
                let mode = reader.u8()?;
                if mode > 1 {
                    return None;
                }
                Op::Setup { max_bytes, mode }
            }
            1 => {
                let url = reader.short_text()?;
                let method = reader.short_text()?;
                let cache_mode = reader.u8()?;
                let credentials = reader.u8()?;
                if cache_mode > 5 || credentials > 2 {
                    return None;
                }
                let count = reader.u16()?;
                let mut headers = Vec::with_capacity(usize::from(count));
                for _ in 0..count {
                    headers.push((reader.short()?, reader.short()?));
                }
                let chunked = match reader.u8()? {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                let count = reader.u16()?;
                let mut chunks = Vec::with_capacity(usize::from(count));
                for _ in 0..count {
                    chunks.push(reader.long()?);
                }
                let priority = reader.u16()?;
                if priority > 5 {
                    return None;
                }
                let referrer = reader.short_text()?;
                let referrer_policy = reader.u8()?;
                let abort = reader.u8()?;
                if referrer_policy > 7 || abort > 3 {
                    return None;
                }
                let abort_arg = reader.u32()?;
                let count = reader.u16()?;
                let mut responses = Vec::with_capacity(usize::from(count));
                for _ in 0..count {
                    responses.push(response(&mut reader)?);
                }
                Op::Request(RequestSpec {
                    url,
                    method,
                    cache_mode,
                    credentials,
                    headers,
                    chunks,
                    chunked,
                    priority,
                    referrer,
                    referrer_policy,
                    abort,
                    abort_arg,
                    responses,
                })
            }
            2 => Op::Cookie { url: reader.short_text()?, line: reader.short_text()? },
            3 => Op::Advance(reader.i64()?),
            4 => Op::Entries,
            _ => return None,
        };
        ops.push(op);
    }
    Some(ops)
}
