use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use profile_cookies::{BootstrapLimits, CanonicalCookie, ChromeTime, CookieStore, Priority, SameSite, SessionCookies, SourceScheme, SourceType, StoreConfig, StoreError, StoredRow};

struct AllocationObserver;
static RECORD: AtomicBool = AtomicBool::new(false);
static LARGEST: AtomicUsize = AtomicUsize::new(0);

// SAFETY: All allocations and deallocations are forwarded unchanged to System.
unsafe impl GlobalAlloc for AllocationObserver {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if RECORD.load(Ordering::Relaxed) { LARGEST.fetch_max(layout.size(), Ordering::Relaxed); }
        // SAFETY: The layout is passed through unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: The pointer and layout are passed through unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if RECORD.load(Ordering::Relaxed) { LARGEST.fetch_max(new_size, Ordering::Relaxed); }
        // SAFETY: The allocation arguments are passed through unchanged.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: AllocationObserver = AllocationObserver;

#[test]
fn oversized_blob_is_rejected_without_allocating_its_payload() {
    let root = std::env::temp_dir().join(format!("cookie-bootstrap-allocation-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("Cookies");
    let config = StoreConfig::new(SessionCookies::Restore, None);
    let cookie = CanonicalCookie { name: "name".into(), value: String::new(), domain: "example.test".into(), path: "/".into(),
        creation: ChromeTime::from_windows_epoch_micros(13_440_000_000_000_000), expiry: ChromeTime::from_windows_epoch_micros(13_500_000_000_000_000),
        last_access: ChromeTime::NULL, last_update: ChromeTime::NULL, secure: false, http_only: false, same_site: SameSite::Unspecified,
        priority: Priority::Medium, partition_key: None, source_scheme: SourceScheme::NonSecure, source_port: 80, source_type: SourceType::Http };
    let mut row = StoredRow::from_cookie(&cookie, None);
    let payload_size = 16 * 1024 * 1024;
    row.encrypted_value = vec![0x5a; payload_size];
    let mut store = CookieStore::open(&path, config.clone()).unwrap();
    store.insert_row(&row).unwrap();
    store.close().unwrap();
    drop(row);
    LARGEST.store(0, Ordering::Relaxed);
    RECORD.store(true, Ordering::SeqCst);
    let result = CookieStore::open_bounded(&path, config, BootstrapLimits { max_rows: 10, max_bytes: 4096 });
    RECORD.store(false, Ordering::SeqCst);
    assert!(matches!(result, Err(StoreError::BootstrapLimit)));
    assert!(LARGEST.load(Ordering::Relaxed) < payload_size / 2, "the rejected payload was allocated");
    std::fs::remove_dir_all(root).unwrap();
}
