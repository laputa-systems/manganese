mod canonical;

use std::io::Read;
use std::io::Write;

struct Request {
    host: Vec<u8>,
    alpn: Vec<Vec<u8>>,
}

struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, size: usize) -> Option<&'a [u8]> {
        if self.data.len() < size {
            return None;
        }
        let (head, tail) = self.data.split_at(size);
        self.data = tail;
        Some(head)
    }

    fn uint(&mut self, width: usize) -> Option<u64> {
        Some(self.bytes(width)?.iter().fold(0u64, |value, byte| (value << 8) | u64::from(*byte)))
    }

    fn prefixed(&mut self, width: usize) -> Option<&'a [u8]> {
        let size = usize::try_from(self.uint(width)?).ok()?;
        self.bytes(size)
    }
}

fn parse_request(input: &[u8]) -> Option<Request> {
    let mut reader = Reader { data: input };
    if reader.uint(1) != Some(1) {
        return None;
    }
    let host = reader.prefixed(2)?.to_vec();
    if !(1..=253).contains(&host.len()) {
        return None;
    }
    let count = reader.uint(1)?;
    if count > 8 {
        return None;
    }
    let mut alpn = Vec::new();
    for _ in 0..count {
        let proto = reader.prefixed(1)?.to_vec();
        if !(1..=32).contains(&proto.len()) {
            return None;
        }
        alpn.push(proto);
    }
    if !reader.data.is_empty() {
        return None;
    }
    Some(Request { host, alpn })
}

fn client_hello(request: &Request) -> Option<Vec<u8>> {
    // SSL_set_tlsext_host_name takes a C string, so the host ends at its first NUL.
    let host = request.host.split(|byte| *byte == 0).next().unwrap_or_default();
    if host.is_empty() {
        return None;
    }
    let message = tls_client::frozen_client_hello(host, &request.alpn).ok()?;
    canonical::canonicalize(&message)
}

fn main() {
    let mut magic = [0u8; 4];
    if std::io::stdin().read_exact(&mut magic).is_err() || &magic != b"MGB1" {
        return;
    }
    let mut output = std::io::stdout().lock();
    if output.write_all(b"MGB1").is_err() || output.flush().is_err() {
        return;
    }
    let mut input = std::io::stdin().lock();
    loop {
        let mut header = [0u8; 4];
        match input.read_exact(&mut header) {
            Ok(()) => {}
            Err(_) => return,
        }
        let size = u32::from_be_bytes(header) as usize;
        if size > (1 << 20) {
            return;
        }
        let mut request = vec![0u8; size];
        if input.read_exact(&mut request).is_err() {
            return;
        }
        let response = match parse_request(&request).and_then(|record| client_hello(&record)) {
            Some(value) => value,
            None => b"invalid record".to_vec(),
        };
        if output.write_all(&(response.len() as u32).to_be_bytes()).is_err()
            || output.write_all(&response).is_err()
            || output.flush().is_err()
        {
            return;
        }
    }
}
