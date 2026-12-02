use std::sync::atomic::{AtomicU32, Ordering};

pub(super) struct Reply {
    pub route: u64,
    pub sequence: u64,
    pub payload: Vec<u8>,
}

pub(super) fn word(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

pub(super) fn wide(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
}

pub(super) fn message(data: &[u8], method: u32, flags: u32, length: usize) -> bool {
    data.len() == length && word(data, 0) == 56 && word(data, 4) == 3 && word(data, 8) == 0
        && word(data, 12) == method && word(data, 16) == flags && wide(data, 32) == 24 && wide(data, 40) == 0
}

pub(super) fn binds(bytes: &[u8], method: u32, interface: &[u8]) -> bool {
    message(bytes, method, 0, (104 + interface.len()).next_multiple_of(8))
        && wide(bytes, 56) == 16 && wide(bytes, 64) == 8 && wide(bytes, 72) == 24 && wide(bytes, 80) == 16
        && wide(bytes, 88) == 0 && word(bytes, 96) as usize == 8 + interface.len()
        && word(bytes, 100) as usize == interface.len() && &bytes[104..104 + interface.len()] == interface
}

impl Reply {
    pub(super) fn new(route: u64, sequence: u64, request: &[u8], size: usize) -> Self {
        let mut reply = Self::notification(route, sequence, word(request, 12), size);
        reply.payload[16..20].copy_from_slice(&2u32.to_le_bytes());
        reply.payload[24..32].copy_from_slice(&request[24..32]);
        reply
    }

    pub(super) fn notification(route: u64, sequence: u64, method: u32, size: usize) -> Self {
        Self { route, sequence, payload: notification(method, size) }
    }
}

pub(super) fn notification(method: u32, size: usize) -> Vec<u8> {
    static TRACE_NONCE: AtomicU32 = AtomicU32::new(1);
    let mut payload = vec![0; size];
    payload[..4].copy_from_slice(&56u32.to_le_bytes());
    payload[4..8].copy_from_slice(&3u32.to_le_bytes());
    payload[12..16].copy_from_slice(&method.to_le_bytes());
    payload[20..24].copy_from_slice(&TRACE_NONCE.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    payload[32..40].copy_from_slice(&24u64.to_le_bytes());
    payload
}

pub(super) fn field(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

pub(super) fn object(bytes: &mut Vec<u8>, pointer: usize, size: usize) -> usize {
    let start = bytes.len();
    field(bytes, pointer, (start - pointer) as u64);
    bytes.resize(start + size, 0);
    field(bytes, start, size as u64);
    start
}

pub(super) fn array(bytes: &mut Vec<u8>, pointer: usize, count: usize, width: usize) -> usize {
    let size = 8 + count * width;
    let start = object(bytes, pointer, size.next_multiple_of(8));
    field(bytes, start, size as u64 | ((count as u64) << 32));
    start + 8
}

pub(super) fn string(bytes: &mut Vec<u8>, pointer: usize, value: &[u8]) {
    let start = array(bytes, pointer, value.len(), 1);
    bytes[start..start + value.len()].copy_from_slice(value);
}
