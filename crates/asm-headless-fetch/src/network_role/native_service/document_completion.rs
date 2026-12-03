use std::io;

use rustix::time::{ClockId, clock_gettime};

use crate::network_role::mojo::{field, message, notification, object, wide, word};
use super::protocol;

const ON_COMPLETE: u32 = 757711416;

fn completion(error: i32, time_us: u64, total: u64, encoded: u64, decoded: u64) -> Vec<u8> {
    let mut bytes = notification(ON_COMPLETE, 72);
    field(&mut bytes, 56, 16);
    let status = object(&mut bytes, 64, 88);
    bytes[status + 8..status + 12].copy_from_slice(&error.to_le_bytes());
    let time = object(&mut bytes, status + 24, 16);
    field(&mut bytes, time + 8, time_us);
    for (offset, value) in [(32, total), (40, encoded), (48, decoded), (80, 0)] {
        let wrapper = object(&mut bytes, status + offset, 16);
        field(&mut bytes, wrapper + 8, value);
    }
    bytes
}

pub(in crate::network_role) fn finished(error: i32, total: u64, encoded: u64, decoded: u64) -> Vec<u8> {
    let time = clock_gettime(ClockId::Monotonic);
    completion(error, (time.tv_sec * 1_000_000 + time.tv_nsec / 1_000) as u64, total, encoded, decoded)
}

pub(in crate::network_role) fn failure(bytes: &[u8]) -> io::Result<i32> {
    let error = status(bytes, 0, false)?;
    if error >= 0 { return Err(protocol("expected failed document completion")); }
    Ok(error)
}

pub(crate) struct DocumentCompletion {
    pub(crate) error: i32,
    pub(crate) total: u64,
    pub(crate) encoded: u64,
    pub(crate) decoded: u64,
}

pub(crate) fn decode(bytes: &[u8], decoded: u64, compressed: bool) -> io::Result<DocumentCompletion> {
    if !message(bytes, ON_COMPLETE, 0, 240) { return Err(protocol("expected a document client completion")); }
    let error = word(bytes, 80) as i32;
    let total = wide(bytes, 184);
    let encoded = wide(bytes, 200);
    if error > 0 || (!compressed && encoded != decoded) || (error == 0 && total < encoded)
        || bytes[56..] != completion(error, wide(bytes, 168), total, encoded, decoded)[56..] {
        return Err(protocol("invalid document completion"));
    }
    Ok(DocumentCompletion { error, total, encoded, decoded })
}

pub(in crate::network_role) fn status(bytes: &[u8], decoded: u64, compressed: bool) -> io::Result<i32> {
    Ok(decode(bytes, decoded, compressed)?.error)
}
