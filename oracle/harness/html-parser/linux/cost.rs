//! Diagnostic cost of one complete parse into Vanadium's live tree representation.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::hint::black_box;

use rustix::time::{ClockId, clock_gettime};

use super::{Context, Tree, direct, dump, html5ever, lady, project, vanadium};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Requests {
    calls: usize,
    bytes: usize,
}

thread_local! {
    static METER: Cell<Option<Requests>> = const { Cell::new(None) };
}

fn request(size: usize) {
    METER.with(|meter| {
        if let Some(mut totals) = meter.get() {
            totals.calls = totals.calls.wrapping_add(1);
            totals.bytes = totals.bytes.wrapping_add(size);
            meter.set(Some(totals));
        }
    });
}

struct Counted;

#[global_allocator]
static ALLOCATOR: Counted = Counted;

// SAFETY: The counters use constant-initialized, non-dropping TLS and cannot
// allocate. The system allocator receives each original pointer and layout.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        request(layout.size());
        // SAFETY: Forward the caller's nonzero layout unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        request(layout.size());
        // SAFETY: Forward the same layout and keep the zeroing guarantee.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        request(size);
        // SAFETY: The pointer came from System. Its original layout and the caller's new size are unchanged.
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: Return the allocation to System with the original pointer and layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[derive(Clone, Copy, Debug)]
enum Parser { Vanadium, Ladybird, Html5ever, Direct }

use Parser::*;
const PARSERS: [Parser; 4] = [Vanadium, Ladybird, Html5ever, Direct];

fn parse<'a>(kind: Parser, cx: &'a Context, source: &str) -> Option<Tree<'a>> {
    match kind {
        Vanadium => vanadium(cx, source).ok(),
        Ladybird => project(cx, &lady::parse(source)).ok(),
        Html5ever => project(cx, &html5ever(source)).ok(),
        Direct => direct::parse(cx, source).ok(),
    }
}

fn common_tree(cx: &Context, source: &str) -> Option<usize> {
    let tree = parse(Vanadium, cx, source)?;
    let expected = dump(&tree);
    for kind in PARSERS.into_iter().skip(1) {
        let actual = parse(kind, cx, source)?;
        if dump(&actual) != expected || tree.count() != actual.count() { return None; }
    }
    Some(tree.count())
}

fn cpu_ns() -> i64 {
    let t = clock_gettime(ClockId::ThreadCPUTime);
    t.tv_sec * 1_000_000_000 + i64::from(t.tv_nsec)
}

fn batch(kind: Parser, sources: &[String], nodes: usize, count: bool) -> (i64, Option<Requests>) {
    // Vanadium permits one Context over a thread's lifetime. Time only
    // the parse in a fresh heap, after thread and context creation.
    std::thread::scope(|scope| scope.spawn(|| sample(kind, sources, nodes, count)).join().unwrap())
}

fn sample(kind: Parser, sources: &[String], nodes: usize, count: bool) -> (i64, Option<Requests>) {
    let cx = Context::new(64 << 20, false).unwrap();
    METER.set(count.then(Requests::default));
    let start = cpu_ns();
    let mut seen = 0;
    for source in sources {
        let tree = parse(kind, &cx, black_box(source)).unwrap();
        seen += black_box(tree.count());
    }
    let elapsed = cpu_ns() - start;
    let requests = METER.replace(None);
    assert_eq!(seen, nodes);
    (elapsed, requests)
}

fn allocations(label: &str, sources: &[String], nodes: usize) {
    let bytes: usize = sources.iter().map(String::len).sum();
    println!("workload={label} docs={} bytes={bytes} nodes={nodes}", sources.len());
    for kind in PARSERS {
        let (_, Some(first)) = batch(kind, sources, nodes, true) else { unreachable!() };
        let (_, second) = batch(kind, sources, nodes, true);
        assert_eq!(second, Some(first), "{kind:?} {label}");
        println!("{kind:?} allocations={} requested_bytes={}", first.calls, first.bytes);
    }
}

fn measure(label: &str, sources: &[String], nodes: usize) {
    allocations(label, sources, nodes);
    const PAIRS: usize = 3 * PARSERS.len();
    let mut times = [[0; PAIRS]; PARSERS.len()];
    for round in 0..PAIRS {
        for offset in 0..PARSERS.len() {
            let index = (round + offset) % PARSERS.len();
            let mut ns = 0;
            for _ in 0..8 {
                ns += batch(PARSERS[index], sources, nodes, false).0;
            }
            times[index][round] = ns;
        }
    }
    for (index, kind) in PARSERS.iter().enumerate() {
        let mut ratios: Vec<_> = times[index].iter().zip(times[0]).map(|(&t, base)| t as f64 / base as f64).collect();
        ratios.sort_by(f64::total_cmp);
        let median = (ratios[PAIRS / 2 - 1] + ratios[PAIRS / 2]) / 2.;
        println!("{kind:?} paired_min={:.3} median={median:.3} max={:.3} cpu_ns_for_8={:?}",
            ratios[0], ratios[PAIRS - 1], times[index]);
    }
}

#[test]
#[ignore = "run separately on one CPU with the release profile"]
fn allocation_and_cpu() {
    workloads(measure);
}

#[test]
#[ignore = "report allocation requests separately in the release profile"]
fn allocations_only() {
    workloads(allocations);
}

fn workloads(visit: fn(&str, &[String], usize)) {
    let cx = Context::new(64 << 20, false).unwrap();
    let fixtures: BTreeMap<String, String> = serde_json::from_str(include_str!("../fixtures.json")).unwrap();
    assert_eq!(fixtures.len(), 58);
    let mut pages = vec![];
    let mut nodes = 0;
    for (name, html) in fixtures {
        let source = format!("<!doctype html>{html}\n");
        if let Some(count) = common_tree(&cx, &source) {
            pages.push(source);
            nodes += count;
        } else {
            println!("excluded={name}");
        }
    }
    assert!(!pages.is_empty());
    visit("common", &pages, nodes);
    for count in [128, 512] {
        let row = "<div class=row data-id='3'><b>Tea</b><span>Cake &amp; tea</span></div>";
        let source = format!("<!doctype html><body>{}", row.repeat(count));
        let nodes = common_tree(&cx, &source).expect("diverging row tree");
        visit(&format!("rows-{count}"), &[source], nodes);
    }
}
