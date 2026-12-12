//! Bounded libvpx decoding. Rejection discards all frames from the input sequence.
//!
//! ```
//! assert!(video_vpx::decode(video_vpx::Codec::Vp9, &[]).is_none());
//! ```
use std::ffi::c_void;
pub use video_frame::Frame;
use video_frame::{Emit, Packet};

unsafe extern "C" {
    unsafe fn mn_vpx(variant: u32, packets: *const Packet, count: usize, emit: Emit, user: *mut c_void) -> i32;
}

#[derive(Clone, Copy)]
pub enum Codec {
    Vp8,
    Vp9,
}

/// Decode up to eight complete VP8 or VP9 packets and drain delayed frames.
pub fn decode(codec: Codec, packets: &[&[u8]]) -> Option<Vec<Frame>> {
    let variant = match codec { Codec::Vp8 => 8, Codec::Vp9 => 9 };
    // SAFETY: The pinned vpx bridge synchronously emits borrowed pictures before releasing them.
    unsafe { video_frame::decode(mn_vpx, variant, packets) }
}
