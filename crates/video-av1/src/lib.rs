//! Bounded dav1d decoding. Rejection discards all frames from the input sequence.
//!
//! ```
//! assert!(video_av1::decode(&[]).is_none());
//! ```
use std::ffi::c_void;
pub use video_frame::Frame;
use video_frame::{Emit, Packet};

unsafe extern "C" {
    unsafe fn mn_av1(variant: u32, packets: *const Packet, count: usize, emit: Emit, user: *mut c_void) -> i32;
}

/// Decode up to eight complete AV1 temporal unit packets and drain delayed frames.
pub fn decode(packets: &[&[u8]]) -> Option<Vec<Frame>> {
    // SAFETY: The pinned av1 bridge synchronously emits borrowed pictures before releasing them.
    unsafe { video_frame::decode(mn_av1, 0, packets) }
}
