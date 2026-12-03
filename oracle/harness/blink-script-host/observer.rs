use core::ffi::{c_int, c_void};

unsafe extern "C" {
    unsafe fn memcmp(left: *const c_void, right: *const c_void, length: usize) -> c_int;
}

/// Stores two bounded, synchronous observations from the Blink frame.
pub struct Capture {
    immediate: [u8; 256],
    immediate_len: usize,
    observer: [u8; 256],
    observer_len: usize,
    seen: u8,
}

impl Capture {
    /// Creates an empty capture for one probe invocation.
    pub fn new() -> Self {
        Self { immediate: [0; 256], immediate_len: 0, observer: [0; 256], observer_len: 0, seen: 0 }
    }

    /// Returns the opaque pointer passed back to the synchronous observer.
    pub fn as_context(&mut self) -> *mut c_void { (self as *mut Self).cast() }

    /// Checks the script result and MutationObserver payload.
    pub fn valid(&self) -> bool {
        let immediate = "JS mutation λ".as_bytes();
        let observer = "[\"JS mutation λ\"]".as_bytes();
        if self.seen != 3 || self.immediate_len != immediate.len() || self.observer_len != observer.len() { return false; }
        // SAFETY: both pointers address initialized arrays of the verified length.
        let immediate_matches = unsafe { memcmp(self.immediate.as_ptr().cast(), immediate.as_ptr().cast(), immediate.len()) == 0 };
        // SAFETY: both pointers address initialized arrays of the verified length.
        let observer_matches = unsafe { memcmp(self.observer.as_ptr().cast(), observer.as_ptr().cast(), observer.len()) == 0 };
        immediate_matches && observer_matches
    }
}

/// Copies one synchronous observation from the Blink bridge.
///
/// # Safety
/// `state` must point to an exclusively borrowed live `Capture`. `data` must point to
/// `length` readable bytes outside that capture for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn manganese_blink_host_observe(
    state: *mut c_void, kind: u32, data: *const u8, length: usize,
) -> c_int {
    if state.is_null() || data.is_null() || length > 256 { return 1; }
    // SAFETY: the owner passes its exclusive live Capture to this synchronous callback.
    let capture = unsafe { &mut *state.cast::<Capture>() };
    let (destination, stored_length, flag) = match kind {
        1 => (capture.immediate.as_mut_ptr(), &mut capture.immediate_len, 1),
        2 => (capture.observer.as_mut_ptr(), &mut capture.observer_len, 2),
        _ => return 1,
    };
    if capture.seen & flag != 0 { return 1; }
    // SAFETY: the bridge supplies `length` readable bytes, and the selected array holds at least 256 bytes.
    unsafe { core::ptr::copy_nonoverlapping(data, destination, length); }
    *stored_length = length;
    capture.seen |= flag;
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_each_bounded_observation_once() {
        let mut capture = Capture::new();
        let state = capture.as_context();
        let immediate = "JS mutation λ".as_bytes();
        let observer = "[\"JS mutation λ\"]".as_bytes();
        // SAFETY: both byte slices and the exclusively borrowed capture outlive the synchronous calls.
        assert_eq!(unsafe { manganese_blink_host_observe(state, 1, immediate.as_ptr(), immediate.len()) }, 0);
        // SAFETY: both byte slices and the exclusively borrowed capture outlive the synchronous calls.
        assert_eq!(unsafe { manganese_blink_host_observe(state, 2, observer.as_ptr(), observer.len()) }, 0);
        assert!(capture.valid());
        // SAFETY: the capture and the byte slice are live for this synchronous call.
        assert_eq!(unsafe { manganese_blink_host_observe(state, 1, immediate.as_ptr(), immediate.len()) }, 1);
        // SAFETY: the capture and the byte slice are live for this synchronous call.
        assert_eq!(unsafe { manganese_blink_host_observe(state, 3, immediate.as_ptr(), immediate.len()) }, 1);
        // SAFETY: the callback rejects the oversized length before dereferencing the byte pointer.
        assert_eq!(unsafe { manganese_blink_host_observe(state, 1, immediate.as_ptr(), 257) }, 1);
    }
}
