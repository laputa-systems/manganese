use std::io;

use rustix::time::{ClockId, clock_gettime};

use crate::network_role::mojo::{field, message, notification, object, wide, word};
use super::protocol;

const ON_COMPLETE: u32 = 757711416;

fn completion(error: i32, time_us: u64) -> Vec<u8> {
    let mut bytes = notification(ON_COMPLETE, 72);
    field(&mut bytes, 56, 16);
    let status = object(&mut bytes, 64, 88);
    bytes[status + 8..status + 12].copy_from_slice(&error.to_le_bytes());
    let time = object(&mut bytes, status + 24, 16);
    field(&mut bytes, time + 8, time_us);
    for offset in [32, 40, 48, 80] { object(&mut bytes, status + offset, 16); }
    bytes
}

pub(in crate::network_role) fn failed(error: i32) -> Vec<u8> {
    let time = clock_gettime(ClockId::Monotonic);
    completion(error, (time.tv_sec * 1_000_000 + time.tv_nsec / 1_000) as u64)
}

pub(in crate::network_role) fn failure(bytes: &[u8]) -> io::Result<i32> {
    if !message(bytes, ON_COMPLETE, 0, 240) { return Err(protocol("expected a document client completion")); }
    let error = word(bytes, 80) as i32;
    if error >= 0 || bytes[56..] != completion(error, wide(bytes, 168))[56..] {
        return Err(protocol("invalid failed document completion"));
    }
    Ok(error)
}
