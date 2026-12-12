//! Bounded FFmpeg H.264 decoding. Rejection discards all frames from the input sequence.
//!
//! ```
//! assert!(video_h264::decode(&[]).is_none());
//! ```
use std::ffi::c_void;
pub use video_frame::Frame;
use video_frame::{Emit, Packet};

unsafe extern "C" {
    unsafe fn mn_h264(variant: u32, packets: *const Packet, count: usize, emit: Emit, user: *mut c_void) -> i32;
}

/// Decode up to eight complete Annex B access unit packets and drain delayed frames.
pub fn decode(packets: &[&[u8]]) -> Option<Vec<Frame>> {
    // SAFETY: The pinned h264 bridge synchronously emits borrowed pictures before releasing them.
    unsafe { video_frame::decode(mn_h264, 0, packets) }
}
