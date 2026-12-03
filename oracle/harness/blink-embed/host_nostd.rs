#![no_std]

unsafe extern "C" {
    fn manganese_blink_document(output: *mut u8, capacity: usize) -> i32;
    fn write(fd: i32, buffer: *const u8, length: usize) -> isize;
}

#[unsafe(no_mangle)]
pub extern "C" fn main() -> i32 {
    let mut bytes = [0; 256];
    // SAFETY: The bridge writes at most the provided capacity and runs once on the main thread.
    let result = unsafe { manganese_blink_document(bytes.as_mut_ptr(), bytes.len()) };
    if result <= 0 || result > 256 { return 1; }
    // SAFETY: The return value was checked against the initialized buffer length.
    let written = unsafe { write(1, bytes.as_ptr(), result as usize) };
    if written != result as isize { return 1; }
    0
}
