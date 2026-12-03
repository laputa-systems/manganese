use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};

unsafe extern "C" {
    unsafe fn manganese_v8_create(snapshot: *const c_char) -> *mut c_void;
    unsafe fn manganese_v8_eval(runtime: *mut c_void, source: *const c_char, source_length: usize,
        output: *mut c_char, capacity: usize, length: *mut usize) -> c_int;
    unsafe fn manganese_v8_checkpoint(runtime: *mut c_void) -> c_int;
    unsafe fn manganese_v8_destroy(runtime: *mut c_void);
}

static STARTED: AtomicBool = AtomicBool::new(false);

struct Runtime(NonNull<c_void>);

impl Runtime {
    fn new(snapshot: Option<&CStr>) -> Self {
        assert!(!STARTED.swap(true, Ordering::SeqCst), "V8 can only be initialized once per process");
        // SAFETY: the process-wide guard permits one initialization; the optional C string stays live through the call.
        let runtime = unsafe { manganese_v8_create(snapshot.map_or(std::ptr::null(), CStr::as_ptr)) };
        Self(NonNull::new(runtime).expect("V8 initialization failed"))
    }

    fn eval(&mut self, source: &str) -> Result<String, String> {
        let mut output = [0_u8; 4096];
        let mut length = 0;
        // SAFETY: the live runtime is uniquely borrowed; both buffers and length remain valid for the call.
        let status = unsafe {
            manganese_v8_eval(self.0.as_ptr(), source.as_ptr().cast(), source.len(),
                output.as_mut_ptr().cast(), output.len(), &mut length)
        };
        assert!(status == 0 || status == 1, "V8 bridge failed with status {status}");
        let text = String::from_utf8(output[..length].to_vec()).expect("V8 returned invalid UTF-8");
        if status == 0 { Ok(text) } else { Err(text) }
    }

    fn checkpoint(&mut self) {
        // SAFETY: the runtime is live, uniquely borrowed, and remains on its creating thread.
        assert_eq!(unsafe { manganese_v8_checkpoint(self.0.as_ptr()) }, 0, "microtask checkpoint failed");
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: this owner holds the only live handle and destroys it exactly once.
        unsafe { manganese_v8_destroy(self.0.as_ptr()); }
    }
}

fn main() {
    let snapshot = std::env::var_os("MANGANESE_V8_SNAPSHOT").map(|path| CString::new(path.as_os_str().as_bytes()).expect("snapshot path contains NUL"));
    let mut runtime = Runtime::new(snapshot.as_deref());
    assert_eq!(runtime.eval(""), Ok("undefined".to_owned()));
    assert_eq!(runtime.eval("6 * 7"), Ok("42".to_owned()));
    assert_eq!(runtime.eval("'λ'"), Ok("λ".to_owned()));
    assert_eq!(runtime.eval("throw new Error('bridge exception')"), Err("Error: bridge exception".to_owned()));
    assert_eq!(runtime.eval("globalThis.turn = 0; Promise.resolve().then(() => { turn = 7 }); turn"), Ok("0".to_owned()));
    runtime.checkpoint();
    assert_eq!(runtime.eval("turn"), Ok("7".to_owned()));
    assert!(runtime.eval("function {").unwrap_err().starts_with("SyntaxError:"));
    assert_eq!(runtime.eval("21 + 21"), Ok("42".to_owned()));
    drop(runtime);
    println!("V8 bridge smoke: value, exception, microtask, recovery and teardown passed");
}
