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
The [facade and build instructions](https://github.com/laputa-systems/vanadium/tree/406df7b02e3668b721797e191c7c78e04a46731e/tools/libweb-probe)
are pinned to Vanadium `406df7b`. Run the same command. Library paths are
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

## Results with the normal page limit

The direct Rust control returned Failed(Unsupported) and acknowledged
Stop. The live facade did not send Loaded in either ordinary build.
The worker installed the TSYNC filter before reading a 25-byte packet,
checking the attachment seals (0x2f) and reading 67 bytes.

* With Ladybird's allocator, the first trace showed a rejected 256-byte
  getrandom followed by failed attempts to signal SIGABRT. This matches
  the refill in LibAllocator's `src/heap/cache.rs` and the abort in
  `src/heap/os.rs`. The trace does not identify the call site. The
  parent timed out and reaped the page.
* With the system allocator, an anonymous 8 KiB mapping failed with
  ENOMEM during Commit and the worker exited on SIGILL. An earlier
  build failed on a 4 KiB allocation. At the earlier stop, the page
  reported 4380308540 KiB VmSize, 66112 KiB VmRSS and 7292 KiB RssAnon.
  The ceiling is 384 MiB of virtual address space. It also applies to
  new allocations after initialization has already exceeded it.

At this pin, `Libraries/LibGC/PrimitiveStorage.h` and
`PrimitiveStorage.cpp` reserve a 4 TiB range by default. Even the
smallest supported 16 GiB range has 32 GiB of guards. These reservations
consume address space. The resident memory observations are much smaller.

## Separate charge limit experiment

Use a separate clean build directory. The system allocator build targets
LibWeb, fonts and the two upstream compositor archives. Use the same
Vanadium checkout as above. Keep the generated probe libraries and their
absolute paths alive for the duration of the tests.

```sh
export TMPDIR="$PWD/.work/tmp"
export LADYBIRD_ROOT="$TMPDIR/ladybird-system-1f8ec02"
agent-admit --memory-max 9G --wait 30m -- cpu-slot run --cpus 6 -- \
    sh oracle/harness/wpt/linux/ladybird.sh --system-allocator
export VANADIUM="$(cd ../vanadium && pwd -P)"
(
    cd "$VANADIUM"
    export TMPDIR="$PWD/.work/tmp/system"
    mkdir -p "$TMPDIR"
    agent-admit --memory-max 2G --wait 30m -- cpu-slot run --cpus 2 -- \
        tools/libweb-probe/build.sh "$LADYBIRD_ROOT"
)
export LIBWEB_PROBE_DIR="$VANADIUM/.work/tmp/system/libweb-probe"
agent-admit --memory-max 1G --wait 30m -- cpu-slot run --cpus 2 -- \
    sh oracle/harness/engine-page/probe.sh --build-charged
agent-admit --memory-max 384M --pids-max 32 --wait 30m -- cpu-slot run --cpus 1 -- \
    timeout -k 2 25 "$TMPDIR/engine-page/charged/debug/engine-page"
```

The parent and worker both check the agent-admit leaf and require
`memory.max` at most 384 MiB and `memory.swap.max` zero. A 512 MiB
trial failed before launch. The worker sets its virtual ceiling to
the measured startup size plus 384 MiB, subject to inherited limits.
It keeps the page filter, no-new-privileges, thread synchronization,
file limits and non-dumpable state. This test changes the resource
contract. It does not qualify a production memory policy. The group
peak includes the driver and any tracing and excludes shared pages
already charged elsewhere. It is unsuitable for comparing tab costs.

The empty page resolves built-in styles, fonts, document bindings and
the initial interaction counter before receiving HTML. Initializing
the random generator alone still led to a denied process ID check and
a new entropy request on first input. A later reseed, a new interface
or a different font can still require host services. The dynamic musl
write path requested pwritev2, which the page filter denied. The shared
transport now writes to its newly created memfd with pwrite64.

Two runs returned Loaded with 108 bytes, preserved JavaScript identity
and measured a 47 px paragraph. The next serialization contained
`λ🪶`. The same page received move, press and release messages for a
miss at (120,40) and a hit at (50,40). Both clicks were trusted.
The final evaluation returned `true:false:120:40|true:true:50:40|clicked`.
Stop was acknowledged and the worker exited successfully. The untraced
group peak at the last reply was 21270528 bytes in one run.

## Upstream compositor control

Build the facade with the extra argument `--pixels`. Repeat the host
build with `--build-pixels` in place of `--build-charged` and run the
same charged binary. The most recent build replaces that test binary.
Two upstream software frames matched the expected RGBA samples outside
the page filter. Inside the worker, the click checks passed but Render
attempted a thread clone, received EPERM and timed out. To trace these
calls, insert the following arguments before the binary in the final
command. A 15-second internal deadline covers setup through teardown.

```sh
strace -qq -f -s 0 -e signal=none \
    -e trace=seccomp,recvmsg,sendmsg,open,openat,getrandom,memfd_create,clone,clone3,socketpair,tkill \
    -o "$TMPDIR/engine-page.trace"
```

## Local recording, playback and HTTP replies

Use the system allocator build above. Use Vanadium
[`d71cce3`](https://github.com/laputa-systems/vanadium/tree/d71cce346c8ed527b9a98be01bd05540ce745509/tools/libweb-probe)
for these commands. Keep all paths free of spaces. GNU patch and bubblewrap
with writable overlays are required. The build uses a temporary copy of
the touched files. It leaves the upstream source and build untouched.
All library paths are local to this test.

```sh
export PROBE="$VANADIUM/tools/libweb-probe"
export STAGE="$VANADIUM/.work/tmp/host-page"
mkdir -p "$STAGE"
TMPDIR="$STAGE" agent-admit --memory-max 9G --wait 30m -- cpu-slot run --cpus 4 -- \
    sh oracle/harness/engine-page/replay.sh
TMPDIR="$STAGE" agent-admit --memory-max 2G --wait 30m -- cpu-slot run --cpus 2 -- sh -ec '
    ulimit -c 0
    "$PROBE/build.sh" "$LADYBIRD_ROOT" --local-page
    cd "$TMPDIR/libweb-probe"
    ulimit -t 10
    timeout 15s unshare -Urn ./smoke
    timeout 15s unshare -Urn ./requests
    timeout 15s unshare -Urn ./navigation
    timeout 15s unshare -Urn ./scroll
    timeout 15s unshare -Urn ./pixels
    timeout 15s unshare -Urn ./pixels --text
'
export LIBWEB_PROBE_DIR="$STAGE/libweb-probe"
export LIBWEB_VARIANT="$STAGE/libweb-variant"
agent-admit --memory-max 1G --wait 30m -- cpu-slot run --cpus 2 -- \
    sh oracle/harness/engine-page/probe.sh --build-local-page
agent-admit --memory-max 384M --pids-max 32 --wait 30m -- cpu-slot run --cpus 1 -- \
    timeout -k 2 25 "$TMPDIR/engine-page/charged/debug/engine-page"
```

[record.patch](record.patch) takes LibWeb's existing synchronous test
branch for viewport records only. The earlier variant made the first
recording before confinement, then waited on the paint thread for
subsequent records. In one traced run 163671 futex calls failed.
Synchronous recording removed that repeated wait. A trace with both
features recorded one denied futex wake after confinement. The page
acknowledged Stop and exited. Startup can still create threads.

Vanadium supplies a local replay entry point inside LibWeb. It borrows
the recording under the read scope and uses the same font handles to
paint on a CPU surface. Unsupported images, video, canvas and composited
contexts stop replay. The page adapter composites premultiplied RGBA over
white. It checks 800 by 600 sealed frames with two solid colors, a half
transparent red sample (255, 127, 127, 255), 163 solid white pixels
inside the text box with SerenitySans and none after text removal.
Fontconfig still warned that it could not load a default configuration.

[cookie-site.patch](cookie-site.patch) only creates an opaque site in
the fallback branch. The original path needed 16 bytes of OS entropy
before overwriting the site with the document's value. Vanadium uses
the unique in-process FetchId to identify a local chain and drains
Core events and HTML tasks directly. This avoids polling the OS event
pipe. Draining Core without HTML left the request at ready state 1.

One live document at a fixed test origin received the trusted click
then issued a real XHR. The driver accepted only `/next`, checked the
serial and liveness, and returned a sealed UTF-8 response. The DOM
held the previous text until delivery. The handler and microtask
produced `200:live π:4:200`. Abort, network error, an empty queue,
all five frames and Stop passed in the same run.

For the smaller request-only test, use `replay.sh --requests` in a
separate stage, `build.sh "$LADYBIRD_ROOT" --requests` and
`probe.sh --build-requests`. Unset `LIBWEB_VARIANT` to reproduce the
first entropy refusal against stock LibWeb. Use the normal charged
limit for either trial.

## Browser journey

After the combined build above, run in the Manganese checkout with
`TMPDIR=$PWD/.work/tmp`. Use only these trusted local pages. [host.sh](host.sh)
builds the static debug browser in a separate target directory with
[one change to process launch](launch.patch) mounted for the build.
The browser execs the absolute path of the dynamic page worker for
`--page` and still uses its own executable for the network worker.
Keep the worker and libraries in place for the entire run. Rebuild
the browser after moving the checkout.

```sh
agent-admit --memory-max 4G --wait 30m -- cpu-slot run --cpus 4 -- \
    sh oracle/harness/engine-page/host.sh
browser="$TMPDIR/engine-page/browser/x86_64-unknown-linux-musl/debug/manganese"
agent-admit --memory-max 384M --pids-max 64 --wait 30m -- cpu-slot run --cpus 2 -- \
    timeout -k 3 45 unshare -Urn python3 -B oracle/harness/engine-page/journey.py --browser "$browser"
```

Repeat with `--case ascii` and with the control release from `make native-release`
as `--browser`. [journey.py](journey.py) creates a fresh profile and serves
two responses in a private network namespace. It checks the page URL,
title and navigator identity against the navigation and XHR headers.
It reads a pending state before releasing the response and checks
the DOM after the handler and microtask, two different 800 by 600
PNGs and a clean browser exit. Both engines passed with `available p`.
The embedded engine also passed with `available π`. The control
returned the expected text but rejected the last screenshot.

With `--case cancel`, the test replaces the document while the server holds
the XHR. It checks the canceled request ID, the replacement load event,
the absence of previous script state and rejection of a late HttpOnly
cookie. The normal journey requires the browser to store that cookie.
Both browsers passed. Use `--case pages` to run the same 19
[local cases](../wpt/local.json) twice with a fresh browser each time.
The combined trial matched all 19. The release control matched 17.
The trial needed the built-in SVG sheet at startup. Without it the
first select control requested entropy after confinement.

Use `--case profile` to check two tabs on one origin, a reload and
a separate port. A script in the initial markup reads the stored value
and visible cookies. The checks cover empty strings, missing entries,
key order, unpaired UTF-16 surrogates and clearing the store. The
browser must also protect an HttpOnly cookie from reads and writes.
The port change keeps cookies for the host and selects separate local
storage. A fresh data document must throw SecurityError on localStorage
access. This check does not cover storage events or sessionStorage.
Use `--case properties` for named reads, missing keys and enumeration
in the same order as `key(i)`. The keys include a lone surrogate.
The test also attempts to overwrite the HttpOnly cookie with a lone
surrogate. The adapter converts unpaired code units to U+FFFD at the
[UTF-8 boundary](https://encoding.spec.whatwg.org/#utf-8-encode) for
[document.cookie](https://html.spec.whatwg.org/multipage/dom.html#dom-document-cookie).
Local storage keeps the original UTF-16. The script control rejects
this cookie case. Denial of a named read or enumeration propagates
to JavaScript in the standalone navigation test.

Use `--case origin` for `location.origin` on both data and about:blank.
That getter tried to create an opaque origin just to serialize it.
It now returns the literal `null` for data and about URLs after the
existing access check. The release control lacks this getter.

[services.patch](services.patch) sends document cookies and localStorage
through a synchronous callback after the native document checks. The
page sends nested protocol requests with the active command ID and an
independent sequence for each service. The browser owns the origin,
authorization, quotas, attached bytes and saved values. The test variant
uses the same packet validation for the requests and replies. Without
an installed callback the upstream bindings keep their normal behavior.

Direct fixtures require an explicit UTF-8 label. The request adapter
also accepts unlabeled UTF-8 for browser navigation. Both reject
malformed bytes. The combined build handles the initial blank document,
a fresh opaque `data:text/html,` document, credential-free HTTP
URLs on 127.0.0.1 and one same-origin XHR at a time. The XHR routes are `/next` without a query and `/stock` with
a query beginning with `item=` of up to 64 bytes.

During document load the page can also ask for a linked stylesheet or
classic script. The loader accepts a same-origin path without a query.
[services.rs](services.rs) requires the matching command, serial and
path on the sealed reply. CSS loading used to start a thread after
confinement. [queue.patch](queue.patch) computes the result on the
caller and queues the completion on the normal event loop. Long tasks can
now block input. The trial has no general timer or scheduling guarantee.

The result reader accepts primitives and plain objects of primitive
data properties. It rejects accessors and proxies.
The worker reports allocated cell bytes including local runs and total
heap block bytes. It uses LibWeb node IDs to preserve live keys.
Tree or text edits invalidate the observation, so DevTools needs a new
baseline. There is no lossless stream of edits yet.

## Shadowdriver check

Set `SHADOWDRIVER_SOURCE` to the absolute path of a checkout with
the pinned revision. Build the test separately to keep the compiler
outside the charged browser group. The test source and assertions are
the same as the release run.

```sh
driver=oracle/harness/native-shadowdriver/linux/run.sh
test_bin=$(agent-admit --memory-max 3G --wait 30m -- cpu-slot run --cpus 3 -- sh "$driver" --build-only)
agent-admit --memory-max 384M --pids-max 128 --wait 30m -- cpu-slot run --cpus 2 -- \
    sh "$driver" --engine-page "$test_bin"
# For the debug control, build make native in this checkout first.
agent-admit --memory-max 384M --pids-max 128 --wait 30m -- cpu-slot run --cpus 2 -- \
    sh "$driver" --control-page "$test_bin"
```

The first run reported `complete` inside the parser script. Setting
the loading state before parsing gave the expected sequence of events.
[viewport.rs](viewport.rs) now provides sizing, reveal, scrolling,
a single element box, wheel dispatch and full-document capture. The
viewport reserves a 15 pixel gutter on each overflowing axis with a
simple proportional thumb. The test covers integer movement and one
block box. It leaves fragmented text, nested scrollers and exact
scrollbar appearance open.

The unchanged crawler passed twice. It checked 22 requests, ten
independent menus, a delayed response, network failure, navigation
and script cancellation, linked CSS and JavaScript, a below-fold
order, screenshots, tab cleanup and persistent state across restart.
Both debug builds used two allocated CPUs and the same 384 MiB group
limit. The static release control also passed.

| Debug page processes including the initial blank | 0 tabs | 1 tab | 10 tabs | Later at 10 | Back to 0 |
|---|---:|---:|---:|---:|---:|
| Control, anonymous KiB | 5208 | 11140 | 64460 | 64320 | 5208 |
| Embedded, anonymous KiB | 8796 | 18092 | 117936 | 116676 | 8796 |
| Embedded repeat, anonymous KiB | 8804 | 18108 | 117968 | 116688 | 8804 |

These are sums of anonymous RSS for one local workload. Browser,
network and file-backed pages are outside this table. At the first
ten-tab sample the embedded page processes also reported 877868 KiB
of file RSS, which can count the same library in multiple processes.
Neither figure measures the memory charged to the entire browser.

## Release dependency and resource checks

Keep the combined build and the test binary above. From the Manganese
checkout use the same `LIBWEB_PROBE_DIR`, `LIBWEB_VARIANT`, `LADYBIRD_ROOT`
and checkout `TMPDIR`. The first release host uses one flat group.
The second requires a delegated test pool. Give the pool test its
own empty leaf by putting the slot outside admission.

```sh
trial=oracle/harness/engine-page
agent-admit --memory-max 2G --wait 30m -- cpu-slot run --cpus 2 -- \
    sh "$trial/probe.sh" --build-local-page --release
agent-admit --memory-max 4G --wait 30m -- cpu-slot run --cpus 4 -- \
    sh "$trial/host.sh" --release
agent-admit --memory-max 384M --pids-max 128 --wait 30m -- cpu-slot run --cpus 2 -- \
    unshare -Urn python3 -B "$trial/closure.py" "$test_bin"
agent-admit --memory-max 4G --wait 30m -- cpu-slot run --cpus 4 -- \
    sh "$trial/host.sh" --pool
cpu-slot run --cpus 2 --timeout 150s -- agent-admit --memory-max 384M --pids-max 128 -- \
    unshare -Urn python3 -B "$trial/pool.py" "$test_bin"
```

[closure.py](closure.py) reads the musl loader's dependency list
with an empty environment. It mounts those files, two fonts and
the executables at their build paths in an otherwise empty root.
There is a private writable temporary directory and access to proc,
device nodes and three read-only cgroup counters. Withholding LibWeb
caused loader exit 127. Restoring it gave five sealed frames, clean
worker shutdown and a passing ten-tab crawler.

| Files in this run | Count | Regular file bytes |
|---|---:|---:|
| Static host including the control engine | 1 | 31,929,392 |
| Experimental page executable | 1 | 1,102,552 |
| Shared libraries including loader and facade | 49 | 257,923,685 |
| Fonts | 2 | 2,009,516 |
| Total | 53 | 292,965,145 |

The test binary and kernel interfaces are outside the total.
The set was sufficient for these fixtures. It still loads C++,
Skia, ICU, Vulkan and compression and media libraries. The
browser and its network service own connections even though LibWeb still links its Fetch
and HTTP implementations. Measuring this build does not establish
what a statically linked engine or a complete font set would cost.

### Renderer limits

[pool.py](pool.py) exercises three nested limits in the
[Linux memory controller](https://docs.kernel.org/admin-guide/cgroup-v2.html#memory).
The outer 384 MiB group covers browser, network, pages and harness.
The renderer subtree has 256 MiB. Each page has 64 MiB, group OOM
handling and no swap. The manager stays outside the renderer subtree.
The browser creates the leaf before fork. The child joins before exec,
closes inherited authority on exec and checks every budget before
accepting input. The browser waits for the child before removing its
group. A missing controller or invalid budget stops the test.

For this build we set the smallest supported primitive cage to 16 GiB.
LibGC keeps its 32 GiB guard, 32 GiB cell region and 1,200 MiB of
sparse block metadata. The parser reserves another 16 GiB. Check
the initial address space after trusted startup and before reading
page traffic. Both [RLIMIT_AS](https://man7.org/linux/man-pages/man2/getrlimit.2.html)
limits are at most the starting size plus 64 MiB, with a hard ceiling
of 98 GiB. Inside the normal page filter each worker must reserve and
release 4 KiB and get ENOMEM for a 65 MiB inaccessible reservation.
Allocations inside an existing reservation consume little new address
space. The charge limits apply independently.

The original 24 MiB fill stalled when LibGC tried to create a
decommit thread. The facade selects one marker and
[decommit.patch](decommit.patch) runs the existing pending reclamation
pass synchronously, outside the block pool state lock. The pass
clears its registration flag. This can add collection latency.
Thread creation remains forbidden.

* The crawler peaked at 143,650,816 bytes charged to renderers and
  169,873,408 in the whole trial. No renderer reached its limit.
  The counters include charged cache and kernel memory. Shared files
  can be charged to another group. In a later run the crawler passed
  but the budget check failed with nine limit events and no OOM.
  The pool peak was 205,709,312 bytes. A repeat peaked at 143,089,664
  bytes with zero limit events. The test now records the local and
  hierarchical counters separately. Keep the zero-event check and
  repeat cold and warm starts before setting production limits.
* A separate document filled 2, 8 and 24 MiB arrays. A 60 MiB fill
  exhausted just its leaf. The page connection closed. One group
  kill was recorded. Both other PIDs survived, the sibling still
  answered script and a fresh tab loaded. The raw kill counter rose
  by two. Use the group event and PID checks to identify lost pages.
* With one page open we lowered the pool cap to the current charge plus
  8 MiB, below the leaf limit. A 24 MiB fill then triggered a local
  pool OOM. We restored the pool and loaded a new page. No test hit
  the outer limit.
* With a same-origin XHR pending on the server, the launcher opened
  PID descriptors for the renderer and network worker. It killed
  only the browser. Both descriptors reported exit within five seconds.
  The launcher checked that the pool was empty, removed the remaining
  leaf and checked for survivors in the manager group. A negative
  control in [test_sample.py](test_sample.py) leaves an independent
  process alive past the deadline. The launcher must report the
  timeout and stop that process through its PID descriptor. It
  sends no signal to workers that exit in time.

These are test budgets. A production policy needs a trusted launcher
with delegation independent of agent-admit, limits before untrusted
input, the same cleanup after browser death and an explicit policy for refusing
new tabs before the aggregate is exhausted. Charge physical memory
across renderer and worker processes, bound address growth separately,
and retain the origin boundary, sandbox and existing time, descriptor
and attachment limits. Test hostile navigation, subframes, background
buffers and repeated exhaustion before changing production defaults.

## Paired web sample

After the combined release build, install both verified WPT targets
in [Vanadium](https://github.com/laputa-systems/vanadium/blob/c3bca06/docs/page-shell.md#grading-a-page).
Set `VANADIUM` to that checkout and `CONTROL` to the static release
from Manganese `3db923bc`. Run both on Threadripper.

```sh
candidate="$TMPDIR/engine-page/browser/x86_64-unknown-linux-musl/release/manganese"
for browser in "$CONTROL" "$candidate"; do
    agent-admit --memory-max 384M --pids-max 64 --wait 30m -- cpu-slot run --cpus 2 -- \
        timeout -k 3 360 unshare -Urn python3 -B oracle/harness/engine-page/sample.py \
        --engine "$VANADIUM" --browser "$browser"
done
```

[sample.jaq](sample.jaq) chooses the first document with a required
case in each area of `conformance/web.tsv`, in verified export order.
[sample.py](sample.py) checks the pin, both target digests, and the
document set. Two new browser processes use the same loopback server.
They must agree on outcomes, all names and statuses in complete reports,
and both frame hashes for each captured pair.

Use the unmodified upstream testharness and the same report promise
as the Hydrogen replay. A script reads the result in a later CDP
turn. Allow two seconds for the promise after load. A missing,
duplicate, extra or renamed case, including an observation, denies
the entire report credit. Compare all case statuses, but count only
the required names. For static pairs, compare PNG bytes from the same
encoder at 800 by 600 after load. The sample lacks the oracle's
two-animation-frame readiness check and decoded pixel comparison.
Equal screenshots can share a defect. No sample alters the WPT targets,
the protection list or area closure.

| Pinned area sample | Embedded browser | Control |
|---|---:|---:|
| Scripted documents completed | 10/18 | 0/18 |
| Required assertions passed | 113/134 | 0/134 |
| CSS relations met | 7/12 | 1/12 |
| CSS relations missed | 4 | 0 |
| Unsupported documents or pairs | 0 | 29 |
| Timed out | 4 | 0 |
| Connection closed during navigation | 5 | 0 |

All required names passed in the ten complete reports. They cover
collections, events, lists, nodes, traversal, DOM parsing, editing,
HTML DOM, tables and HTML parsing. Publishing MathML's user agent
sheet before confinement turned a timeout on `Attr-prefix.html`
into six passes. The remaining gaps separate into three groups.

* Ranges and Shadow DOM timed out during navigation. Creating a
  document in the Range case requested a new opaque origin's nonce
  after confinement. Intersection and resize observers loaded but
  their promises stayed pending.
* Custom elements, abort, forms, selection and CSS backgrounds lost
  the page connection. In the abort fixture the first child frame
  needed entropy for an environment ID. The trace does not establish
  a common cause for every disconnect.
* CSS Box, Flexbox, Multicolumn and Position missed their relations.
  Cascade, Color, Display, Grid, Sizing, Tables and Transforms met
  theirs. Transforms required different images. Only Color matched
  on the control.

Use the per-area paths in the output to reproduce the individual
observations. Keep this small comparison separate from the full
[canary](../wpt/README.md#what-gates-the-native-build).

The [pinned upstream license](https://github.com/LadybirdBrowser/ladybird/blob/1f8ec02e2e85d75e49e53f60400306f667f28ce9/LICENSE)
is BSD-2-Clause. Keep Ladybird's notices, the facade's license file and
all applicable dependency licenses with any redistributed artifacts.
The patches retain upstream notices. See the [license](../engine-js/LICENSE.ladybird).
This directory contains no upstream binary.
