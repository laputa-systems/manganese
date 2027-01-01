//! The cross-build stages the pinned LibGC/Rust/src/os.rs alongside this file.
mod os;

use sha2::{Digest, Sha256};
use std::ffi::{CStr, c_char};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU64, Ordering};

const GIB: usize = 1 << 30;
const HEAP: usize = 32 * GIB;
const LOW_GUARD: usize = 4 * GIB;
const CHUNK: usize = 2 << 20;
const BLOCK: usize = 16 << 10;

unsafe extern "C" {
    fn getpagesize() -> i32;
}

fn page_size() -> usize {
    // SAFETY: These queries take no pointers or handles.
    let (aux, configured, runtime) = unsafe {
        (libc::getauxval(libc::AT_PAGESZ), libc::sysconf(libc::_SC_PAGESIZE), getpagesize())
    };
    let discard = os::discard_granularity();
    eprintln!("ABI AT_PAGESZ={aux} sysconf={configured} getpagesize={runtime} LibGC={discard}");
    assert_eq!(usize::try_from(configured).unwrap(), discard);
    assert_eq!(usize::try_from(runtime).unwrap(), discard);
    assert_eq!(aux as usize, discard);
    assert!(matches!(discard, 4096 | 16384));
    discard
}

fn reserve(size: usize) -> NonNull<u8> {
    // SAFETY: Request new address space without replacing any existing mapping.
    let ptr = unsafe {
        libc::mmap(ptr::null_mut(), size, libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE, -1, 0)
    };
    assert_ne!(ptr, libc::MAP_FAILED, "reserve {size}: {}", std::io::Error::last_os_error());
    NonNull::new(ptr.cast()).unwrap()
}

fn resident(block: NonNull<u8>, page: usize) -> usize {
    let mut pages = [0u8; BLOCK / 4096];
    // SAFETY: The caller owns a whole Block. The array has room for all of its pages at either size.
    assert_eq!(unsafe { libc::mincore(block.as_ptr().cast(), BLOCK, pages.as_mut_ptr()) }, 0);
    pages[..BLOCK / page].iter().filter(|byte| **byte & 1 != 0).count()
}

fn heap(page: usize) {
    let reservation = reserve(2 * HEAP);
    let offset = reservation.addr().get().next_multiple_of(HEAP) - reservation.addr().get();
    // SAFETY: The entire aligned region and guards lie within this double-sized private reservation.
    let base = unsafe { reservation.add(offset) };
    assert_eq!(base.addr().get() % HEAP, 0);
    for start in [LOW_GUARD, HEAP - 2 * CHUNK] {
        // SAFETY: Each range is a disjoint, chunk-aligned part of the reservation outside both guards.
        let chunk = unsafe { base.add(start) };
        unsafe {
            os::commit(chunk, CHUNK);
            os::populate(chunk, CHUNK);
        }
        // SAFETY: These three consecutive blocks are committed, exclusive and wholly inside the chunk.
        let block = unsafe { chunk.add(BLOCK) };
        unsafe { chunk.as_ptr().write_bytes(0x5a, 3 * BLOCK) };
        assert_eq!(resident(block, page), BLOCK / page);
        // SAFETY: No references into the middle block survive either discard or reuse.
        unsafe { os::discard(block, BLOCK) };
        let lazy = resident(block, page);
        unsafe { os::reuse(block, BLOCK) };
        // MADV_FREE permits retention. DONTNEED provides a separate deterministic reclamation witness.
        // SAFETY: The private block consists entirely of page-aligned anonymous memory.
        assert_eq!(unsafe { libc::madvise(block.as_ptr().cast(), BLOCK, libc::MADV_DONTNEED) }, 0);
        assert_eq!(resident(block, page), 0);
        // SAFETY: All three blocks remain mapped and initialized, with no concurrent access.
        let bytes = unsafe { std::slice::from_raw_parts(chunk.as_ptr(), 3 * BLOCK) };
        assert!(bytes[..BLOCK].iter().chain(&bytes[2 * BLOCK..]).all(|&b| b == 0x5a));
        assert!(bytes[BLOCK..2 * BLOCK].iter().all(|&b| b == 0));
        eprintln!("LibGC chunk={start} resident={} after_free={lazy} after_dontneed=0 adjacent=ok", BLOCK / page);
    }
    // SAFETY: No references remain. The range includes both unused ends and both committed chunks.
    assert_eq!(unsafe { libc::munmap(reservation.as_ptr().cast(), 2 * HEAP) }, 0);
    eprintln!("heap={HEAP} alignment_remainder={} block={BLOCK} chunk={CHUNK}", base.addr().get() % HEAP);
}

fn allocator(page: usize) {
    const CAGE: usize = 4 * 1024 * GIB + 32 * GIB;
    let cage = reserve(CAGE);
    assert_eq!(cage.addr().get() % page, 0);
    // SAFETY: The fresh cage reservation is unused.
    assert_eq!(unsafe { libc::munmap(cage.as_ptr().cast(), CAGE) }, 0);
    let table = os::reserve_zeroed(CHUNK).expect("LibGC zeroed reservation");
    // SAFETY: The first page belongs exclusively to this fresh, aligned reservation.
    unsafe { os::commit_reserved_zeroed(table, page) };
    assert_eq!(table.addr().get() % page, 0);
    // SAFETY: This page is zero-initialized and aligned for AtomicU64. Threads only access it atomically.
    let counter = unsafe { AtomicU64::from_ptr(table.as_ptr().cast()) };
    assert_eq!(counter.load(Ordering::Relaxed), 0);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                for _ in 0..8192 {
                    counter.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    assert_eq!(counter.load(Ordering::Relaxed), 16384);
    // SAFETY: Both threads have joined, and nothing uses the reservation after release.
    unsafe { os::release(table, CHUNK) };
    let mut memory = ptr::null_mut();
    // SAFETY: The output is a live local. Both possible alignments are powers of two and multiples of pointer size.
    assert_eq!(unsafe { libc::posix_memalign(&mut memory, page, page + 1) }, 0);
    assert!(!memory.is_null() && memory.addr() % page == 0);
    // SAFETY: The allocation is live and at least page + 1 bytes long.
    unsafe {
        memory.cast::<u8>().write_bytes(0xa5, page + 1);
        libc::free(memory);
    }
    eprintln!("cage_with_guard={CAGE} allocation_alignment={page} atomic_u64=16384 threads=2");
}

// The Linux static PIE entry point is called by Crabc with the process argument vector.
#[unsafe(export_name = "main")]
unsafe extern "C" fn probe(argc: i32, argv: *const *const c_char) -> i32 {
    // SAFETY: The C runtime supplies argc valid strings and a null terminator.
    let init = argc == 2 && unsafe {
        libc::getpid() == 1 && CStr::from_ptr(*argv) == c"/init" && CStr::from_ptr(*argv.add(1)) == c"geometry-16k"
    };
    assert!(init || argc == 1);
    run(init)
}

fn run(init: bool) -> i32 {
    let page = page_size();
    assert_eq!(page, if init { 16384 } else { 4096 });
    heap(page);
    allocator(page);
    let file = if init { "/init" } else { "/tmp/check" };
    let digest = Sha256::digest(std::fs::read(file).unwrap());
    eprintln!("MANGANESE_GEOMETRY pagesize={page} sha256={digest:x}");
    if init {
        // SAFETY: Only the isolated, diskless Aurora VM invokes /init as PID 1 with this argument.
        unsafe { libc::reboot(libc::RB_POWER_OFF) };
        return 1;
    }
    0
}
