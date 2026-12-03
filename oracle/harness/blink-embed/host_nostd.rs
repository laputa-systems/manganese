#![no_std]

unsafe extern "C" {
    fn manganese_blink_document(icu_fd: i32, snapshot_fd: i32, output: *mut u8, capacity: usize) -> i32;
    fn open(path: *const u8, flags: i32, ...) -> i32;
    fn close(fd: i32) -> i32;
    fn write(fd: i32, buffer: *const u8, length: usize) -> isize;
}

/// Runs the one-shot Blink document witness.
///
/// # Safety
/// The C runtime supplies `argc` readable argument pointers to live NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    if argc != 3 || argv.is_null() { return 1; }
    // SAFETY: The process entry point supplies argc valid argument pointers.
    let icu_fd = unsafe { open(*argv.add(1), 0) };
    if icu_fd < 0 { return 1; }
    // SAFETY: The second argument is also a process-provided NUL-terminated path.
    let snapshot_fd = unsafe { open(*argv.add(2), 0) };
    if snapshot_fd < 0 {
        // SAFETY: This descriptor is still owned by the host.
        unsafe { close(icu_fd) };
        return 1;
    }
    let mut bytes = [0; 256];
    // SAFETY: The bridge writes at most the provided capacity and runs once on the main thread.
    let result = unsafe { manganese_blink_document(icu_fd, snapshot_fd, bytes.as_mut_ptr(), bytes.len()) };
    if result <= 0 || result > 256 { return 1; }
    // SAFETY: The return value was checked against the initialized buffer length.
    let written = unsafe { write(1, bytes.as_ptr(), result as usize) };
    if written != result as isize { return 1; }
    0
}
