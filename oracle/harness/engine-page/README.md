# E1 embedded page boundary

This experiment runs on Linux x86-64 musl with the pinned comparison build.
Use only the trusted local fixtures in this directory. Nothing is installed
in the browser. The executable and loaded shared libraries are build
artifacts, outside the shipping dependency inventory.

From the repository root, after [the Ladybird build](../wpt/README.md),
run the direct Rust control on Threadripper.

```sh
export TMPDIR="$PWD/.work/tmp"
export LADYBIRD_ROOT="$PWD/oracle/harness/wpt/.work/tmp/ladybird-1f8ec02"
agent-admit --memory-max 2G --wait 10m -- cpu-slot run --cpus 3 -- \
    sh oracle/harness/engine-page/probe.sh
```

For the live document experiment, also set `LIBWEB_PROBE_DIR` to the
absolute directory containing Vanadium's experimental `libweb-probe.so`
built against that same checkout.
The [facade and build instructions](https://github.com/laputa-systems/vanadium/tree/9346fb1a5bcb19a4127c4a9bcf888fc783dcd6d5/tools/libweb-probe)
are pinned to Vanadium `9346fb1`. Run the same command. Library paths are
trusted operator inputs and follow symlinks. The loader uses the embedded
search paths because the page launch clears the environment. The script
creates a private disposable Cargo package under TMPDIR, imports only
existing dependencies from this checkout and builds offline. Run one
probe at a time per checkout.

## What is measured

Both modes first check the warm Rust libraries with their pinned compiler.
The positive import is LibWeb's HTML encoding prescan. The negative control
requires three E0603 diagnostics for the page wrapper, page client wrapper
and parser import. Revisit this control on upstream API changes.

The linked driver uses Manganese's Worker, channel check, limit setup and
page filter. It reuses the send, receive, attachment and page-side packet
functions from `crates/manganese/src/packet.rs`. It verifies a denied open
after confinement and before reading a packet. Commit carries the HTML
in a sealed memfd. The worker calls the actual LibWeb prescan on the
received bytes and checks a second input without an encoding declaration.
The parent checks every terminal reply against its request and reads
attachments only after validating their lengths and seals.

The direct control expects `Failed(Unsupported)` on Commit. Success here
means the prescan worked and the negative control matched. It does not
mean the document loaded. The live build initializes an empty engine
before confinement and only opens the supplied bytes after confinement.
A successful live run requires real Loaded serialization, persistent DOM
identity and layout across script turns, a second live serialization,
Stop acknowledgement and a clean worker exit.

## First missing operation at the comparison pin

Ladybird `1f8ec02e2e85d75e49e53f60400306f667f28ce9` exposes
`rust_html_run_prescan_byte_stream_algorithm` from
`Libraries/LibWeb/Rust/src/encoding_detection.rs`. Its C input matches
`AK/Rust/src/slice.rs`. The public function accepts a span of bytes
without a page. The next operation needs a rooted document.

* `Libraries/LibWeb/Bindings/Rust/src/page/page.rs` wraps a lent C++ page.
  In `page/state.rs`, `web_page_state_create` already requires both the
  page and its client. `web_html_window_create` requires an existing window.
* `Libraries/LibWeb/Rust/src/html/parser.rs` exports
  `rust_html_parser_create_with_uncertain_encoding` with an EntryNode.
  `rust_dom_create_document` in `dom/node_objects.rs` needs a live global
  event target and its heap. Neither accepts raw HTML alone.
* `Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs` exports
  `web_html_create_a_classic_script` with an environment settings object,
  a URL and AK strings. The string result helper in `running_scripts.rs`
  cannot distinguish a non-string completion from a throw.
* The upstream C++ construction example in
  `Tests/LibWeb/TestInlineStyle.cpp` creates the agent, a GC-managed
  TestPageClient, Web::Page and a LocalTraversableNavigable. The optional
  facade owns those lifetimes. The Rust control never fabricates a cell
  pointer or calls a mangled C++ function.

## Confined run at the comparison pin

With the allocator-enabled upstream build and Vanadium web-protocol
`f75a160e682b15d15a51d3e9b5b251d8bd3b931f`, the direct control exits 0.
The facade build exits 1 on a **Commit timeout**. The 15-second budget
starts before the worker launches and includes empty engine initialization,
confinement, requests and shutdown. The driver has a 25-second outer
timeout. The existing process group helper terminates the build or run on
interruption. A blocked synchronous tool can delay cleanup.

To inspect the live binary immediately after the facade run, use the
same checkout and admission limits. The trace omits random byte contents.

```sh
agent-admit --memory-max 2G --wait 10m -- cpu-slot run --cpus 3 -- \
    strace -qq -f -s 0 -e signal=none \
    -e trace=seccomp,recvmsg,pread64,fcntl,getrandom,tkill,sendmsg,kill,wait4 \
    -o "$TMPDIR/engine-page.trace" "$TMPDIR/engine-page/target/debug/engine-page"
```

The trace shows the worker installing the TSYNC filter, receiving a
25-byte packet, verifying seals 0x2f and reading 67 bytes. A debug
descriptor check (F_GETFD) gets EPERM. A 256-byte getrandom call then
gets EPERM immediately before two failed SIGABRT attempts. The parent
kills and reaps the worker at the deadline. LibAllocator's
`src/heap/cache.rs` refills a 256-byte random buffer and
`src/heap/os.rs` aborts on this exact denial. This matches the
trace, though the trace does not identify the calling stack.
The filter and resource limits remain unchanged.

No Loaded reply was received. The live evaluation, layout checks and
successful facade shutdown remain unverified in this sandbox. These
scripts use only string completions and well-formed Unicode. No origin
or identity setup, event loop for timers, input, storage, requests,
CDP, compositor or pixel capture is provided. The driver sends only
Commit, Evaluate, Serialize and Stop. The comparison does not establish
the rest of the browser protocol or consumer workload.

The [pinned upstream license](https://github.com/LadybirdBrowser/ladybird/blob/1f8ec02e2e85d75e49e53f60400306f667f28ce9/LICENSE)
is BSD-2-Clause. Keep Ladybird's notices, the facade's license file and
all applicable dependency licenses with any redistributed artifacts.
This directory contains no upstream binary or vendored implementation.
