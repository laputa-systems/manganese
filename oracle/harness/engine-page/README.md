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

Run `journey.py --case unicode-mapping` with the static browser and
delegated limits to check 26 URL hostnames and 14 CSS fullwidth
transforms on a local page. The URL checks only construct URLs.
They cover ASCII validation, UTS #46 mapping, forbidden inputs and
permissive length handling. Compare each transformed span with an
untransformed literal. Require identical rendered text, box dimensions
and range width, and verify that the underlying text is unchanged.
The separate `unicode` case remains the default input journey.

Run `journey.py --case unicode-bidi` under the same limits to check
range geometry in normal and plaintext paragraphs. Require positive,
nonoverlapping rectangles for each visible character in the expected
order. The nested override in Unicode 17's `BidiCharacterTest.txt`
line 61 puts the five letters in the order `edcba`. The old browser
put `bcd` in ascending order between the outer letters.

Use `journey.py --case unicode-quotes` to compare nested `<q>` elements
using automatic marks with explicit CSS pairs for 16 language tags.
All 32 quotes must be visible. The screenshots must match exactly.
Changing just the inner closing mark in English must change the image.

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

[services.patch](services.patch) sends document cookies and Web Storage
through a synchronous callback after the native document checks. The
page sends nested protocol requests with the active command ID and an
independent sequence for each service. The browser owns the origin,
authorization, quotas, attached bytes and saved values. The test variant
uses the same packet validation for the requests and replies. Without
an installed callback the upstream bindings keep their normal behavior.

Direct fixtures require an explicit UTF-8 label. The request adapter
also accepts unlabeled UTF-8 for browser navigation. Both reject
malformed UTF-8. The static request adapter also honors Windows-1250,
Windows-1252 and ISO-8859-15 metadata on ASCII documents. Those bytes
have the same meaning under all four decoders. The network contract still
requires UTF-8 bytes and does not pass a transport encoding to the
renderer. Reject non-ASCII input carrying any legacy label until
that boundary carries the encoding and original bytes together.
The direct facade checks all three legacy decoders on non-ASCII bytes.

The [HTML parser](html-syntax-parsing.patch) carries processing
instructions through tokenization, tree construction and serialization.
Invalid or reserved targets become comments. The sanitizer checks its
processing instruction target list separately from comment handling.
During foster parenting, a table moved by script can have a template
parent outside the parser stack. Resolve that parent's contents from
the live DOM before inserting fostered children.

The [DOM overlay](dom-nodes.patch) exposes processing instruction
pseudo-attributes. It parses the current character data on each read.
Malformed lists and duplicate names yield no attributes. Mutations
use the same character data replacement operation as direct writes,
so live ranges follow replacements and clones retain their own text.
Run [dom-nodes.py](../wpt/dom-nodes.py) with `--ladybird` for the
pinned donor and Hydrogen controls or `--browser` for a static browser.
The same probe moves a checked radio across a shadow boundary,
changes its group, returns a selected option to a single select and
chooses an alternate stylesheet through a `default-style` pragma.
Compare both selector matches and computed opacity. When the checked
radio leaves by name, Hydrogen r2 reports an indeterminate peer but
keeps the old opacity. The probe requires the style to follow the
[selector](https://html.spec.whatwg.org/multipage/semantics-other.html#selector-indeterminate).
The [pragma](https://html.spec.whatwg.org/multipage/semantics.html#attr-meta-http-equiv-default-style)
takes effect in post-connection order, between the two script
observations in the document fragment test.
Then run `sample.py --canary --area dom/nodes` on each linkage and
compare the two profiles with the frozen ledger.

Use the same controls with [dom-events.py](../wpt/dom-events.py) and
[domparsing.py](../wpt/domparsing.py), then run the `dom/events` and
`domparsing` canaries. A dispatched synthetic mouse event uses the
padding edge of `event.target` for its offsets, including when
read by a listener on an ancestor. After dispatch the control expects
the [page coordinate](https://drafts.csswg.org/cssom-view/#dom-mouseevent-offsetx).
Hydrogen r2 keeps the last offset in that control. For nested forms
compare capture, target and bubbling listeners independently. Submit
and reset stop before an ancestor form. Change still bubbles through.

For layout clamping, run the full `dom/events` canary and inspect
`scrolling/scrollend-event-fired-after-layout-clamping.html`. Set
`scrollTop` to 100, wait for the compositor commit, then shrink the
content to zero height. Expect `scroll` and `scrollend` at 100 and
again at 0. The compositor offset report can arrive after the first
sequence ended. Start a new sequence only if one is needed and use the
normal completion check, which also accounts for ongoing gestures.

The XML parser replaces lone surrogates with U+FFFD and preserves
paired code units. The reduced serializer control follows the
[attribute serialization algorithm](https://w3c.github.io/DOM-Parsing/#dfn-xml-serialization-of-the-attributes)
and both reference browsers. It retains the explicit unused prefix
`p`. The frozen XMLSerializer test expects `ns1` in that case.
Keep that disagreement visible in the canary.

Run `sample.py --canary --area html/syntax/parsing` with the pinned
Vanadium checkout and each static browser. Run `journey.py --case instruction-filters`
with the same browsers and Hydrogen to check allow and remove lists
independently of comments. The `incomplete` journey also rejects a
non-ASCII document declaring a conflicting single-byte encoding.
The tokenizer tests cover chunk boundaries and truncated input.

The combined build handles the initial blank document,
a fresh opaque `data:text/html,` document, credential-free HTTP
URLs on `127.0.0.1` or `localhost` and up to four bodyless same-origin
GETs through the browser. XHR and Fetch use paths with an optional
query, at most 4096 bytes in total. Reject credentials
and repeated path separators. Without the service the standalone
fixture still permits only one GET to `/next` or `/stock?item=...`.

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
The first [viewport adapter](viewport.rs) provided sizing, reveal, scrolling,
a single element box, wheel dispatch and full-document capture. The
viewport reserves a 15 pixel gutter on each overflowing axis with a
simple proportional thumb. The test covers integer movement and one
block box. See the [static check](#viewport-recovery-and-inline-fragments)
for wrapped text. Nested scrolling and exact scrollbar appearance remain open.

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

### Renderer thread count

The static page uses one thread for garbage collection, style,
layout and paint. LibWeb's [style pool](https://github.com/LadybirdBrowser/ladybird/blob/1f8ec02e2e85d75e49e53f60400306f667f28ce9/Libraries/LibWeb/Rust/src/style_layout_pool.rs)
counts three quarters of the available CPUs before applying its
limits. With three CPUs it tries to add a helper to the calling
thread. That left the previous build unable to enter its single-thread
sandbox. The browser lost its page connection before publishing the
DevTools endpoint. This affected both the local Unicode journey and
Shadowdriver.

The facade sets `LIBWEB_STYLE_THREADS=1` before initializing LibWeb.
[The standalone tests](check-static.sh) supply four.
[The initialization check](https://github.com/laputa-systems/vanadium/blob/be19a34163ce1ff38940ec55af5bfcd546a3ba60/tools/libweb-probe/navigation.c#L379-L383)
requires a single style thread after initialization. [The pool check](pool.py) reads both
`cgroup.procs` and `cgroup.threads` in each sampled renderer leaf.
No sandbox or CPU affinity change is needed. After building as above,
repeat the boundary check on Threadripper with

```sh
for cpus in 1 2 3 4 8; do
    cpu-slot run --cpus "$cpus" --timeout 150s -- \
        agent-admit --memory-max 384M --pids-max 128 --wait 30m -- \
        unshare -Urn python3 -B "$p/journey.py" --limits delegated \
        --browser "$browser" --case unicode || exit 1
done
cpu-slot run --cpus 4 --timeout 230s -- \
    agent-admit --memory-max 384M --pids-max 128 --wait 30m -- \
    unshare -Urn python3 -B "$p/pool.py" --linkage static "$test_bin"
```

The previous binary passed at one and two CPUs and failed at three
and four. This build passed all five counts and the four-CPU pool
check, including both Shadowdriver modes.

### Refusing a new renderer

The [browser](pool.rs) reads the current renderer charge and the
no-swap pool limit before it creates a new leaf. It requires 64 MiB
of free capacity, one full leaf budget. The [static endpoint](target-budget.patch)
also checks before acknowledging a new local target. The launch check
still runs after queueing. These reads reserve no memory. Concurrent
growth can still exhaust the pool. The kernel caps remain in force.
Reject an empty pool budget, a cap above 256 MiB or any swap
allowance. Before engine startup the static renderer opts out of
transparent huge pages for its own address space. Sparse writes can
otherwise charge entire huge pages. The test checks `THP_enabled` on
each live renderer. It leaves the host's memory policy alone.

With two active documents the test lowered the pool limit to the
current charge plus 32 MiB. The old browser acknowledged a new tab
and separately began a replacement. In the static trial the new
target now fails with CDP error `-32000` or HTTP 503 for
`PUT /json/new`. Both paths and replacement navigation report
`net::ERR_INSUFFICIENT_RESOURCES`. The target list, renderer
PIDs, page marker and sibling title survived. Both operations
succeeded once the test restored the budget. The pool recorded no
limit event during this test. [The pressure checks](pool.py) still
exercise actual exhaustion separately.

These are test budgets. A production policy needs a trusted launcher
with delegation independent of agent-admit, limits before untrusted
input, the same cleanup after browser death and a way to account for queued launches
when choosing the admission threshold. Charge physical memory
across renderer and worker processes, bound address growth separately,
and retain the origin boundary, sandbox and existing time, descriptor
and attachment limits. Test hostile navigation, subframes, background
buffers and repeated exhaustion before changing production defaults.

## Static browser

The experimental build uses one x86-64 musl PIE for the host, network
and page roles. The comparison still contains C++ and third-party
native archives. Keep it out of release builds and use local fixtures
only. Nothing changes the product manifest, Vanadium control pin,
syscall filters or permissions.

### Reproduce on Threadripper

Start with the clean [system allocator build](#separate-charge-limit-experiment)
at [the pin](../wpt/ladybird.rev), including the local Cargo and vcpkg
inputs. Set `LADYBIRD_ROOT` to that checkout, `VANADIUM` to Vanadium
at the [recorded revision](vanadium.rev), and `SHADOWDRIVER_SOURCE` to the
Shadowdriver checkout used above. Set `NODE_BUILD` to the clean
node-build checkout with the [pinned ICU4X archive](../engine-closure/README.md#icu4x-and-ladybird-text-mapping).
Keep the pinned `build/cache/icu4x/icuexport-*.zip` from that build.
The amd64 and ARM64 page replays use `unzip` and `jaq` to extract
[Unicode property names and emoji sequences](../engine-closure/README.md#libunicode-character-properties)
offline. They verify the C header, target archive, source data and
generated header before compilation.
Use absolute paths. Install the [pinned WPT inputs](#paired-web-sample)
before running the sample.

```sh
export TMPDIR="$PWD/.work/tmp"
export PROBE="$VANADIUM/tools/libweb-probe"
export LADYBIRD_ROOT SHADOWDRIVER_SOURCE NODE_BUILD
p=oracle/harness/engine-page
agent-admit --memory-max 8G --wait 30m -- cpu-slot run --cpus 5 -- sh "$p/replay.sh" --static
page="$TMPDIR/engine-static/page"
browser="$page/manganese"
LC_ALL=C sort -k3,3nr "$page/link.tsv" | head -25

driver=oracle/harness/native-shadowdriver/linux/run.sh
test_bin=$(agent-admit --memory-max 3G --wait 30m -- cpu-slot run --cpus 3 -- \
    env CARGO_BUILD_TARGET=x86_64-unknown-linux-musl \
    RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=pie -C link-arg=-fuse-ld=mold -L native=/usr/local/lib/manganese/static-unwind" \
    sh "$driver" --build-only)
run_page_trial() {
    cpu-slot run --cpus 2 --timeout 350s -- agent-admit --memory-max 384M --pids-max 128 --wait 30m -- \
        unshare -Urn python3 -B "$@"
}
run_page_trial "$p/pool.py" --linkage static "$test_bin"
run_page_trial "$p/journey.py" --limits delegated --browser "$browser" --all-cases
run_page_trial "$p/sample.py" --limits delegated --browser "$browser" --engine "$VANADIUM"
```

The static replay checks the Vanadium revision and requires clean
protocol and facade sources, including untracked files. For local
development with an unpublished Vanadium change, use `--static-dev`.
That build reports its inputs and cannot qualify a pin.

Both wrappers apply to every trial. The launcher needs a private leaf
so the CPU reservation goes outside the memory admission for the runs.
Without delegation the browser must refuse the first page. The crawler
also needs a static build. An ordinary dynamic test executable failed
before launching the browser in the empty root.

To check a second C library on the interpreter, follow the
[Crabc trial](../engine-js/README.md#crabc-on-x86-64). It retains
the standard browser and shell outputs.

### Full browser on Crabc

The combined build has a separate runtime check. Run it as soon as
a candidate can start a page. Keep the musl control and compare
identical workloads on both artifacts. The interpreter-only trial
above uses an earlier release. That archive lacks the three System V
shared memory symbols referenced by the static OpenSSL objects.

Use [Crabc fbead6ba](https://github.com/joshuarli/crabc/tree/fbead6ba176aa17b89a1f1d7b6790cca300a200b)
and its [static product build](https://github.com/joshuarli/crabc/blob/fbead6ba176aa17b89a1f1d7b6790cca300a200b/docs/build-and-install.md).
Use a fresh work directory. Run the following steps inside its
native x86-64 build image with the checkout at `/workspace`, under
`agent-admit` and `cpu-slot` on Threadripper. The trial used the
exported image `sha256:12ed386d21a2b6ce43c3209b1b4863307ec33b65768f77f4e4476b9dfb2fd243`
with mimalloc 3.5.0. Populate a fresh offline Cargo home for
the unwinder with the sparse registry entries and crate archives
for gimli 0.34.0, libc 0.2.186 and unwinding 0.2.10. Set
`UNWIND_CARGO_HOME` to that directory in the image.

```sh
cd /workspace
work=.work/x86_64/browser
python3 -B compat/x86_64/owned_posix_static_products.py prepare "$PWD/$work"
python3 -B unwinder/build.py --cargo-home "$UNWIND_CARGO_HOME" --output "$work/unwind"
python3 -B .github/scripts/static_product.py package x86_64 "$work" "$work/dist"
```

Two builds in separate work directories gave the same archive digest,
`7384c6511db3886b8a5f2fc15ef729d58d786c24cdc8edbc27824b0994d7e9c1`
at Crabc `fbead6ba`. The published `release-68c0a7d5` archive,
digest `313290822e228acd2decb339f97a7a994ba26d592451bac9305b561eda9db912`,
is pinned for current candidate builds.
Use the [same XSH linker](../engine-js/README.md#crabc-on-x86-64) and
the static page environment above. Set `CRABC` to the Crabc checkout
on the host. The interpreter and browser use the same runtime archive.

```sh
export CRABC_STATIC="$CRABC/.work/x86_64/browser/dist/crabc-static-x86_64-unknown-linux-musl.tar.xz" XSH_SOURCE
agent-admit --memory-max 8G --wait 2h -- cpu-slot run --cpus 4 -- \
    sh "$p/replay.sh" --static-crabc-browser
run_page_trial "$p/pool.py" --linkage static "$test_bin"
run_page_trial "$p/pool.py" --linkage crabc "$test_bin"
for browser in "$page/manganese" "$page/manganese-crabc"; do
    run_page_trial "$p/journey.py" --limits delegated --browser "$browser" --all-cases
    run_page_trial "$p/sample.py" --limits delegated --browser "$browser" --engine "$VANADIUM" --contracts
done
```

Only compare outputs from a successful paired invocation. The
[linker checks](crabc_linux.sh) verify the archive, startup files,
builtins, libc and unwinder. The pinned linker emits an extraction
trace, so the browser check also inspects linked GC symbols. Keep
`browser-crabc.trace` separate from the interpreter's `crabc.trace`.
The existing x86-64 Rust target, C++ objects and LLVM build remain.

The [child environment](pool.patch) asks Crabc for 128 MiB allocator
arenas in pages and frames, 64 MiB elsewhere. Its 1 GiB default
exceeded both the page startup envelope and the network budget.
Disable transparent huge pages early and purge unused pages
immediately. Delayed release prevented the ten-tab crawler from
opening its last tabs. Keep the same 98 GiB address ceiling,
64 MiB post-startup growth limit and independent page, aggregate,
swap and network limits on both links.

#### Repeated page captures

Run the [Organizer fixture](#read-only-chat-fixtures) in both modes.
At 64 MiB the renderer sometimes failed on the second activation.
Layout, focus and text were still correct. Recording succeeded but
the bitmap allocation failed. In one run only 32 KiB of virtual
headroom remained at peak despite about 19 MiB of anonymous RSS.
Repeated capture also produced incomplete frames before page exit.
The renderer now drops the previous reply buffer before reading
another request. Keep frame allocations in the startup arena. The
larger reservation applies only to processes that paint.

For a Crabc control at `fbead6ba`, keep the 64 MiB arena and the
two purge and huge-page settings above. Cap address growth at
64 MiB after startup. Allocate two blocks with `calloc(1, 1920000)`,
free both and repeat 240 times. Check virtual bytes from
`/proc/self/statm` before each frame. With
`MIMALLOC_ARENA_MAX_OBJECT_SIZE=1M` both blocks had to use the OS
path. The process grew from 70,397,952 to 86,257,664 virtual bytes.
At `4M` it stayed at 70,397,952. This isolates growth under the
pinned allocator. It does not measure resident memory or establish
a general allocator fix.

In a development run with the new settings, compare 128 captures
before and after the second activation. Three runs gave 768
identical PNGs. Overriding the viewport to 1920 × 1080 before
capture gave another 128 identical PNGs at that size. Both trials
retained more than 31 MiB of page address headroom.

When a [thread workspace](regex-work.patch) fails to reserve address
space, limit the retry to 32 MiB unless the allocation needs more.
With Crabc, a retry for the regular expression compiler could take
the full 64 MiB growth allowance and leave no space for a small
media allocation. Keep the original compile limit and support for
additional regions. Capping the entire zone at 32 MiB broke the
braced Unicode RegExp tests. Retest both media and Test262 when
changing this policy or the allocator.

On 2026-12-28 the paired build used Vanadium `32ed6310` and Ladybird
`1f8ec02e`. These identifiers describe the local static PIE files.

| Runtime | Bytes | SHA-256 |
|---|---:|---|
| musl | 164,363,184 | `23f0b68d130f3f8b8fd05f5e39c2542f909e4e023b7e3d630d987a244d55c2fb` |
| Crabc | 164,801,208 | `c3df954d7f184f1563762ffa0708f52f9bdc0963650ad92fb809f21142fd3fee` |

Both links passed all 54 browser cases. The page-linked interpreters
each passed 93,004 of 93,004 admitted test262 cases. Both browsers
passed the 178 protected web contracts, 16 CSS box pairs and all
134 scripted assertions in the area sample. They met nine of twelve
sample CSS relations. The reports after the browser path line were
identical. So were the twelve TodoMVC PNG digests. Both ran Loupe
and its Wasm extractor, both ten-tab crawler orders, the distinct
origin trial, cancellation, frame teardown and the pressure controls.

The renderer pool charged 122,437,632 bytes at peak on musl and
142,491,648 on Crabc. Repeating the trial gave 122,101,760 and
142,315,520 respectively. The [managed SDK](#managed-sdk-tests)
passed the same 19 of 23 checks on both, plus four Linux consumer
checks each. Keep all four SDK failures visible. This comparison
covers the experimental static browser on x86-64. It leaves the
product pin, production runtime and compiler choice unchanged.

### What the link changes

[Replay](replay.sh) builds the ports selected by [ports.jaq](ports.jaq)
in scratch. The pinned vcpkg manifest supplies eight direct packages
and 22 ports in all.
Build Skia with FreeType, HarfBuzz and ICU. Omit Vulkan and Fontconfig.
Keep the donor's generated C++ headers and style sheets. [The archive
build](archives.sh) regenerates the Rust bindings. It compiles every
retained donor C++ file in a private overlay. Its 14 Rust archives come from one feature graph
on Manganese's pinned nightly. Compiling them separately gave duplicate
definitions. Mixing the donor's original toolchain with the browser's
also duplicated the Rust exception personality. Keep duplicate-symbol
errors fatal. The newer compiler warns about upstream deprecated atomic
methods. Remove the warning exception when the pin uses the new names.

Each replay applies the patches to a new tree. Use [Cargo's content
fingerprints](https://doc.rust-lang.org/nightly/cargo/reference/unstable.html#checksum-freshness)
for crate sources. The pinned nightly needs both
`-Zchecksum-freshness` and `CARGO_BUILD_FINGERPRINT=content`. Build
scripts also watch directory timestamps. Save the patched inputs
before mounting the overlay and preserve timestamps only for trees
that match byte for byte on the next run. Compare LibWeb one
subdirectory at a time so a loader edit leaves binding inputs intact.
Stage the complete snapshot before moving the old one aside. A
missing snapshot after interruption costs a rebuild. Keep the generated Rust
bindings at a stable path and replace them on any content change.
An unchanged build reused all 244 Rust artifacts before the Wasm JIT
removal and all 243 afterward. Content
fingerprinting alone rebuilt 12, including LibWeb and its bindings.
Each C++ input uses its own response file. Compile at most one
file per reserved CPU.

#### Portable donor inputs

Threadripper's test-web commands include `-march=native`. Reusing their
object files made the static browser execute an AVX-512 instruction
during LibGC startup on a narrower virtual CPU. Both C libraries stopped
with SIGILL before `--version` ran. The static overlay now applies
Ladybird's x86-64-v2 target to the command database, including facade
inputs. The Rust donor archives and the shell use that target too.
[Select](objects.jaq) exactly 922 page and 23 collector test units
from the pin. Require a compile command per retained unit and check the
test count separately. Never fall back to native objects from test-web.
Other archives and the host still require their own portability checks.

Use the [full browser replay](#full-browser-on-crabc) on Threadripper.
The opt-in bctl image must run `--version` on the actual virtual CPU,
then check browser startup separately. In the first portable pair
at [`812b131a`](https://github.com/laputa-systems/manganese/commit/812b131a4f697f28d9855b6f3e04427d74f14e08)
both executables reported the expected version on Reactor. That Crabc
file, also used for the Laputa desktop proof, was 163,423,832 bytes,
SHA-256 `2dd7bdb96909a46d90fa3caabbae6f3c297056008c1b1e997052a1e847cc5101`.
The musl control was 162,993,824 bytes,
SHA-256 `4531e3489b6b5ede1dc2cd3e12027f4a7bd6e8f34047a7f989a92cdcc6fc8125`.
Two static replays with fresh overlays matched both browser files
byte for byte. This reused the donor checkout, tools and Rust cache.
For the original `ef23726eae07` build label, use a disposable worktree
at that revision and copy `archives.sh`, `objects.jaq`, `page-shell.sh`
and `replay.sh` from `812b131a` into its engine-page harness.

The full guest did not
reach CDP. The kernel reports `0::/` and the browser requires
a bounded session with a private renderer subtree.

[The host link](browser_linux.sh) overlays the normal Cargo inputs and
[scripts/native](../../../scripts/native). It replaces the page role
with [worker.rs](worker.rs), removes the direct control JavaScript and font
dependencies, and uses the same [protocol source](https://github.com/laputa-systems/vanadium/tree/be19a34163ce1ff38940ec55af5bfcd546a3ba60/crates/web-protocol)
as the experimental facade for every package in the private link.
The other dependencies stay locked. It uses kache and mold. The page still has to pass the browser's typed reply, descriptor,
attachment length and seal checks. The two [embedded fonts](embedded-fonts.patch)
have static storage and never cross a process boundary as typeface
objects.

[The page thread](render-on-host.patch) owns style, layout and synchronous
recording. Starting a render thread left both sides waiting on denied
futex operations. The guard in [charged.rs](charged.rs) rejects a second
thread before confinement. The embedded role initializes its style index
on startup, seeds a [per-process generator](page_entropy.rs) from the OS
and supplies [random words](page-entropy.patch) to the donor after startup.
Both AK entry points draw from the same generator. The private manifest
uses the existing locked rand_chacha 0.3.1. A traced Greek journey had
one denied futex wake and no repeated waits. The filter is unchanged.

A page that fails to seed exits with 70. A missing seed, a generator
already in use or a render call with too little stack left terminates
the worker with 71, 72 or 73 respectively. A callback can hold heap
borrows. The page exits at this boundary without running exit handlers
or unwinding through the donor. The browser reaps the worker. Deep
layout can still exhaust the stack outside this guard.

The donor counts each pending link change as another possible
level until the style engine settles the tree. That estimate would
send a wide, shallow tree to a render thread. With no such thread
the renderer exited with 73. For each immutable publication that
changes links, [measure the parent chains](publication_depth.rs)
iteratively and remember the greatest depth. If the estimate would
reject the job, use the greater of this measurement and the settled
depth. Keep the 1 MiB reserve and 16 KiB per level. A cycle, invalid
index or failed allocation denies the job. The `wide` test inserts
2,048 siblings and moves them under a new parent. Both layouts must
remain 4,096 pixels tall. The [static runner](check-static.sh)
uses an 8 MiB stack. Both `--tree-wide` and `--tree-deep` start by
laying out 768 siblings. The second moves those elements into a
single chain in the same turn. It must exit with 73 at the next
layout read. The projection supplies the full set of rows at
each publication, including pending moves. Count the deepest of
those snapshots before the render state applies them.

The static facade starts a visible page with an input queue. Each request
check [dispatches expired timers](timers.patch) and offers a frame after
at least 1/60 second. The `turns` test checks cancellation, a promise,
a timer, an animation callback, a microtask, a DOM change and a new PNG.
The `runtime` case creates a detached document, samples Math.random,
fills a 33-byte subarray with `crypto.getRandomValues`, checks its
canaries and the 65,536-byte quota, opens and closes a MessageChannel
and validates a small Wasm module and its truncated form. Its exported
function returns 42 in each of 1,000 calls. The [Wasm overlay](../engine-wasm/README.md#interpreter-without-the-wasm-compiler)
selects LibWasm's interpreter and excludes the code generator from
the Cargo build. Even with compilation requested in the environment,
91 upstream checks passed in debug and release. The browser still
rejects requests for executable mappings.

[Replay](replay.sh) checks [Cargo's artifact list](interpreter.jaq)
and the linked objects separately. `make check` exercises both
checks with accepted and forbidden inputs. Run the [standalone
suite](../engine-wasm/interpreter.sh) separately to check dependency
features and lockfile provenance in the isolated Wasm workspace.

Run `journey.py --case wasm-page` with `--hydrogen` under shared limits
and with `--browser` under delegated limits. A [module](wasm_page.py)
re-exports an imported function that reads the current document title
length. Check four instantiation paths and the exception classes for
truncation, an absent function and the wrong media type. Replace the
document during a held streaming compile. Release its response only
after the replacement loads. Both fulfillment and rejection would
write the old title to session storage and request `/callback`.
Check that neither occurs, then require exactly one completion from
the same operation in the live document.

### ARM64 runtime preflight

Start on Threadripper with batch SSH access to `sentry` (Apple Silicon
macOS). The outer command isolates the cross-build with `unshare -Urn`.
It then streams each static executable over SSH to the existing Ctrs
Linux ARM64 VM. The guest checks the SHA-256 before execution, then
prints that exact digest only after a successful run. Require the
receipt even when SSH reports success. In a negative control, SSH
returned zero for a remote exit of 8. Earlier logs with only the
pre-execution checksum do not establish a guest pass. The guest runs
as an unprivileged user with a read-only root, temporary executable
storage and no network. Sentry must already have the Alpine 3.25.1
arm64 image pinned by [the runner](arm64_sentry.sh). The runner does
not pull images, start the engine or use a local emulator on failure.

Use the AArch64 Crabc static archive from
`release-68c0a7d5c889d92267567d6aec0bfbe660ef5e1c`. Set `CRABC_STATIC`
to that file. Acquire the C++ headers and static library together from
Alpine 3.24 main without installing target packages on the host.

```sh
export TMPDIR="$PWD/.work/tmp"
apk fetch --arch aarch64 --keys-dir /usr/share/apk/keys/aarch64 \
    --no-cache --repositories-file /dev/null \
    -X https://dl-cdn.alpinelinux.org/alpine/v3.24/main \
    --output "$TMPDIR" 'libstdc++-dev=15.2.0-r5'
export ARM64_LIBSTDCXX="$TMPDIR/libstdc++-dev-15.2.0-r5.apk"
agent-admit --memory-max 1G --wait 30m -- cpu-slot run --cpus 2 -- \
    sh oracle/harness/engine-page/replay.sh --check-arm64-runtime
```

The offline step now requires the pinned APK. The C++ probe allocates
a vector with target headers and links only explicit target objects.
The host linker sets 16 KiB segment alignment. The Sentry VM exercises
startup, allocation and exit. This does not test guest page sizes,
the Ladybird dependency archives, the collector or a browser. Keep
MNG-130 open until the target donor passes and an amd64 donor fails.

### ARM64 file services

Use the runtime inputs above and an XSH checkout containing
`9fd9ac281543b19bac8185f9e06364c143705d50`. Both architectures use
the [same pinned linker](crabc_linker_linux.sh). The ARM64 test link
explicitly requests static PIE since rustc otherwise passes `-no-pie`
for this target. Check the resulting ELF before sending it to Sentry.

```sh
export XSH_SOURCE="$HOME/repos/laputa-systems/xsh"
agent-admit --memory-max 3G --wait 30m -- cpu-slot run --cpus 2 -- \
    sh oracle/harness/engine-page/replay.sh --check-arm64-services
```

The Sentry Linux guest passed 30 library tests on Crabc, including
the three required file tasks. Two runs returned
`dcb47787effb7f2c4d998e953b119c1e6619fd009b012fd661b02fd53a1cf8b8`.
The amd64 musl build passed the same tests and 11 channel tests.
Run `cargo test --offline --locked -p services --target x86_64-unknown-linux-musl`
with loopback available to exercise the channel tests.

Linux arm64 uses the verified child working directory for
`mkdirat`, `renameat` and non-following `fstatat`. A private child
created with `clone(SIGCHLD)` can change directories without changing
the caller's directory. The x86-64 helper retains the appliance's
`mkdir`, `rename`, `lstat` and `fork` calls. Both targets reject a
stale parent and reading a FIFO, replace a symlink itself on rename,
and time out a blocked open.

### ARM64 native worker policies

Stage the verified fonts on Threadripper. With the file services
inputs above, build the native sandbox tests and the browser's
kernel test driver offline. The guest on Sentry verifies both
digests and runs the tests as an unprivileged user.

```sh
python3 -B oracle/harness/font-match/assets.py
export FONT_MATCH_ASSETS="$PWD/.work/tmp/font-match/assets"
agent-admit --memory-max 4G --wait 30m -- cpu-slot run --cpus 3 -- \
    sh oracle/harness/engine-page/replay.sh --check-arm64-sandbox
```

The six library tests include both native filters, rejection of an
unexpected syscall ABI and the frozen x86-64 conformance model.
The older Chromium network worker uses x86-64 signal frames and
remains specific to that target. Native workers use the target's
Linux syscall numbers. AArch64 uses `epoll_pwait` and
`epoll_pwait2` and has no `epoll_wait` syscall.

The guest invokes the existing kernel test once per role. It must
exit 42 after checking denied operations and a successful read-write
mapping. The test driver mirrors the [browser's allocator settings](pool.patch)
before Crabc starts. Without these settings the initial address
space exceeds the 384 MiB worker limit in the guest. Use a 128 MiB
arena for the page and 64 MiB for the network process. Only the
test driver's temporary filesystem grows to 96 MiB for the embedded
fonts. The worker limits and allowed operations stay fixed.

This check covers policy installation and enforcement under the
Sentry guest kernel. Linking the full embedded browser and starting
each role on both target kernels remain separate requirements.

### ARM64 dependency probe

Use the same runtime inputs and Sentry SSH setup as above. Set
`LADYBIRD_ROOT` to the pinned system-allocator checkout. Populate the
vcpkg source downloads and locked Cargo cache before going offline.
The probe builds the browser's `tls-client` example with Rustls and
Graviola and includes the same ICU4X normalization and case mappings
as the static JavaScript engine. It needs neither OpenSSL nor ICU4C.
Fetch the pinned Linux headers before going offline. Skia needs kernel
interfaces missing from the Crabc sysroot. Use the extra include path
only after the target headers and only in the temporary cross-build.

```sh
apk fetch --arch aarch64 --keys-dir /usr/share/apk/keys/aarch64 \
    --no-cache --repositories-file /dev/null \
    -X https://dl-cdn.alpinelinux.org/alpine/v3.24/main \
    --output "$TMPDIR" 'linux-headers=7.0.0-r1'
export ARM64_LINUX_HEADERS="$TMPDIR/linux-headers-7.0.0-r1.apk"
apk verify --keys-dir /usr/share/apk/keys/aarch64 "$ARM64_LINUX_HEADERS"
```

```sh
agent-admit --memory-max 3G --wait 30m -- cpu-slot run --cpus 2 -- \
    sh oracle/harness/engine-page/replay.sh --check-arm64-ports
```

The cross-build uses the extracted Crabc sysroot. Brotli requests
`-lm`, so only this temporary sysroot exposes Crabc's libc as libm.
Drop the link if the runtime supplies libm. Select HarfBuzz's Linux
FreeType feature and omit its ICU4C adapter for this probe. Build from
source with the vcpkg binary cache disabled and the stage mounted at
`/mnt` inside bubblewrap. Check every archive member before linking and
inspect the resulting ELF for the client entry point and known OpenSSL
and ICU4C symbols. This symbol check supplements the input inventory.

The Sentry Linux VM runs the static PIE without network access. It
checks Brotli and zlib round trips, valid and invalid UTF-8, double
formatting and a ClientHello with the expected handshake length, TLS
legacy version, host and HTTP/2 offer. The Unicode checks cover all
four normalization forms, Greek and Turkish casing, surrogate boundaries
and exact versus insufficient output capacity. This does not test a
server handshake, certificate verification or Aurora's 16 KiB pages.

The shaping check opens the pinned Serenity Sans bytes in FreeType
and shapes `AVe.` with HarfBuzz's OpenType functions. Compare glyph
IDs, UTF-8 clusters and advances in font units. With the same source
and font, the pinned amd64 donor also passed and rejected a one-unit
increase in the expected first advance. The Skia CPU raster check draws
a 2×2 red rectangle inside a blue 4×4 surface and compares all sixteen
pixels. To repeat the negative control, change the expected color at
(0, 0) to red in the temporary probe source. The guest exited with 8
and the runner rejected the missing receipt. The port excludes Skia's
ICU and HarfBuzz adapters. Shaping runs directly through HarfBuzz.

At `1b4152eb`, two Manganese checkout paths with a fixed Ladybird
donor produced the same executable SHA-256
`7f9244390b88a6512cf9ee9e10b54809609182e4939dc64ed7e0c452a2bc9e0c`.
Without file prefix mapping the two links retained different temporary
include paths. Check 2,215 entries across 111 port archives (including
788 Skia entries), 647 Rust objects, both probe objects and the runtime
archives. A mixed archive containing the ARM64 C++ probe object and an
amd64 member of the donor's compositor library must fail preflight.
The earlier five-port probe at `1b7f359b`
used OpenSSL. Its two logs remain in
`~/.local/share/manganese/arm64-stable-beac1d15`.
Rechecking after the casing change at `d44c3455` passed on Sentry
with SHA-256 `b2b7e0315acf35cb28bad6f3752f684f439f572c4c5abdc5475450f0ba3b8d09`.
All 111 port archives matched the earlier hashes. The Rust archive
containing casing changed. The full browser needs separate verification.

### ARM64 collector suite

Use the inputs from the dependency probe and the system-allocator
donor at `1f8ec02e`. Keep the Rust archives and Ninja inputs in
sync with the donor's `TestLibGC` target. Use the pinned Manganese
nightly and the same page table and block reclamation patches as
the amd64 browser.

```sh
agent-admit --memory-max 2G -- cpu-slot run --cpus 4 -- \
    sh oracle/harness/engine-page/replay.sh --check-arm64-gc
```

[The cross-build](arm64_gc.sh) checks all 173 C++ objects, 1,892
members of four Rust archives, simdutf, zmij and the runtime.
It compares the C++ paths against Ninja, rejects a mixed archive and
checks the static PIE and the collector symbols in the link map.
Replaying `objects.jaq` against the original amd64 build produced
the same 951 compilation records. The guest uses a temporary mount
at `/tmp` because LibCore returns that path even when `TMPDIR` is set.

Require both results from the Sentry Linux VM. The normal run passed
168 tests with minor collection verification and one marker thread.
The second run passed both `cage_*` cases with a 16 GiB primitive
storage cage. This is an address-space setting. Page size and the
full browser need separate checks.

Two Manganese checkout paths produced the same collector SHA-256
`ec616cc931aa41206e9cbfb12813dc16a16b05f6a9f05045a0ef3c5f92b54f93`.
Verify the logs on Threadripper with `sha256sum -c SHA256SUMS` under
`~/.local/share/manganese/arm64-gc-d44c3455/`.

### ARM64 page objects

Use the dependency probe's inputs, the static page's offline donor
and Vanadium checkouts, and the ARM64 build of the same node-build
ICU4X producer. Prepare the Cargo registry and the vcpkg sources
before going offline. Run on Threadripper, with the host tools on
amd64. No ARM64 program runs during this check.

```sh
export PROBE="$VANADIUM/tools/libweb-probe"
(
    cd "$NODE_BUILD"
    test "$(git rev-parse HEAD)" = e4ffde3047a8540d67a456f207b3c7a9e8c8caf6 || exit 1
    agent-admit --memory-max 3G -- cpu-slot run --cpus 2 -- \
        unshare -Urn sh bootstrap/buildlib-tasks build.xsh icu4x-archive \
        --jobs 2 --target aarch64-unknown-linux-musl
)
agent-admit --memory-max 8G --wait 25m -- cpu-slot run --cpus 6 -- \
    sh oracle/harness/engine-page/replay.sh --check-arm64-page
```

Keep Ninja's input graph, the URL tests and the stylesheet generator
on the host. Only the host build of AK needs the host C++ include
path. Use the Crabc sysroot for target builds. The interpreter has
no ARM64 JIT entry trampoline. Web Audio uses the existing portable
resampler on ARM64.

[The archive check](arm64_objects.sh) counts the ELF headers against
each complete member list and requires little-endian AArch64 ELF64
relocatable objects. On the overlay based on `ef6425ce` it verified
928 page and 23 collector C++ units, the six Vanadium probe objects
and lifetime object, 8,375 members of 14 donor Rust archives, 455
collector test members, 597 node-build members and 111 port archives.
The target and source lists matched amd64. The ordered 951 target
paths (one per line) hashed to
`909048a795c8f3f37be6d851e242d257dd7b6185f5f3ec2dd8b7ae6f23cb9984`.
All 951 amd64 compile records and all 14 archive names matched
the previous selector. The mixed archive, an empty archive, the
amd64 compositor archive and an amd64 ICU4X archive in the target
location all failed preflight.

At `abe245e2`, repeat `--check-arm64-page` with the integrated key and
text providers. The count rose to 8,550 members across the same 14
Rust archives. All other counts stayed the same. The archive names,
ordered targets and target/source pairs still matched amd64.
The target/source pairs (tab-separated, one per line) hashed to
`21cc84a11be94291746e74ad406199cda87fa953c00b917f7aa6535a1e5eb287`.
On Threadripper, check `sha256sum -c SHA256` in both receipt directories.
Compare each of `archives`, `targets` and `sources` with suffix
`.arm64` in `~/.local/share/manganese/arm64-page-abe245e2/` against
its `.amd64` counterpart in the directory below.

Separately, the static Crabc resampler on the Sentry Linux guest
matched the prior portable path for 99,000 samples across five
ratios, four input signals, both tap widths and four chunk sizes.
The amd64 output matched the original path byte for byte.
Verify the local records under
`~/.local/share/manganese/arm64-page-ef6425ce` with
`sha256sum -c SHA256`. The check stops before the final browser link.
The earlier selection still referenced OpenSSL and ICU4C. The
[page link](archives.sh) now excludes the unused RendererSeed,
HMAC, Hash and OpenSSLRandom objects. [LibURL host conversion](../engine-closure/README.md#liburl-host-conversion)
replaces the ICU4C IDNA object and [layout](../engine-closure/README.md#libweb-bidirectional-layout)
replaces the bidi object. Both targets select 922 page
and 23 collector C++ units. The port set
omits OpenSSL and the archive list rejects libcrypto and libssl.
[Both browser links](browser_linux.sh) also require an unstripped
symbol table without OpenSSL entry points. Keep the host donor for
the [provider comparison](../engine-closure/README.md). ICU4C target
references, the full link and separate guest checks remain open.

The offline run at `d877b4fe` verified 945 C++ objects, 8,882
members of the 14 donor Rust archives, 455 collector test members,
the six probe objects and lifetime object, the 597-member node-build
archive and 111 port archives. Each C++ compilation record specifies `-march=armv8-a`.
Check `sha256sum -cs SHA256` under
`~/.local/share/manganese/arm64-page-d877b4fe` on Threadripper.
For each of `archives`, `page-objects`, `targets` and `sources` compare
the files with suffixes `.arm64` and `.amd64`. The sorted difference
from the earlier 951 targets contains only the six omissions above.
The ordered 945 target/source pairs hash to
`5411b0c8f0fc9ff52ae66681679cae0940c836a5cdbbf5b41dfde4a6e8365dac`.
The cross-build did not execute ARM64 code.

### ARM64 browser link

For the complete cross-link, use the [page inputs](#arm64-page-objects)
above and the pinned XSH linker from [crabc_linker_linux.sh](crabc_linker_linux.sh).
Run this mode on Threadripper. It stages the verified Crabc sysroot,
unwinder, Linux headers and static libstdc++ with the ARM64 objects.
The final offline Cargo invocation targets `aarch64-unknown-linux-musl`
and requests static PIE. The helper does not run an ARM64 program.

```sh
export XSH_SOURCE="$HOME/repos/laputa-systems/xsh"
agent-admit --memory-max 9G --wait 35m -- cpu-slot run --cpus 6 -- \
    sh oracle/harness/engine-page/replay.sh --static-arm64-browser \
    >"$TMPDIR/arm-browser.log" 2>&1
```

On the tree based on `0c11046c`, the page check passed and the final
link failed with exit 101. The linker reported 285 distinct unresolved
ICU 78 symbols from 16 source files. Inspect the whole diagnostic
before counting. In particular, a count of zero cannot prove that
compilation or linking succeeded.

```sh
awk -F'mold: error: undefined symbol: ' 'NF == 2 { print $2 }' \
    "$TMPDIR/arm-browser.log" | LC_ALL=C sort -u >"$TMPDIR/unresolved-browser"
sha256sum "$TMPDIR/unresolved-browser"
awk -F'>>> referenced by ' 'NF == 2 { print $2 }' "$TMPDIR/arm-browser.log" | \
    LC_ALL=C sort | uniq -c | sort -rn
```

The sorted names hash to
`055e8d0e71f0c5bd1e6252df27f91de4064b7c98fcf123db676503bc0c540beb`.
Check `sha256sum -cs SHA256` in
`~/.local/share/manganese/arm64-browser-0c11046c` on Threadripper.
The preceding attempt at `83d7dee1` also needed the locale-specific
calendar and collation queries. Neither run produced an executable.

At `4544237f`, the page check counted 945 AArch64 C++ objects and
597 AArch64 objects in node-build's ICU4X archive. The browser link
again exited 101. All 272 unresolved symbols were ICU 78 names from
16 source files. The sorted names hash to
`38be960a128d3c23c2b00616cf51e21f790f8f2862f81c057d5b769cd3eda3f4`.
Compare the sorted files in `arm64-browser-300176aa` and
`arm64-browser-4544237f` under the same directory with `comm -3`.
Three builder calls, three delimiter service calls and the Unicode
keyword lookup disappeared. One new unresolved name,
`Locale::getVariant()`, comes from `ICU.cpp` checking root quotation
fallback and `Locale.cpp` checking legacy private-use variants.
Keep the ticket open until the link, ISA and runtime checks pass and
each browser role starts on Sentry.

At `d38c365f`, the same architecture checks passed on 945 page
objects and 597 members of the ICU4X archive. The static browser link
exited 101 with 264 ICU4C names in 16 files, and no other link errors.
The sorted list hashes to
`95a210f8afb5a36a2fbe901093477e74634dcca23a27edd01b67f1214b586ba8`.
Verify `SHA256` in `~/.local/share/manganese/arm64-browser-d38c365f`
and compare `unresolved-browser` against `4544237f`. Five builder
symbols, locale canonicalization and two locale keyword conversions
disappeared. No new names appeared. This run predates the currency
symbol change.

At `e984a880` the cross-build verified 945 AArch64 page objects
and 597 node-build objects. The final Crabc link exited 101. The
unresolved set has 262 entries, all ICU4C, from 16 files. Verify
`sha256sum -cs SHA256` in `~/.local/share/manganese/arm64-browser-e984a880`.
Compare `unresolved-browser` with the preceding list using
`LC_ALL=C comm -3 ../arm64-browser-d38c365f/unresolved-browser unresolved-browser`.
Only `LocaleDisplayNames::createInstance` and `ucurr_getName_78`
disappeared. No names appeared. The list hashes to
`a312e788f8f461f7ff2247b300f43f2742343778ac1d0b7495d6fe4e4ba82940`.
This link predates the date and time field substitution.

The [list locale experiment](https://github.com/laputa-systems/manganese/commit/c6ff95b801a2d149e708006a340fab065c6f0f81)
includes the field substitution and uses Vanadium `10a19c53`.
The page and ICU4X checks again counted 945 and 597 AArch64 objects.
The final Crabc link exited 101 with 261 distinct ICU 78 symbols
in 15 files. Relative to `e984a880`, only
`DateTimePatternGenerator::getFieldDisplayName` disappeared from
the unresolved set. `ListFormat.cpp` no longer appears in the
reference list. Moving locale selection to the shared parser leaves
an ICU dependency in `DisplayNames.cpp`. No executable was produced.

Verify `SHA256` in `~/.local/share/manganese/arm64-browser-c6ff95b8`
and compare both `unresolved-browser` and `browser-units.txt` with
`arm64-browser-e984a880`. The sorted symbol list hashes to
`7fcfe6d69b18362eec800a0625a60ea633751d51e95e239d4f9fed26f3ae4ce3`.

### ARM64 page geometry

Use the [runtime preflight](#arm64-runtime-preflight) setup on
Threadripper with the same `ARM64_LIBSTDCXX` and `LADYBIRD_ROOT` as
the page check. For this check only, use the static release from
[Crabc's ARM64 page-size fix](https://github.com/joshuarli/crabc/commit/9e3b3d6cb8670098d07a99885dc77a82e5821e3d).
Set `AURORA_KERNEL_DIST` to the `kernel-aurora` payload in the
[Mac manifest](https://github.com/laputa-systems/mac/blob/main/sources.lock)
for `7.4.0-aurora26`. Its SHA-256 is
`f9c5745e135c3329fb27402781ff3f0cdd1dc22cb297f54b0e90d0b945481a38`.
The extracted `Image` has SHA-256
`2c594f8178a1ad9ca4b30b94fe5ec306170229e24782dfbd9794bbc6d42f1551`.

```sh
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR"
d=$(mktemp -d "$TMPDIR/geometry.XXXXXXXX")
gh release download release-9e3b3d6cb8670098d07a99885dc77a82e5821e3d \
    --repo joshuarli/crabc --pattern crabc-static-aarch64-unknown-linux-musl.tar.xz --dir "$d"
export CRABC_STATIC="$d/crabc-static-aarch64-unknown-linux-musl.tar.xz"
agent-admit --memory-max 1600M -- cpu-slot run --cpus 2 -- \
    sh oracle/harness/engine-page/replay.sh --check-arm64-geometry
```

The [probe](arm_geometry.rs) uses the pinned LibGC memory module
unchanged. The offline cross-build uses the workspace's locked libc
and SHA-256 crates, then links a static AArch64 PIE with 16 KiB
maximum and common page sizes. Run it only on Sentry macOS. The
existing container guest uses 4 KiB pages. The second run boots a
diskless QEMU `virt` guest under HVF with the distributed Aurora
kernel, the probe as its only initramfs file and no network. Require
a post-check digest of the executable from each guest and a clean
Aurora power-down. SSH success alone is insufficient.

| Crabc | Kernel page size | sysconf / getpagesize / LibGC | Result |
|---|---:|---:|---|
| `68c0a7d5` | 4,096 | 4,096 | Passed |
| `68c0a7d5` | 16,384 | 4,096 | Failed before reservation |
| `9e3b3d6c` | 4,096 | 4,096 | Passed |
| `9e3b3d6c` | 16,384 | 16,384 | Passed |

The old control used the runtime preflight archive with the same
probe and linker flags. It failed the `AT_PAGESZ` comparison on
Aurora. The geometry command now rejects that archive at input.
Other commands retain their existing pins. The new executable had
SHA-256 `5d0c6be8aa9a155fee23ba40e34360910c44f89619ed69845eef1b337a454953`
in both guests. The candidate reserved a 32 GiB aligned heap
inside 64 GiB and committed 2 MiB chunks at both usable ends. In
each chunk a 16 KiB block had four resident pages on the first guest
and one on the second. LibGC's `MADV_FREE` retained those pages, as
permitted. A separate `MADV_DONTNEED` left zero resident pages.
The block read back as zero and both adjacent blocks stayed intact.

Both guests also reserved the 4 TiB cage with a 32 GiB guard,
returned a page-aligned allocation and counted 16,384 atomic
increments from two threads. Verify the binaries and the guest
logs (including `qualified/geometry` and both replays) with `sha256sum -c SHA256` in
`~/.local/share/manganese/arm64-geometry-8a5cadff/`.
This exercises memory primitives. The full collector and browser
still need qualification on both kernels.

### Rehearsing an upstream update

The December 27 rehearsal compared the [pin](../wpt/ladybird.rev) with
[495196aa](https://github.com/LadybirdBrowser/ladybird/tree/495196aa4ade6d55b10223dcad6c07cdad18138d)
about 33 hours later. Keep the current pin. Of the 18 patches used
for the [static browser at f9f7ecf8](https://github.com/laputa-systems/manganese/tree/f9f7ecf8/oracle/harness/engine-page), all 18 applied at the
pin and 15 applied at the newer revision. The trial examined source
and manifests only. Successful application says nothing about the
new build, generated bindings, object lifetimes or browser results.

Reproduce against two clean scratch trees. Use
`git diff --no-renames --name-status` between the two revisions.
Apply the following patches in each tree with
`patch -p1 --batch --forward -F0`, recording rejects and continuing
only for this inspection. Use the donor root unless otherwise stated.

1. From this directory use `cookie-site`, `decommit`, `queue`,
   `record`, `services`, `embedded-fonts`, `page-tables`, `skia-cpu`,
   `render-on-host`, `timers`, `page-entropy`, `weak-tokens` and
   `capture-clients`.
2. Use [no-js-jit](../engine-closure/no-js-jit.patch) in
   `Libraries/LibJS/Rust/src`, the Vanadium probe's `client.patch`
   and [interpreter](../engine-wasm/interpreter.patch).
3. Apply `request-client` and `suffix` from this directory.

Repeating with the static browser that trims block margins gave
24/24 at the pin and 20/24 at `495196aa`. For that run, after
`no-js-jit` use `text-imports` and `view-extents` from
[engine-js](../engine-js), then `listener-count` from the
[Vanadium probe](https://github.com/laputa-systems/vanadium/tree/2346f74308377f555acd07e8d1dc9a69fd258d66/tools/libweb-probe).
After `suffix` use `caption`, `margin-trim` and `trim-layout`.
Adding [the local image binding](image.patch) after `services`
gave 25/25 and 21/25. Adding `canvas` and `jpeg` after `image`
gave 27/27 and 23/27. Inserting [frame](frame.patch) after
`request-client` gave 28/28 and 24/28. The newer revision checks image opacity
immediately after deciding whether to retain the source. Patch
only that decision, so the check stays intact.

With [navigator](navigator.patch) after `services`, then
[socket-page](socket-page.patch) and [worker-agent](worker-agent.patch)
between `request-client` and `frame`, the result was 31/31 and 27/31.
Adding [service-message](service-message.patch) after `worker-agent`
gave 32/32 at the pin and 28/32 at `495196aa`. The four conflicts
below remained. Under `LibWeb/Bindings/Rust/src`, `html/message_port.rs`,
`html/port_channel.rs`, `service_worker/messages.rs` and
`service_worker/service_worker.rs` had identical blobs at both revisions.
Count only patches to Ladybird here. Check the separate source additions,
generated files and host changes at build time.

| Rejected patch | What changed | Check at the next update |
|---|---|---|
| [Embedded fonts](embedded-fonts.patch) | Typeface serialization moved to [Rust](https://github.com/LadybirdBrowser/ladybird/blob/495196aa4ade6d55b10223dcad6c07cdad18138d/Libraries/LibGfx/Rust/src/typeface_source.rs#L75). | Carry the embedded backing through the new path. Check both font captures without installed fonts. |
| [Rendering](render-on-host.patch) | The [render clock](https://github.com/LadybirdBrowser/ladybird/blob/495196aa4ade6d55b10223dcad6c07cdad18138d/Libraries/LibWeb/HTML/LocalNavigable.cpp#L3173) now asks Rust whether tests drive it. | Trace the new path before adapting the synchronous guard. Check single-thread rendering, timers, frames and idle turns. |
| [Weak tokens](weak-tokens.patch) | [LibJS](https://github.com/LadybirdBrowser/ladybird/blob/495196aa4ade6d55b10223dcad6c07cdad18138d/Libraries/LibJS/Rust/src/runtime/finalization_registry.rs#L378) clears dead tokens and invalidates its index. | Try removing the local change first. Repeat the [collector tests](#reproduce-the-collector-checks), including moving tokens, before accepting it. |
| [Block margins](trim-layout.patch) | The [upstream layout loop](https://github.com/LadybirdBrowser/ladybird/blob/495196aa4ade6d55b10223dcad6c07cdad18138d/Libraries/LibWeb/Rust/src/layout/block_formatting_context.rs#L8121) can lay out children ahead in columns. | Preserve its fragmentation checks when suppressing lookahead at a trimmed edge. Repeat collapsed and fragmented block tests. |

The diff listed 2,516 paths, including 646 in LibWeb, 162 in LibJS,
146 in LibWebCommon, 68 in the compositor service and seven in
LibGC. Comparing sets of `name@version` in the full Cargo lockfiles
gave 21 additions and 22 removals. These are workspace counts.
Recompute the selected graph, native link inventory and notices
before any upgrade. Repeat the independent lifetime and interface
checks on changed paths and the entire static replay at the new pin.

### Camera and WebRTC clients

[The static overlay](capture-clients.patch) uses Ladybird's `Nobody`
exposure set. The private generator takes the same 788 IDL inputs
as the pinned build. Compare both generated C++ headers byte for byte
before compiling. This preserves the interface numbers shared with
the prebuilt C++ code. The Window exposure list loses 31 entries and
the dedicated worker list loses nine. Removing the Navigator, canvas
and test methods also removes four entries from the host member table.

Removing the ten camera and WebRTC client inputs from the original
link left 14 unresolved symbols. Putting the six immediate callers
in separate function sections left the same 14. Removing the bindings
left 12. The remaining paths included camera discovery, stream cleanup
and an incoming audio thread. The trial removes the device watcher
and denies camera opens before any stream can be created. Even a
rejected promise in the default page client retained the stream's
destructor. The client keeps its virtual slot and asserts if reached,
as it does for microphone recording. Restore that method only with
a supported capture service. The WebRTC helper now stops at the
unsupported channel request before creating a thread.

[The map check](measure.sh) rejects live text from LibCamera, the camera
video source and WebRTC client endpoints. It does not prove the absence
of every internal type or algorithm. The `media` journey tests absence
on a secure loopback origin. It also checks the video element, play
method, audio, media stream, Web Audio, Media Source and decoding
capability bindings. This does not establish playback, recording,
worker execution or hardware access.

The same journey creates an audio and a video element with no source,
then supplies invalid media bytes to both. The static host uses
LibMediaClient's manager for a page without a media server. Each
element must report a source error on the element itself, ready state
zero and network state three, as on Hydrogen. This exercises error
delivery and leaves playback open.

### Unused compositor and media paths

The [static build](archives.sh) recompiles five more [translation
units](objects.jaq) with separate function and data sections. The
linker can then discard unused callers. It no longer needs the
compositor web content client, either render clock endpoint, the
input trace codecs or MediaCapture's MediaStream. [The link check](measure.sh)
rejects live text from any of these five inputs.

Two smaller selections failed to link. Using the original RenderClock
object kept endpoint references. Using the original HTMLCanvasElement
kept a reference to `MediaStream::create`. The compositor web content
server endpoint still has callers. Keep synchronous software playback
and the remaining compositor code together for now.

Against `bdb9d170` the whole browser shrank by 497,032 bytes.
The number of live Ladybird C++ objects fell from 722 to 717 and
their text shrank by 164,815 bytes. All 60 web sample rows matched,
including decoded frame comparisons. This change retires no web API.

### Request clients

The [static patch](request-client.patch) removes the page's clients
for RequestServer. No server supplies a transferable response body,
DNS reply or socket to this page. Manganese still supplies the
response bytes to Fetch and XHR. The [link check](measure.sh) rejects
any RequestServer object or LibRequests object other than Request.cpp.
The latter contributes 5,136 text bytes. A transport handle still has
to stop and release its lease on destruction, even though this host
never hands it a donor request. Removing that last object failed to
link the loader and the handle.

The `socket` journey asks for the unsupported `order` subprotocol. At
`58f20740` the page disconnected. Now the script observes CONNECTING,
then an error and an unclean close with code 1006 and state CLOSED.
Sending while connecting throws InvalidStateError. Sending after
close or while a second socket is closing triggers no extra callback. Closing
the second socket immediately produces just one error and close for
that socket. Only the final HTTP callback reaches the listener.
This checks refusal and continued page service. Removing six native
inputs originally reduced the static file by 613,144 bytes. The
linked shell was byte-identical.

### Dedicated workers

The direct host and Hydrogen both ran the SDK's frame-routing page,
started a worker, exchanged structured messages and closed it. Both
also sent a message to a service worker over a transferred port. The
direct host exposed only pages to CDP in this comparison. Hydrogen
exposed separate worker targets as well.

For the static build, [the worker parent](worker-agent.patch) keeps
a LibWeb port in the document. The [page role](dedicated.rs) drains
it on the same thread. The [browser](dedicated-host.rs) resolves the
script path against the committed document and applies the script
request policy before starting another process from the same binary.
The new role has the same syscall filter and separate memory charge
as a page. It receives the script through a sealed file only after
confinement. LibWeb creates a worker realm, runs the entry script,
clones messages and services timers. A close can interrupt the worker
VM without interrupting a document.

One top-level document can own one live agent. Each direction carries
bounded clone records, up to 4,096 bytes each. At most 16 messages
wait in the browser for a busy worker. A seventeenth waiting message
stops the worker and reports an error to its owner. This limit applies
to the browser queue. The worker can emit at most 16 clone records
in one turn. An overflow discards the batch and fails that worker.
The browser binds each reply
to a command and the worker to a document serial. It never parses
the donor's serialized environment or clone payload. The process is
reaped when the owner terminates it, leaves the document, or closes
the tab. Each outstanding worker command has a ten-second deadline.
This experiment covers classic and module scripts on the local
HTTP origin. Nested workers remain open.

For `--case worker-module`, the [parent](worker-agent.patch) sends
the script type along with the worker settings. The browser checks
the entry and only accepts script dependency requests from a worker
it started as a module. LibWeb loads the checked entry into its
module map with the full URL and requests its imports through the
browser. Each response must have a JavaScript MIME type.

Hydrogen r2, the direct host and Manganese received the same invoice
total over a queued message. The entry retained its query string.
Two imports shared one request and one execution. The three hosts
also reported a worker error for a wrong entry type, a wrong
dependency type and a syntax error.

The [port relay](worker-port.rs) supports one transferred endpoint
over the lifetime of the worker. It retains the original entanglement
in one process and creates a local pair at the destination. Messages
already in the channel travel after the transfer record. This keeps
LibWeb's serialization and delivery rules without opening a socket in
either process. Nested transfers and multiple ports fail. The relay
tag counts toward the same message size limit.

The [worker target](worker-target.rs) belongs to the parent page.
When a matching debugger session requests a pause on startup, the
browser holds the script until the client resumes it. Evaluation uses
the worker's global scope. The `worker-target` journey checks startup,
discovery, evaluation and rejection of a stale session. Compare with
Hydrogen. Use `worker-channel` for a queued message and a live reply
in each direction. Both controls ran both transfers.

The `dedicated` journey checks messages before startup, microtasks,
timers, close, failed loads, message limits and replacement. The static
pool test cancels a pending script, checks its late cookie and verifies
the worker's thread count, memory limits and exit separately from the
parent document.

### Worker requests and service registrations

Run `--case service-retry` through the
[direct control](../engine-host/README.md#how-to-isolate-a-missing-capability)
with `direct_check journey.py --case service-retry`. On Hydrogen,
use a short scratch path under `$HOME/.s` for Chromium's profile
sockets. Set `HYDROGEN` to the r2 package's `chromium` launcher. The
runner checks both executable hashes against the frozen manifest.

```sh
(
    set -eu
    short=$(mktemp -d "$HOME/.s/mn.XXXXXXXX")
    ln -s "$PWD/.work/tmp" "$short/t"
    trap 'unlink "$short/t"; rmdir "$short"' EXIT
    export TMPDIR="$short/t"
    for trial in service-retry service-request service-module worker-fetch; do
        agent-admit --memory-max 1450M --wait 30m -- cpu-slot run --cpus 1 -- \
            unshare -Urn python3 -B oracle/harness/engine-page/journey.py \
            --hydrogen "$HYDROGEN" --case "$trial"
    done
)
```

Both worker roles can make same-origin HTTP GETs from scripts, timers
and message handlers. The browser resolves each request against the
worker script, applies its network and cookie policy and binds the
response to that worker's serial and process. In `worker-fetch`, enable
Network on the dedicated worker and Fetch on its parent. Match the
request IDs, let one request through and block a second. Abort a held
request from a message handler and check the result and late cookie.
In `worker-burst` check delivery of 16 messages, refusal of 17 and
delivery from a new worker after that refusal.

Run [worker_navigation.py](worker_navigation.py) with `--browser`
and the native executable under `cpu-slot run --cpus 2 -- agent-admit
--memory-max 384M --pids-max 128 -- unshare -Urn python3 -B`. For
Hydrogen r2 use `--hydrogen` with the verified launcher, 2 GiB and
a short scratch path. Both workers must echo three messages in order.
Hold the first worker's fetch across `location.replace` and wait for
the original target's destruction before sending its response.
Only a fresh fetch by the second worker may commit the HttpOnly cookie.
On Linux also require native worker PIDs and renderer groups to retire.
An ordinary history-preserving navigation did not destroy the Hydrogen
worker within six seconds. This test covers replacement only.

For `service-request`, pause a `service_worker` target. Enable Fetch in
its own session, resume it and check install, activation, `clients.claim`
and an exchange over a transferred port. Only the first of its two
requests may reach the server. The [message adapter](service-message.rs)
passes a client snapshot to LibWeb. The [worker process](dedicated.rs)
uses LibWeb's own service worker global and extendable events. In
`service-retry`, take `ready` before the first registration and check both
origin errors, a missing script, wrong MIME, invalid syntax and a rejected
install. The failed installation must become redundant. A fresh script
waits on a timer during installation and then answers without claiming
the client. `ready` must still resolve to that same registration.

The [pool check](pool.py) closes the client during a held service worker
request. It checks the process and charge disappear before the server
replies and that no late cookie reaches the browser. A second client
sends 16 messages in one turn and checks all 16 in order through a
transferred port. On overflow the relay keeps the first excess record
to reject the batch and discards any further transfers. The pool check
sends 4,096 messages and verifies worker exit, release of its charge
and continued use of the same page processes.

Run `--case service-module` through both reference browsers and
the embedded host. The script must reject an incorrect MIME type,
a syntax error, a dependency with top-level await and a module
that throws during evaluation. The page keeps its original `ready`
promise. A new module graph imports a shared dependency once,
installs, activates, claims the page and replies with 47 over
a transferred port. Hydrogen and direct Ladybird agreed.

This trial has one worker slot per document. It admits a classic or
module script without a query at its default directory scope on the
local HTTP fixture. Closing or
replacing the document ends the registration. Persistent or shared
registrations, updates, fetch events and background wakeups remain open.

### WebSockets on loopback

The `socket-exchange` journey uses a [local peer](socket_fixture.py).
Hydrogen r2 and the direct Ladybird host both upgraded the request,
echoed text and binary data, reported nine buffered bytes after both
sends and closed cleanly with code 3000 and reason `bye`. The embedded
page originally failed before the request. The private browser now
uses the donor's WebSocket bindings and events with a
[document queue](socket-page.rs) and a [network worker](socket-network.rs).

The browser resolves a path and query against the committed HTTP
document. It checks the origin and restricts the destination to
loopback. The page never gets a stream, a handshake key or the
HttpOnly cookie. The browser starts a fresh `--socket` role with
an already connected stream. Under the network filter this worker
upgrades the connection, handles control frames and sends typed
events. The browser matches sent lengths in order and drops the
worker on abort, document replacement or tab close. The handshake
has ten seconds and a requested close has five seconds.

The test checks the Origin and HttpOnly cookie at the peer, client
masking, ping and pong, a fragmented UTF-8 code point, binary data
and orderly close. It also checks a refused upgrade, refusal before
a second origin sees a request and EOF at the peer when JavaScript
or tab teardown cancels a pending handshake. A batch of 16 sends
including a 4,096-byte message reaches the server. A seventeenth
send or a 4,097-byte message aborts the queued batch. A gateway
close with registered status [1014](https://www.iana.org/assignments/websocket)
round-trips even though script cannot initiate it. At Vanadium
`b640fec3` the same peer close surfaced as 1006.

The page supports one active connection per document. Secure and
remote WebSockets, subprotocols, compression, response cookie writes
and CDP WebSocket events remain open.

### Loupe reader

Run the same generated JavaScript loader and Wasm module used by
[Tansu](https://github.com/joshuarli/tansu/blob/2474e3631de15c7efa524dc161e2a50d5e08d823/extension-loupe/src/defuddle-wasm-client.ts).
Use a clean Tansu checkout at that revision and set `DEFUDDLE_RS_DIR`
to a clean [defuddle-rs checkout](https://github.com/joshuarli/defuddle-rs/tree/d13d3e40f1598fc880f09a31e1a7d821dcd9a0d4).
Set `TANSU` to the absolute path of the Tansu checkout. Use the
`wasm32-unknown-unknown` target on nightly 2026-11-09, wasm-bindgen
0.2.130 (`WASM_BINDGEN`) and Binaryen 133 (`WASM_OPT`). The Linux
musl bindgen archive had SHA-256
`9687f3bb551b9f66f37ed32a40d7913a00f7962db653054e56857bc306c3227f`.
The x86-64 Linux Binaryen archive had SHA-256
`2dc9c7813f5375db93d96ead4b78222fcc3e2677bbb832297af4797782a37489`.

From the [static browser](#static-browser) checkout with the shell
variables and helper above, export those paths and run

```sh
agent-admit --memory-max 3G --wait 30m -- cpu-slot run --cpus 3 -- sh -ec '
    export RUSTUP_TOOLCHAIN=nightly-2026-11-09-x86_64-unknown-linux-musl RUSTC_WRAPPER=kache
    export CARGO_TARGET_DIR="$TMPDIR/defuddle-target" CARGO_BUILD_JOBS="$CPU_SLOT_COUNT"
    export BINARYEN_CORES="$CPU_SLOT_COUNT" RAYON_NUM_THREADS="$CPU_SLOT_COUNT"
    node "$TANSU/scripts/build-defuddle-wasm.mjs"
'
run_page_trial "$p/journey.py" --limits delegated --browser "$browser" \
    --loupe "$TANSU/extension-loupe/.generated/defuddle-wasm"
```

[The fixture](loupe.py) pins both files by length and SHA-256.
It serves the unmodified module and loader on loopback. The test
requires both GETs, eight extractor names in order and every field
from `parse_page`, including the exact HTML and Markdown after
stripping an iframe. Hydrogen r2 and the direct host agreed.
The previous browser received HTTP 200 but rejected the module
as invalid text. Loading the same bytes from memory worked.

[The browser](wasm-response.patch) now selects binary delivery for
an exact `application/wasm` response on the asynchronous GET path.
A duplicate, parameter or other MIME type cannot select it. Other
responses retain UTF-8 checks. The [page](requests.rs) requires
the matching representation and exact length before copying the
sealed bytes into Fetch. The Wasm interpreter still validates the
module. This covers the reader, leaving the extension, other MIME
types and general Wasm conformance open.

### Software canvas and JPEG export

The [canvas adapter](canvas.patch) gives LibWeb's recording code a
local transport. [Vanadium](https://github.com/laputa-systems/vanadium/tree/ff0be386b83ed58e42629be017cfba5658fdd81b/tools/libweb-probe#canvas-replay)
replays the drawing commands on the page thread and keeps a weak
reference to each live surface for display list playback. Readback
uses a new zeroed, fixed-size, non-executable pixel file. Keep these
writable surfaces in the renderer. The browser accepts only sealed
frames. The GPU service and compositor thread remain absent.

Run `--case canvas` for a blank export, translated and clipped drawing,
readback, putImageData, an OffscreenCanvas copy, clear and resize.
The visible drawing must match CSS boxes. A previously copied image
must survive a clear of the original. The direct host and Hydrogen
also passed this journey.

The donor's JPEG encoder differed from Hydrogen r2 on every export
in `--case jpeg`. The static link now uses [the existing Rust encoder](jpeg.rs)
and the sRGB profile from `jpeg-encode`. The renderer supplies
premultiplied BGRA, so applying alpha again would darken translucent
pixels. [The binding](jpeg.patch) uses quality 92 when no valid
quality is supplied. Round valid fractions to the nearest percent.
Only quality 100 uses 4:4:4 sampling. Solid, translucent and patterned
23 by 17 canvases matched Hydrogen byte for byte with each of six
quality arguments. The check hashes the JPEG bytes after base64 decoding,
including metadata. It does not cover general image decoding.

[The link check](measure.sh) requires `libimg_jpeg` and refuses the
native JPEG archive and writer. The previous archive contributed
73 objects with 322,246 bytes of text. The Rust library contributed
two with 23,597 bytes of text. These counts exclude common dependencies.


### Same-origin TrueType fonts

During document commit the static browser accepts an HTTP(S) font
through [Vanadium's font callback](https://github.com/laputa-systems/vanadium/blob/543f7c8d759f1ccbd92daeb0cc401a728d694284/tools/libweb-probe/requests.md#truetype-fonts).
The callback uses kind 4, page protocol destination 5 and network
request code 11. DevTools reports `Font`. The path and query go to the
browser under the current document's authority. The reply carries
only the path and the matching serial. A different origin never
reaches the font callback.

The [browser overlay](css-css-display.patch) requires status 200,
`font/ttf` and the TrueType signature. Encoded and delivered bytes
are each bounded at 4 MiB. Before passing the face to the font decoder,
the renderer [validates and rebuilds its OpenType tables](../../../crates/font-sanitize).
The sanitized output must also fit in 4 MiB.
Redirects, attachments and other font formats are unsupported.
The browser does not grant new access to workers or extension assets.

The renderer requires non-executable memory files. LibCore's default
anonymous file for web fonts lacks that seal. The static build
[retains a private copy](embedded-fonts.patch) of the TrueType bytes
in the typeface backing instead. Skia keeps a reference when glyphs
outlive the face. The IPC encoder refuses this local backing.

Set `AHEM_TTF` to `$VANADIUM/.work/src/wpt/fonts/Ahem.ttf` and run
[css-css-display.py](../wpt/css-css-display.py) with the same
`--ladybird` and `--browser` controls as the DOM probes. The harness
checks the font digest. Four lowercase i glyphs at 32 px must span
128 px, with the face reporting `loaded`, both with and without a
query string. Then run the complete `css/css-display` canary.
The screenshot check still rejects a failed font.

### Child navigation and CSS images

The static facade creates LibWeb's resource loader before style
initialization. It installs no RequestServer client. The page client
ends a navigation the host cannot serve and marks the document as
unsupported. Serializing that document or publishing pixels would
make the harness count a partial page. The same rule applies to
pixels after a missing network image. DOM reads on the parent still
work after a failed image. Removing the element cannot clear either
condition. A new page starts with neither flag.

Use `--case incomplete` for a sandboxed `srcdoc` child and a
background image on a separate page. A separate page declares an unsupported
encoding. The encoding and frame cases must report unsupported, the
image case must load and refuse a screenshot, and a fresh page
afterward must produce a screenshot. Check for just those four
requests in the server log. The [facade test](https://github.com/laputa-systems/vanadium/blob/efb0cdd22be2bc35af97d4dd682fb1c714cc3c4b/tools/libweb-probe/navigation.c#L73)
requires zero published bytes for both full and viewport captures.
It repeats serialization and both captures after removing the iframe
or stylesheet and rejects a title read after close. This tests error handling.

### Desktop emulation

Run `--case emulation` with the static page. A second DevTools
session sets a 1920 by 947 viewport, the user agent, MacIntel,
an en-US language preference, a fr-CA locale and the Los Angeles
time zone. Check the live document, a document-start script, the
parser's inline script and the request headers on navigation.
The test expects the January and July offsets to differ by one
hour. It rejects a negative width and detaches the second session.
Hydrogen and Manganese both restored their initial values in that
check. The browsers start at different viewport sizes. Also check
the WebDriver signal and wait for a timer to observe restoration
and make a request with the original identity before another client
command. Manganese rejects an unknown zone. Hydrogen accepted the
same command in the comparison.

[The browser](emulation.rs) keeps overrides per attachment and
commits them after the page accepts the update. The [static
binding](navigator.patch) reads the selected platform. The
[page settings](requests.rs) update the page viewport and ICU
locale and time zone separately from the navigator's language.
This covers desktop settings at unit scale. Mobile emulation
and arbitrary device scale factors remain open.

### Tinyland window

Start with `--wayland` for a single [window](desktop_linux.rs)
without a debugging listener. Use Ctrl+L to enter a URL and Ctrl+Q
to quit. Add `--user-data-dir=DIR` to persist local storage and
cookies.

For a standalone window, pass `--restore-last-session` together with
`--user-data-dir=DIR` on each launch to save the tab strip on clean exit
and reload it next time. The browser stores URLs, titles, the selected
tab and each history cursor in `DIR/Manganese/Default/Sessions`. It
fetches the selected entry in each tab again. In-memory form values,
scroll positions and JavaScript state do not survive a restart.
Without the flag the window opens blank and leaves the saved tabs alone.
Restore rejects multiple windows, debugger and appliance launches.

Request `--remote-debugging-port=0` explicitly for a loopback CDP
listener. Both forms share the page registry, renderer limits and
browser navigation queue. The browser connects to
`WAYLAND_DISPLAY` and keeps up to two sealed BGRA buffers for release
by the compositor. It handles configure, frame and buffer callbacks
alongside the page commands. The selected page fills the window. The compositor supplies pointer events, wheel movement
and an XKB keymap. Printable keys can include a consumed Shift.
The browser owns [tab shortcuts](#desktop-tab-selection), the seat
clipboard and [download prompts](#document-blob-downloads).

For a focused page, Ctrl+A selects all and Ctrl+C copies plain text.
An empty selection, a password field or a selection over 4096 UTF-8
bytes leaves the previous clipboard alone. Ctrl+V requests up to
4096 bytes from the seat. The browser allows one second for the
transfer and checks the loader and focused top-level control again
before dispatching a cancellable paste. Changing tabs, leaving the
window, pressing another key, clicking or changing the selection
offer cancels a pending read. The page has no direct clipboard grant.

When installed, the system table at
`/usr/share/X11/locale/en_US.UTF-8/Compose` supplies XCompose rules.
The seat must provide a matching dead key or compose key. The pinned
Tinyland US layout has neither. Composed page text is inserted as
one edit. A cancelled sequence inserts nothing. IME preedit and
candidate windows remain open.

After [building the static browser](#reproduce-on-threadripper), use
the XKB data from the [client setup](../../launch/contract/shadowdriver/README.md)
if the host does not supply it under `/usr/share/X11/xkb`. Point
`TINYLAND_XKB_ROOT` at the directory containing `rules` and `symbols`.
The launcher builds Tinyland at `4796621b` and the remote host.
Build the [selection reader](../../../crates/ozone-wayland/examples/selection.rs)
for the installed extension tests in the same private directory.

```sh
tools=$(agent-admit --memory-max 2G --wait 30m -- cpu-slot run --cpus 2 -- sh -ec '
    export CARGO_BUILD_JOBS="$CPU_SLOT_COUNT"
    cd oracle/launch
    python3 -B -c "import launch; print(launch.ensure_compositor().parent)"
')
agent-admit --memory-max 2G --wait 30m -- cpu-slot run --cpus 3 -- sh -ec '
    export CARGO_TARGET_DIR="$TMPDIR/peer-target" RUSTC_WRAPPER=kache CARGO_BUILD_JOBS="$CPU_SLOT_COUNT"
    cargo build --locked --offline --release --target x86_64-unknown-linux-musl -p ozone-wayland --example selection
    cp "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/release/examples/selection" "$1/selection"
' sh "$tools"
run_page_trial "$p/journey.py" --limits delegated --browser "$browser" \
    --tinyland "$tools" "$VANADIUM/.work/src/js-benchmarks/TinySpeedo"
run_page_trial "$p/desktop_text.py" --browser "$browser" --tinyland "$tools"
```

The [text trial](desktop_text.py) needs `TINYLAND_XKB_ROOT` and the
system Compose table. It reads back Unicode using a second Wayland
client, checks cancellation and protected fields, then maps the US
apostrophe key to dead acute in a private copy of the keyboard data.
It checks both a successful composition and an invalid sequence
followed by ordinary typing. CDP observes the page. All input arrives
from the seat.

The remote host uses `MANGANESE_PEER_DESKTOP` for explicit input
through Tinyland. It accepts commands on a private socket. First,
launch twice with no debugger and the same private profile. Enter
the menu address, type an initial, reserve tea and save a receipt.
The second launch must recover the order from local storage and
request its confirmation. On each launch dismiss the first download
with Escape, then confirm a second offer. Compare the original and
restored receipts in the temporary home's Downloads folder. Check
the exact requests, window colors, private modes and clean exits.

In a separate window with CDP, a pickup form checks
a trusted click, key presses, an edit and a wheel event. It fetches
a pickup time using that edit and changes the page color. The same
window then runs the four [TodoMVC applications](#four-todomvc-applications).
For the form and the twelve application states, compare the entire
800 × 600 RGBA compositor frame with the decoded browser screenshot.
Close ten pages while a new paint is pending and open the next one.
A cancelled page call can continue only if the browser or document
has closed. Other errors still stop the run.
On three development runs the frames matched and all twelve application
captures matched the separate headless run.

### Unpacked MV3 extensions

Start the combined browser with `--load-extension=/absolute/dir`
or a comma-separated list of directories. The [loader](extensions_linux.rs)
opens each canonical directory once. It reads a UTF-8 manifest of
at most 64 KiB and regular script files beneath that directory without
following symlinks. A repeated directory, unsupported field, duplicate
manifest field, missing file or excess input fails before DevTools
starts. `Extensions.getExtensions` lists the installed packages.
Unkeyed IDs use the Chromium encoding of the canonical path digest.
The host reuses Graviola from the existing TLS graph for SHA-256.

Give each package a name, version and manifest version 3. For
content scripts, add a nonempty `content_scripts` list. Each group needs
`js`, `matches` and `run_at: "document_start"`. Match an exact HTTP
or HTTPS host across ports with a path of `/*`. Only the final URL
selects the scripts. The default isolated world and an explicit
`ISOLATED` share one slot for that package. `MAIN` runs in the page.
The document has at most 32 world slots. The browser supplies source
and world slots to Vanadium. All document-start scripts together,
including CDP scripts, must fit 128 entries and 1 MiB of UTF-16LE.

* Run `--case extension-labels` for a live label change before the
  page script, a trusted click, separate wrapper and global properties,
  and a redirect off the matched host. Hydrogen r2 and the
  [direct host](../engine-host/README.md#stage-the-actual-browser)
  agreed. The direct host loads its own unpacked extension.
* Run `--case extension-budget` on the embedded host. Check startup
  refusals, inventory, the order of scripts across two isolated worlds
  and a main-world group, and an edit on disk after startup.

### Isolated inspector worlds

`Page.createIsolatedWorld` creates a realm on the current top frame.
[World slots](worlds.rs) used by extensions stay private. A repeated
nonempty name selects the same inspector world in that document.
The 32-slot limit includes both uses. The host refuses universal access.
`Runtime.evaluate` can select a context by number or unique ID and
return a value synchronously. The page can copy dense arrays of
primitive values across this boundary. Retained objects and awaited
results are still limited to the main world.

Use `--case isolated-world` with the combined browser and Hydrogen.
Check the execution context events, wrapper properties and globals,
shared DOM edits across collection, and both old identifiers after
navigation. The direct host's BiDi adapter rejected the sandbox
selection. It could only check the main-world handle.

### Runtime metadata in an isolated world

The loader runs [the extension bootstrap](extension-runtime.js)
once before the first matching isolated script in each package.
It supplies the package's ID, a fresh manifest copy on each call to
`chrome.runtime.getManifest()` and URLs under the same extension
base through `getURL`. An absolute HTTP string becomes a path under
the extension. This operation grants no resource access.

Use `--case extension-runtime` on Manganese and Hydrogen r2. Two
script groups must see the same runtime, even after a script edits
its manifest copy. The page cannot read the isolated ID. Direct
Ladybird uses `moz-extension:` URLs and its own ID format.

### Staged activation over CDP

The appliance stages an unpacked directory named `extension` under
an explicit `--user-data-dir`. When no package list is supplied at
launch, the browser reads this directory at startup if it exists.
The profile can be relative or absolute. Open the staged directory
without following symlinks and keep its canonical native path.
It remains disabled until the browser session calls
`Extensions.loadUnpacked` with that exact canonical path. A native
path outside UTF-8 cannot be named over CDP. It stays disabled and
does not prevent the browser from opening that profile. A command
can also identify an already enabled package from the launch list.
The command cannot open another path, replace the snapshot or
inject a second copy. Subsequent matching documents see the change.
Use `--case extension-install` for the Hydrogen comparison, the
inventory before and after activation and repeated loads. Manganese
also checks refusal of arbitrary and aliased paths.

### Keyed packages

A manifest can supply a base64 public `key`. In that case the
browser hashes the decoded bytes instead of the directory path
and rejects duplicate IDs across the launch list. The key provides
a stable name across installs. It conveys no authority.
`--case extension-key` loads the public key from the extension
suite at `7e3cbdc`. The browser and its isolated script must agree
on `iollcidiekkhoepdpmghaihbjccfkhla`, as on Hydrogen r2.

### Tab discovery for extension actions

Chromium's extension commands take a tab target ID. A page session
has a different ID. Use a `Target.getTargets` or discovery filter
of `[{"type":"tab"}]` to select tabs. Without explicit or inherited
tab discovery the ordinary list keeps its page view. An empty
filter matches nothing. `--case tab-targets` checks distinct IDs,
filtered creation and change events, navigation and tab destruction
against Hydrogen r2. The direct adapter exposes pages only.

### Packaged pages

An unpacked package may declare an `options_page` at its root.
Give the page a plain filename ending in `.html`. A package with
only an options page needs no content scripts. The browser snapshots
the HTML and the JavaScript and CSS files at startup. The renderer
gets the declared document and type-checked assets through browser
requests. It receives no directory handle.

Use `--case extension-options` on Manganese and Hydrogen r2. The
page runs in a `chrome-extension://` origin. A default-deny policy
allows same-origin scripts and styles and data images. No inline
script runs. The [LibURL overlay](extension-origin.patch) and
Vanadium's document check require the expected ID alphabet, no port
and no credentials. The static build runs the overlaid URL library's
release tests. Its standalone entropy object supplies the same host
symbol used in the other standalone checks.

The embedded loader accepts declared documents as browser navigations.
It can read same-origin JavaScript and CSS during initial loading,
including module dependencies. New asset requests after loading,
network loads and arbitrary packaged navigations remain outside this
path. The direct adapter could run the unpacked content script but
could not navigate to an extension document.

### Action popups

A package can declare a root HTML page as `action.default_popup`
and an optional `default_title`. Pass a tab target ID and the installed
extension ID to `Extensions.triggerAction`. The popup gets a separate
page target and stays outside the tab strip. The browser retains the
owner relationship until close. A second popup on the same owner
is refused. Use `--case extension-popup` for the Hydrogen r2 and
Manganese comparison, including closing the popup with its owner.

### Persistent extension settings

The first packaged document preload returns an installer function.
Vanadium's [page bridge](https://github.com/laputa-systems/vanadium/blob/d27a3bbec1f22a43757f1f28c4a1e1bdd934c609/tools/libweb-probe/navigation.rs#L346-L361)
calls that completion value with a private native callback.
The host never publishes the callback on the page global.

A packaged page can request `storage` and use promise-based
`chrome.storage.local.get` with a string, list of strings or object
of defaults. A `set` call writes an object as a single batch.
The single-key `remove` used by Tansu sends a JSON string through
the same settings write channel. This distinguishes deletion from
setting a key to JSON null. The browser decodes the original UTF-16
key and uses the profile's normal removal transaction. Removing a
missing key succeeds without changing the quota. Lists of keys for
removal remain unsupported.
The browser derives the storage area from the committed package
and install location. Its [storage handler](extension-area.rs)
validates the whole update before publishing or persisting it.
This path excludes web origins, content script packages and
extensions without the permission. Read-all, change events and sync
storage remain open.

Use `--case extension-storage` to compare with Hydrogen r2. It
checks packaged module imports, data types, defaults, isolation
and permission denial. The embedded check also fills the quota
and verifies that the last accepted language value survives.

Run [settings.py](settings.py) on Threadripper with the production
`dist/extension-suite` directory from extensions `7e3cbdc` as
`--suite` and a fresh temporary profile. It checks the hashes of
the original HTML, CSS, options module and its imported chunk.
Only the manifest is narrowed to exercise the installed options
page independently. The browser must save `zh-CN`, exit, and show
that language after a new browser opens the profile. Use
`--browser "$browser"` with the same delegated limits as the
journeys. Add `--tinyland "$tools"` for compositor input and
frame checks. Use `--hydrogen "$hydrogen"` for the reference.
Use `--full` to run the [installed suite](#the-installed-suite) on
Hydrogen or Manganese.

### Address field

Press Ctrl+L to show the committed HTTP or HTTPS address in the
window. Typing replaces the selection. Ctrl+A selects all, and
the arrows, Home, End, Delete and Backspace edit the text. Enter
submits through the browser's network policy. Escape cancels.
The first field accepts printable ASCII and complete web URLs.
A red border signals rejected input. There is no search engine
or suggestion list.

Ctrl+C copies the selected address. Ctrl+X clears it once
the selection request is flushed. Ctrl+V selects the first format
available in this order, independent of the peer's offer order.
Prefer `text/plain;charset=utf-8`, then `text/plain`, then `UTF8_STRING`.
Require one to 4,096 bytes of printable ASCII in the resulting
field. Wait for EOF for up to one second without blocking input.
A new keystroke, a selection change or loss of keyboard focus
cancels a pending paste. A failed paste keeps the old text and
blocks Enter until the next edit. The address editor has no
scripting interface. The separate [extension prompt](#copying-subtitles)
only permits writes.

Build the current [remote host](../../launch/remote-host/src/local_drag.rs)
with the [Tinyland tools](#tinyland-window). The private peer's command 8
carries a little-endian 16-bit byte count and UTF-8 text for Tinyland's
clipboard. Compare the selected field before and after copy, cut and
paste. Reject an external multiline offer without navigating, then
paste a different address from the peer and check navigation and
the empty referrer.

The browser draws the field over a retained frame and consumes
input while editing. The page and its screenshot cannot see the
field. Page replacement or a tab switch discards the edit. The
[build script](address_font.rs) uses the workspace's pinned
Vanadium glyph crates to rasterize printable ASCII from the
same SerenitySans font as the page. The browser embeds the
45,695-byte coverage table and reads no desktop fonts at runtime.

Run the [Tinyland check](#tinyland-window). It rejects a file
URL, checks the page saw no keys or request, cancels, types an
HTTP address with a correction and verifies the new pixels,
history entry and empty referrer.

### Desktop tab selection

The browser publishes the selected page to the Wayland window
after a target change. A background navigation leaves the selection
alone. While switching pages the window suppresses input until the
compositor acknowledges the new frame. The Tinyland run checks
`Target.activateTarget`, `Page.bringToFront`, selection on close,
pointer input and the image shown after each switch.

Use Ctrl+T and Ctrl+W to open a blank tab or close the foreground
target. Ctrl+Tab and Ctrl+Shift+Tab cycle through the window's
tabs in strip order. Ctrl+PageDown and Ctrl+PageUp do the same.
Ctrl+1 through Ctrl+8 pick a position and Ctrl+9 selects the last
tab. Ctrl+Shift+E opens the selected tab's extension action when
exactly one enabled extension has a popup. With no eligible action,
two candidates or a popup already open, the shortcut does nothing.
It uses the same tab grant and lifetime as the CDP trigger. Escape
dismisses the current action popup. The browser keeps the key
release even if Control comes up first.

The same Tinyland run exercises these bindings through the
compositor and checks target identities, the visible pixels and
input on both pages. The full Tinyland run of `right_click.py`
also checks a standalone browser without a debugging listener. It
compares the popup with the CDP capture, dismisses it with Escape,
opens it again and clicks Allow Right-Click. Trusted pointer input on
the page checks the change in text selection and cancellation of
the context menu.

### The active tab and extension options

The action grants `activeTab` only to the installed package that
declared it and only on the owner tab. The browser revokes the
grant on a cross-origin navigation. Packaged pages can query
`chrome.tabs.query({active:true,currentWindow:true})` and call
`chrome.runtime.openOptionsPage()`. The result uses a numeric tab
ID. The browser withholds the page title and URL without a grant.
It opens the declared options page or focuses the existing one,
then dismisses a popup that lost its owner selection.

Run `--case extension-action` with and without the grant. Add
`--via-popup` to the [settings](#persistent-extension-settings)
journey to exercise the production popup and its options button
on both sides of a restart. The narrower manifest has no worker,
so the right-click status reads “Unavailable on this page”.
The full Hydrogen control reports “Not active”.

### Messages to an installed worker

A package can declare a `background` with `type: "module"` and one
local `service_worker` entry. The browser snapshots the module with the rest
of the package. A matched isolated world or package page can call
`chrome.runtime.sendMessage(value)`. The worker receives the value
through `chrome.runtime.onMessage`, with the sender's package ID.
A listener can keep the response open with a literal true and call
`sendResponse` later. The fixture uses two different timer delays.

The browser [starts a service process](extension-worker.rs) on the
first message. It waits for the actual install and activation steps.
The process retains its module state across tabs and exits on
browser shutdown or after 30 seconds idle. Each request has a
ten-second reply budget. A failed worker closes its outstanding
channels. The next message can start a new process. The browser
registers routes at document commit, assigns serials per worker
and returns each reply only to the requesting document. The JSON
limit is 4096 UTF-8 bytes. A document may wait on 16 calls. Each
worker has a separate 16-entry queue and 16 pending replies.
Worker imports and direct network access remain unavailable.
[Website senders](#messages-from-websites) have a separate route.
[Named ports](#internal-extension-ports) have a separate lifetime.

An installed module worker can declare one named command for
`Ctrl+Shift+S` in `commands`. Give it a description and a
`suggested_key.default` of `Ctrl+Shift+S`. The parser also accepts
`Command+Shift+S` as the manifest's Mac suggestion. The command
name accepts 1 to 64 ASCII letters, digits, hyphens or underscores.
Only a trusted desktop press on the displayed active page can fire
`chrome.commands.onCommand`. The callback receives the name and the
active tab's ID, window ID and active flag. This grants no URL access.
The first enabled binding consumes the shortcut, including when
its bounded worker queue is full. In that case the event is lost.

Run `journey.py --browser "$browser" --limits delegated --window "$tools" --case extension-tabs`
with the Tinyland tools below. The test checks for an unwanted
worker before activation, then tests an unrelated chord, synthetic
DOM input, duplicate listener registration and tab identity.
In a second session without a debugger, a pending download must
receive the shortcut first. Check the saved bytes and the rendered
worker count before and after a second press.

With the `alarms` permission, a background worker can use
[`chrome.alarms.get`, `create` and `onAlarm`](extension-alarms.js).
The browser holds up to 16 named schedules per extension in memory.
Creating the same name replaces its schedule. A name must be nonempty
and fit in 512 UTF-8 bytes. Supply `delayInMinutes` and optionally
`periodInMinutes`. Each interval must represent a whole number of
milliseconds from 30,000 through 4,294,967,295.

Use `--case worker-alarms` to check the missing grant and a repeating
alarm replaced before the worker goes idle. Only the replacement
should reach the second worker. The scheduler tests advance the clock
through multiple periods and verify that missed occurrences coalesce.
An occurrence is consumed before worker startup. A startup failure
does not retry it. Closing the browser drops all schedules.

Use `--case extension-worker` against Manganese and Hydrogen r2.
Two tabs must receive four matching replies from one service worker
with no page-world exposure. With direct Ladybird use
`--background-page` on the same journey launcher. Its pinned
manifest reader accepts a module background page via
`background.scripts`. The control checks a page global, since the
same host gave no reply with `background.service_worker`.

### Storage in a service worker

The browser gives an installed module access to the same
`chrome.storage.local` area as its package pages when the manifest
admits storage. The browser derives that area at installation.
Each service call runs under the active turn's deadline and
monotonically increasing storage serials.

Use `--case worker-settings` to write from an options page, read
and update in its worker, then read back on the page. Check the
second installation separately and deny storage without permission.
The worker still needs an installed document or a matched content
script to send the first message.

### Message senders

The browser identifies the sending document at enqueue time and
supplies its tab number and top frame ID to the installed worker.
For a popup, the sender includes only the extension ID. The
sender record carries no permission to run code in the tab.

Use `--case extension-sender` for a content script, popup and
options page. Check the real tab ID against the active tab query.
The input includes an unrelated tab ID inside the application data.

### Worker scripting

A worker with the `scripting` permission can ask to execute one
file or one serialized function in a top frame. The package must be
enabled. On each call the browser requires either an `activeTab` grant
for that tab or a matching HTTPS origin in the package's immutable
`host_permissions`. A cross-origin replacement revokes the first grant
and triggers a fresh match for the second. The manifest grant checks
the exact host and effective port. It grants neither access to tab
metadata nor permission to observe requests or read images.

The worker can send 8,192 UTF-8 bytes of serialized function and
arguments. The queue still holds 16 entries. File names and ordinary
messages keep their 4,096-byte cap. File names resolve only against
the package snapshot. The browser reuses a private world for that extension
in the target document, including a world set up at document
start. It returns the result by value. For a JavaScript `Map` this
copies its own enumerable data properties with string keys. The map
entries are internal, so `new Map([['tea', 2]])` produces `{}`.
The `promises` and `extension-scripting` journeys compare the page
and isolated world with Hydrogen r2. The installed Allow Right-Click
file returns an empty map after it restores the page. The native
journey also checks that both paths refuse enumerable accessors
without invoking them, and refuse cycles. Each script changes the
title immediately before returning its map. A getter would change it
again. The static page uses the LibWeb probe's descriptor walk in
`tools/libweb-probe/navigation.rs`. Vanadium's separate `web-page`
interpreter has its own return-value contract.

A top-frame file can also run in the main world with no extension
capabilities. An all-frames
file in an isolated world is accepted only on a page without
child frames. A child makes the whole request fail before the
first script runs. The [Onefile check](#offscreen-archives) exercises
fulfilled promises. Multiple files and injections in child frames
remain open.

Run `--case extension-scripting` on both the combined browser
and Hydrogen. Check denial without an action grant and two
rounds of file and function calls after a user action. The page
must see the title changes and keep its own global. With the
direct host launcher use `--background-scripting`. Direct Ladybird
checks the same two rounds from a background page using the
sending tab and an explicit loopback host permission. The combined
browser also checks that an edited package file cannot replace
the installed copy, and that adding a child prevents a partial
all-frames injection. It refuses universal access under both CDP
spellings. Of the 32 world slots an installed content script
uses one. A failed injection uses none. The check fills the
remaining slots and reopens a named context at the limit.

A script file can end in a promise that sends a message back to
the injecting worker. The worker has to keep serving messages
until evaluation finishes. Injection replies share the bounded
queue for message replies and keep the original deadline and
request serial. The combined browser checks two replies in
reverse order around a missing file. Closing the worker must
cancel its pending call. A late result must leave its successor
able to handle a fresh request.

Use the same production suite and Tinyland inputs as for
`settings.py`. Substitute `right_click.py` and omit `--via-popup`.
Run with `--browser` in both modes. Repeat with `--hydrogen`
alone and with `--hydrogen` plus `--full`.

The component run verifies the pinned asset hashes and strips
types from the original Allow Right-Click module with Node. A
small worker entry connects the module to the suite's two popup
requests. It tracks the module's action state, with no badge UI.
The real popup changes the page's context menu and text selection
policy, closes itself and reads back the new status on reopening.
Toggling again must restore the page's handlers and style. The
browser only honors close from the current packaged popup.
Hydrogen also ran the complete production package. Its full
service worker and manifest still require other browser APIs.

### Worker tab events

`--case extension-tabs` starts an installed module worker and two
content scripts. Both tabs use the same name and location. The worker
gets `tabs.onUpdated` at commit and load and `tabs.onRemoved` on
an individual close. Event tab and window numbers come from the
[registry](notify.patch). A popup is outside the tab strip.
The first tab reads the worker's record after the second tab closes.
A forged status in a runtime message cannot publish a tab event.

The test requires positive IDs, a stable window, single delivery,
listener removal and no title or URL without permission. Hydrogen
r2 passed. The direct Ladybird adapter with `--background-tabs`
reported both title and URL on completion. Keep the check.

For now every enabled worker receives these transitions. There is
no subscription store across worker restarts. Events and runtime
messages use the same bounded queue. If a transition won't fit,
retire the worker to discard stale tab state. Whole-window closure,
filters and fields covered by a host grant remain open.

### Internal extension ports

Use `--case extension-ports` for an unpacked module worker and
`--background-ports` for direct Ladybird. The same name is used in
two content script worlds. Each receives an unsolicited ready
message, then exchanges orders with the worker. Closing one tab
must retire just its connection. The worker closes the other.
Hydrogen r2 and direct Ladybird passed.

`runtime.connect({name})` creates a port for the caller's package.
The [relay](extension-worker.rs) binds it to the document, world
and installed worker. Connect and one-shot calls consume increasing
document serials. Each worker assigns its own serials. Later posts
and disconnects retain the original channel and never carry a
sender tab. The [port implementation](extension-ports.js) rejects
posts after disconnect.

Limit each document and worker to 16 ports with 16 queued messages
per port and at most 4096 UTF-8 bytes per name or JSON value. The
ordinary idle timeout still applies. A worker stop disconnects
the ports. Calls to another extension, frames and native messaging
are outside this implementation.

### Per-tab action state

An enabled package with a declared popup can read and change the
title, badge text and background color for a numbered tab. The
[worker API](extension-badge.js) accepts a hex RGB or RGBA value
or four integer RGBA bytes. The browser keeps state separately for
each package on each target and clears it on document replacement.
A stale ID rejects the promise. A getter returns the configured
title or package name, empty text and transparent black until set.
There is no global setter or browser toolbar badge yet.

Use `--case extension-badge` to set different values from two tabs,
read them back, clear one, navigate and test an unknown tab. Run
`--background-badge` with the direct host for its background page.
Hydrogen r2 and the direct host agree on these transitions.

### Same-document history

The page reports a committed script fragment change separately from
a request to fetch a document. The browser records the change against
the live page. Back and Forward pass the signed distance and expected
address to that page. It checks the destination before traversing.
An entry from a discarded document cannot reuse the live page solely
because the URLs match.

Run [history_traversal.py](history_traversal.py) under `cpu-slot` with
`--hydrogen` and the frozen r2 launcher, then with `--browser` and each
linked executable. Both `location.hash` and `Page.navigate` must create
one entry. Back and Forward must preserve its ID, the loader and a
reference to a DOM node. Each step gets one fragment notification and
one hash change without another GET. This covers browser traversal,
not script-driven traversal or joint history across frames.

The same check holds a response until a redirect wins after
`Page.stopLoading`. The new loader must still own the visible document
after the server releases the response. The canceled URL and its cookie
must be absent from history and cookie storage.

### Keyboard history navigation

Alt+Left and Alt+Right move through the selected tab's history.
F5 and Ctrl+R reload with cache validation. Ctrl+F5 and Ctrl+Shift+R
bypass the cache. The desktop sends the same navigation commands as
DevTools, including the retained history entry ID. The Tinyland
address test compares the actual frame with the tab screenshot,
checks each request, requires a fresh loader and verifies the
history cursor and unchanged entry IDs after each key.

### Worker tab lookup

A worker uses `chrome.tabs.get(id)` to request a single live tab.
The [bridge](extension-worker.rs) binds the request to the installed
package. Popup queries and worker lookups share one serializer.
It includes the tab and window IDs, position, active state and
pin state. The browser checks the current grant before adding the
title and URL. Missing targets and replies larger than the result
limit reject the promise. Action popups have no tab number.

Run `--case extension-lookup` for two tabs, a background lookup,
a closed tab, an unknown ID and a grant. Hydrogen r2 withheld both
fields until the action. Direct Ladybird's `--background-lookup`
returned the URL and title on the first lookup without a grant.
Keep the stricter result.

### Opening an installed dashboard

A module worker can list tabs with `tabs.query({})`, open a tab
with `tabs.create({url, active: true})`, select it with
`tabs.update(id, {active: true})` and focus its window with
`windows.update(id, {focused: true})`. Only exact addresses in
that package's document inventory may open here. The inventory
also lets the worker recognize its own pages in the tab list.
Ordinary pages still require a grant for URL and title. Selection
does not itself move window focus. Reject incomplete results over
the worker message limit.

Run `--case extension-manager` to open a dashboard, then request
it from another tab. Require the same target ID, a live document,
activation, focus and rejection of unknown tabs and windows.
Hydrogen r2 passed. Direct Ladybird with `--background-manager`
exposed sender details before a grant. With explicit tabs access
it opened a moz-extension document but rejected window focus.

### Runtime callbacks

The internal message API accepts an optional callback. When a
listener does not answer, Hydrogen resolves a promise to undefined
or invokes the callback with no arguments and a temporary
`runtime.lastError`. The first microtask can still see that error.
The next task must not. A broken channel or full worker queue is
a delivery failure even for a promise.

Use `--case extension-callback` to overlap a callback and a promise,
exercise an unanswered request through both forms and verify
the error lifetime. Direct Ladybird's `--background-callback`
passed one undefined argument without an error.

### Worker messages to package pages

A worker can call `runtime.sendMessage` to reach its own package
documents. The browser copies the request to listening documents
and takes the first response. The worker remains available for a
nested question while it waits. Each document can answer only its
own pending deliveries. Closing the last recipient immediately
drops even queued replies. A missing recipient rejects the call.

Run the `extension-broadcast` journey for a worker asking a package
page for a price. The page itself asks the same worker before
replying. The Hydrogen and direct host controls exercise that
round trip too.

### ChatGPT Organizer

Run [the component harness](right_click.py) with `--organizer`
and the production suite from extensions `7e3cbdc`. Use the same
`--suite`, browser and optional Tinyland arguments as for Allow
Right-Click. The component includes the production popup, its
right-click status handler, the original dashboard opener and
the dashboard's production HTML, CSS and JavaScript. Package
installation snapshots the `features` tree with the same file
count, byte budget and symlink policy as other assets. Neither
the renderer nor the worker can add a path after installation.

Both activations start from a local page and press the popup's
Open organizer button. Require one dashboard, its stylesheet,
Web Locks and the same target after reopening. In the component
the session request has no listener. The dashboard must report a
closed message port. With `--full` on both browsers,
the suite's own handler reports that it could not reach ChatGPT.
These are offline checks. They do not cover account data or any
changes to chats.

#### Read-only chat fixtures

Add `--full --organizer --chats` to the browser and suite arguments.
[The fixture](organizer.py) uses the installed worker from the same
suite. It fulfills the worker's HTTPS reads through the worker's
own DevTools session. Require three chat links, their icons, the
Work badge and one selected preview. A click on the row must show
one user message and exactly the two remaining assistant messages.
The preview must omit both the placeholder and the empty reply.
Require [128 identical captures](#repeated-page-captures) at 800 × 600
before reopening from the popup. It must select the same dashboard. Run this
in addition to both offline failure checks.

The data is synthetic. Use a private network namespace, with
loopback only. Hydrogen r2 ran the same read checks headlessly.
The paired test also compares Tinyland's displayed frames before
and after a native click. No account, chat mutation or remote
authenticated read is covered.

### Web Locks

Use `journey.py --case web-locks` with the static browser, Hydrogen
or direct Ladybird. The earlier static browser granted two exclusive
locks on the same resource in separate same-origin tabs. Both
controls returned null for the second conditional acquisition.

[The browser](web-locks.rs) arbitrates locks across top-level
documents in the same profile. It derives the origin from the
committed document and scopes each request number to one renderer.
When a renderer closes, its locks and pending requests leave
the queue together. Shared requests respect earlier writers.
The journey checks exclusion, different ports, queued takeover
on close, explicit release, distinct clients, abort and steal.

The experimental table accepts at most 512 entries across the
profile and reserves space for up to two notices per admitted
request in each renderer's 128-notice channel. Worker and remote
frame access remain outside this test.

### HTTP attachments

A top-level navigation in an existing tab can receive one
`Content-Disposition: attachment` on a 200 response.
The [navigation adapter](http-download.patch) keeps the live document
and sends the original bytes to the [download host](downloads.rs).
The browser uses the same destination, byte limits, cancellation
and publication rules as for blob downloads. It rejects duplicate
headers, partial responses, unhandled response policies and attempts
to supply a directory in the chosen name. Subframes and subresources
cannot initiate downloads through this path.

Run [downloads.py](downloads.py) as below. The HTTP checks compare a
binary attachment from a link, a redirect to an HTML attachment with
an extended filename, and denial. The test checks the final response
URL, canceled document request, download events, exact bytes and
continued access to the original document. A debugger navigation
must report the download with its loader and `net::ERR_ABORTED`.
The filename cases cover both `filename` and `filename*` from
[RFC 6266](https://www.rfc-editor.org/rfc/rfc6266.html#section-4.3).

### Document blob downloads

An HTTP or HTTPS page can offer its own blob when LibWeb
processes an anchor with a download name. The renderer keeps
[its own store](blob-local.patch). It has no Ladybird Hub, so
creating a URL no longer allocates a shared buffer for the Hub.
A pending offer retains the blob across revocation. Only the
browser receives a sealed copy and chooses a destination.

The [host](downloads.rs) checks the committed origin, the fixed
directory and the CDP policy. It accepts up to eight offers and
16 MiB per turn. Offers also spend the document's request and
byte budgets. A fresh private file becomes visible under its
final name only after writing succeeds and cancellation loses
the publication race. Under `allow`, Hydrogen replaces an existing
file of the same name. Under `allowAndName` it uses the GUID.
The host never follows the old file's link or a directory symlink.
No caller gets a download path in the renderer.

Use the same limits as the browser journeys. Run
`downloads.py --browser "$browser" --limits delegated` in place of
`journey.py`, or `downloads.py --hydrogen "$hydrogen"` for r2.
Keep `unshare -Urn` and the repository scratch directory. The
harness gives the browser a private `/home/browser/Downloads`.
It compares begin and terminal events with the saved bytes under
both policies, checks immediate revocation, an empty file and
explicit denial. Direct Ladybird's CDP adapter rejects
`Browser.setDownloadBehavior`.

Repeat the five policies and payloads on an intercepted HTTPS
document with a nondefault port. Require the exact blob origin
including the scheme and port. This exercises document handling.
The network tests cover the TLS handshake separately.

Without a CDP listener the [Tinyland window](#tinyland-window)
can present one offer for its active document. The name must fit
on screen in full and use at most 96 printable ASCII bytes, with
no surrounding spaces. Use Ctrl+Shift+S after the prompt appears
to save in `$HOME/Downloads`. Escape, leaving the tab and seven
seconds of inactivity cancel. The browser opens the directory
without following links and creates it with mode 0700 if absent.
Files use mode 0600. A name collision leaves the old file intact
and adds a number before the final extension. No application
opens automatically. The clipboard shortcut cannot approve a save.

The appliance requires a debugging endpoint and follows the CDP
policy. Keep attachment responses, resumable transfers and a
general file picker open.

### HTTP form submissions

Run `journey.py --case post` on Hydrogen r2, direct Ladybird and the
static browser. The first GET fills the cache. The next one reuses
it. A UTF-8 POST updates the order and the next GET must see the
change. Check every byte of a 150,000-byte blob, an empty POST,
a 303 to GET and a 307 which resends a URL-encoded form. The
[standalone window](#tinyland-window) submits that form before
storing its receipt. Restart must not submit the order again.

A document can submit a same-origin HTTP or HTTPS Fetch or XHR body of
up to 1 MiB. The [renderer](requests.rs) sends the reference, a
media type tag and sealed bytes. The [browser](post.patch)
resolves the reference and supplies Origin and Content-Length.
It skips cache reads on POST and invalidates entries and pending
writes for the URL on a successful response or redirect. A
redirect returns a checked Location to Fetch. The next request
gets a new serial and its own CDP events. Multipart data, navigations and worker POSTs remain open.

### File selection and the Shadowdriver transfer

In a Tinyland window, focus an enabled file input in the top-level
HTTP or HTTPS document. Press Ctrl+Shift+U to open the path editor.
Type or paste an absolute path and press Enter. Review the origin
and the complete path, then press Ctrl+Shift+U again to send one file
or Escape to cancel. The prompt expires after seven seconds. The
browser checks the loader and focused control again on confirmation.
The path and origin must fit the banner, and the editor accepts
printable ASCII. File selection uses the same file checks as CDP.
The desktop confirmation grants no access to future requests.

For CDP, give the browser one absolute `MANGANESE_FILE_INPUT` path.
Without it a file read fails. `DOM.setFileInputFiles` accepts a
node ID and that single path. The [browser](upload.patch) opens a
regular file without following symlinks, requires one link and
reads at most 1 MiB. The page receives the filename and sealed
bytes. A connected file control receives a snapshot even if the
browser's file changes later. Multiple selections and directory
input remain open. A [LibCore change](file-types.patch)
keeps `application/octet-stream` for a registered `.bin` file.
Unknown extensions keep an empty MIME type.

Run `uploads.py` with `--browser` inside the same delegated budget
and loopback setup as `journey.py`. It checks grants, invalid
inputs, trusted events and the whole POST. Use `--hydrogen` for
the reference. The direct host lacks `DOM.getDocument`. Add
`--tinyland TOOLS` to the delegated browser run for the standalone
picker and download proof before the CDP checks. The standalone
window has no CDP listener or file grant. It must refuse a clipped
path, cancellation and stale approval, then transfer the exact
150,000 bytes. Download cancellation must leave the existing
`saved.bin` alone and approval must write `saved (1).bin`.

Use `downloads.py --sdk DIR` with the same browser arguments to
exercise the [XSH client](../../launch/contract/shadowdriver/native-files.xsh).
DIR contains `sdk` and `xsh` from the [3.1 image](../../launch/contract/shadowdriver/README.md).
The client selects a file and clicks the upload and download
buttons. The server compares all 150,000 bytes. The client checks
the acknowledgement, download name, matching start and completion
GUID and exact bytes in a private home. Shadowdriver dispatches
[each method on a separate task](https://github.com/joshuarli/shadowdriver/blob/31e59198392509062b42a9a7efaf37a7398b8cd9/src/chromium.rs#L5222-L5269).
Either callback can run first. Require the same nonempty GUID for
every update and exactly one start before accepting the completed
file. The companion `downloads.py` check reads CDP messages in wire
order and rejects progress before the start. This local journey
adds no clause or evidence to the frozen appliance workload.

### Desktop crash recovery

Run [desktop_profile.py](desktop_profile.py) on Threadripper with a short
checkout scratch path in `TMPDIR` (a symlink under `~/.s` works). Use the
desktop XKB and Tinyland tools from the window journeys. Each invocation
creates a disposable profile and two local HTTP origins.

```sh
cpu-slot run --cpus 2 -- agent-admit --memory-max 2G -- unshare -Urn python3 -B oracle/harness/engine-page/desktop_profile.py --hydrogen "$r2"
cpu-slot run --cpus 2 -- agent-admit --memory-max 384M --pids-max 128 -- unshare -Urn python3 -B oracle/harness/engine-page/desktop_profile.py --browser "$browser" --tinyland "$tools"
```

After a clean restart the first origin must recover its cookie, local
storage, IndexedDB record with a typed Blob and cached response. A second
transaction reads back its replacement and queues another read while
holding a Web Lock. The harness kills that launch's process group, checks
that a different origin sees empty stores, then verifies the original
values and lock availability. This tests process interruption on the
host. It does not simulate power loss or qualify a Laputa installation.

Hydrogen r2 passed three times. Waiting for the replacement transaction
to commit before interruption made the final check fail on the changed
record and Blob. Both development builds from the Math.hypot run
(Crabc `de07b0c5014c`, musl `c81a748e32c1`) failed on the first write.
Ladybird's IndexedDB open algorithm reports “The databases can't be
reached” when it cannot obtain a client. The page also lacks `caches`
even though it reports a secure context. Check realm creation and the
browser's storage services separately. This standalone reproduction
remains outside the passing journey count.

### Ladybird storage controls

[upstream_storage_linux.sh](upstream_storage_linux.sh) builds the unmodified
LibWebView stores and their LibTest suites from a donor tree. Use the
[prebuilt donor](../engine-closure/README.md) at
`1f8ec02e2e85d75e49e53f60400306f667f28ce9`, then the separate
`495196aa4ade6d55b10223dcad6c07cdad18138d` checkout with its own
dynamic dependencies. On Threadripper, set `PIN` and `REFRESH` to their
absolute paths. Keep test databases in checkout scratch.

```sh
set -eu
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR"
for tree in "$PIN" "$REFRESH"; do
    LADYBIRD_ROOT="$tree" agent-admit --memory-max 3G --wait 30m -- \
        cpu-slot run --cpus 2 -- sh oracle/harness/engine-page/upstream_storage_linux.sh
done
```

Both trees passed the same six IndexedDB, 20 service worker store and
14 Cache Storage cases. The 14 compiled sources were identical. The
sorted case names hashed to
`aa5552cc79eab760acf7523fe915436f5ae2cfaeeec9122238277400565db5f0`.
Removing a completed case or substituting a duplicate failed the check.
The dynamic libraries and SQLite are reference inputs only. Their
hashes identify the local builds used for comparison.

The separate [IndexedDB backend](https://github.com/LadybirdBrowser/ladybird/tree/1f8ec02e2e85d75e49e53f60400306f667f28ce9/Libraries/LibWebCommon/Rust/src/indexed_db/backend)
exercised both stores using typed requests and decoded events. To
repeat the process restart test on Threadripper, keep the same two
trees, add `$HOME/.cargo/bin` to `PATH` and run the following.

```sh
export PIN REFRESH
receipt="$HOME/.local/share/manganese/indexed-db-53f9f37f"
agent-admit --memory-max 3G --wait 30m -- cpu-slot run --cpus 2 -- \
    unshare -Urn prlimit --core=0:0 -- sh "$receipt/reproduce.sh"
```

The first process committed different bytes under two storage keys
with identical database, store and record names. It aborted an insert
and rejected a lower database version. A second process committed an
update under the second key and read back its own pending overwrite
under the first. After killing that process, a third reopened the last
committed values. Both same-build runs and both upgrade and rollback
directions produced the same transcript of 58 typed requests and 39 event
batches. Committing the overwrite first made the check detect it in
both directions.

Reuse the upstream transaction backend when connecting the client.
The test uses opaque byte values, explicit keys and the upstream
SQLite schema. It does not exercise renderer identity, structured
cloning, Blob files or Chromium's LevelDB format. Keep
[profile interchange](../../../docs/appliance-contract.md) and the
three-launch desktop witness as separate requirements.

### Persistent storage across origins and extensions

Run [storage_reopen.py](storage_reopen.py) with the same limits and
launcher as [worker_navigation.py](worker_navigation.py). Each run
keeps two loopback origins and the unpacked installation paths fixed
for three browser starts on one private profile. The first start
writes 19 values of 256 Ki UTF-16 units to the first origin and
attempts an oversized replacement. The original value must survive
both the exception and shutdown. A sibling must see it too.

On the second start, deleting one value must free enough quota for
the previously refused replacement. Clear that area and remove a
setting from one extension. The third start checks that both removals
persist, the unrelated origin and second extension keep their own
values for the same key, and a package without storage permission
still has no storage API. Native runs also check for leftover page
groups after each browser exits.

### Tab session storage

Run `journey.py --case session-storage` with Hydrogen r2, direct
Ladybird and the combined build. A parser script reads the tab's
order before evaluation. The check crosses a same-origin document
replacement and a second port, returns to both origins and opens
fresh tabs after close. It compares reads, writes, property keys,
removal and clear with the independent localStorage value.

The [host](session.patch) keeps a store per top-level tab.
The current HTTP or HTTPS document supplies the origin through
the browser's committed URL. The page can select the storage
area but cannot name a tab or origin. Both areas share a checked
operation serial and sealed UTF-16 payload rules. Session data
stays out of the profile. One tab holds at most 5 Mi UTF-16 code
units and 16,384 entries across its origins. Opener copies, event
delivery and crash restoration remain open.

### HTTPS documents

The top-level URL comes from the browser after navigation. The
[page adapter](requests.rs) installs a canonical HTTPS origin before
parsing. This enables same-origin resources and submissions. HTTP
pages still require loopback and unsupported response policies still
block delivery.

Run `journey.py --case https` to serve the menu and accept a POST
through CDP Fetch interception. After trusted input, require a 201
response and a same-origin GET to the receipt. Check that
`location.assign` adds a history entry and `location.replace` replaces
it. Each new document must see the previous URL as its referrer,
a secure context and the Secure cookie. A property from the old
window must be absent. Both Hydrogen r2 and the static browser
passed. The direct adapter rejects Fetch.enable. This check has
no TLS peer.

The [transport tests](secure.patch) use a separate TLS server and
the existing test certificate policy. In the staged browser unit
tests run `network::transport::tests::negotiate_verified_https`.
It compares the binary POST over HTTP/1.1 and HTTP/2, including a
submission on the reused HTTP/2 connection. A failed submission
does not redial and resend. The server test's extra trust anchor
and fixed verification time stay in the test process. The browser
continues to use its ordinary certificate policy. Live sites and
HTTPS child and worker integration remain unqualified.

### Messages from websites

An exact `externally_connectable.matches` entry for an HTTP or
HTTPS host lets a top-level page send JSON to a module worker.
The [browser](extensions_linux.rs) selects allowed destinations
using the final document URL. A [page installer](extension-send.js)
adds `chrome.runtime.sendMessage` before parsing, with no package
ID, extension storage or tab APIs. Send an extension ID and a
message, with an optional reply callback. The ID and message share
a 4096-byte budget.

The [mailbox](extension-worker.rs) checks the destination and
serial for each call. It supplies the committed address, at most
4096 bytes, and the actual sending tab. The worker receives
`onMessageExternal`, separately from internal messages. A missing
destination closes only its reply channel. External ports, frames
and extension-to-extension messages remain open.

Run `journey.py --case extension-external` to check two tabs,
callback and promise delivery, a missing destination, caller
identity and an unmatched host. Hydrogen r2 agreed. The direct
Ladybird control had no sender API in either background mode,
including `--background-external`.

### Observing outgoing requests

A worker with `webRequest` and an exact HTTP or HTTPS host in
`host_permissions` can observe same-origin page Fetch and XHR
requests. [Navigation](headers.patch) queues an event on a network
attempt, after interception and cache hits. It reports the tab,
top-level frame, URL, initiator, method, time and request ID.
The [worker listener](extension-request.js) filters by tab,
resource type and exact host with a path or path prefix. Only
listeners requesting `requestHeaders` receive fields. Even with
`extraHeaders`, the list covers Accept, Accept-Encoding, Content-Type,
Origin, User-Agent and Fetch metadata. Cookies, authorization and
storage are unavailable through this event.

The event has a 4096-byte budget and no reply channel. It reports
the attempt before the network exchange. It cannot establish
delivery to the server. Run `journey.py --case extension-headers`
for POSTs on two hosts, path filtering, distinct request IDs and
removal. Hydrogen r2 and direct Ladybird's background page
(`--background-headers`) agreed. Its module worker did not
complete the exchange.

### The installed suite

Use `right_click.py --current --browser "$BROWSER" --suite "$SUITE"`
for the unmodified `dist/extension-suite` from extensions
`a5b5f69efcd90f696fd86ac4b342ebaf99777c0f`. Run the headless probe
on isolated loopback under the delegated browser limits. It checks
the exact tree and all 30 digests before startup, then queries the
installed inventory. Only the exact optional declaration
`["https://*/*"]` is recognized. The loader reports it as withheld
and adds nothing to the script or request hosts. See
[optional HTTPS access](#optional-https-access) for consent and
revocation. The published Crabc browser rejects this manifest
before DevTools starts.

The [installed Allow Right-Click check](right_click.py) asks the
worker to change the title of a page that blocks selection and
cancels a context menu event. The browser must reject that request
before activation. The real popup must enable selection, prevent
cancellation and let the same script change the title. The test
terminates the worker and checks that another worker with fresh
globals can report the tab state and undo the change. It repeats the
sequence after a restart with the same profile. The page and the
script's isolated world must keep separate globals throughout.

Add `--tinyland "$TOOLS"` for the [desktop check](desktop_extension.py).
This part launches without a debugger. Keyboard and pointer input
open the popup and activate its control. Escape returns focus to the
page. Check the selected tab and its same-origin sibling before and
after restoring both. The page dispatches the cancelable DOM event
from a click handler. This does not exercise a physical secondary
mouse button.

Reconstruct the pinned distribution from the extensions checkout
without changing its working tree or running a build tool. The
[extraction script](current_suite.py) checks the source asset digest
and `install_current` checks all 30 paths and file digests.

```sh
export TMPDIR="$PWD/.work/tmp"
SUITE="$TMPDIR/extension-suite-a5b5f69e"
python3 -B oracle/harness/engine-page/current_suite.py "$HOME/repos/extensions" "$SUITE"
cpu-slot run --cpus 2 -- agent-admit --memory-max 384M --pids-max 128 --wait 30m -- \
    unshare -Urn python3 -B oracle/harness/engine-page/right_click.py \
    --current --suite "$SUITE" --browser "$BROWSER"
cpu-slot run --cpus 2 -- agent-admit --memory-max 384M --pids-max 128 --wait 30m -- \
    unshare -Urn python3 -B oracle/harness/engine-page/transcript.py \
    --current --suite "$SUITE" --browser "$BROWSER"
```

Use a new destination for each extraction. In the headless Manganese
run, the [transcript test](transcript.py) compares the outgoing
`Origin` and `Referer` on the same synthetic watch page with and
without the installed package. Only `/youtubei/probe` should receive
the rule's pair. `/youtubei-other/probe` and `/unrelated/probe` retain
the original watch page as referrer and no origin. The harness
fulfills all three requests at the interception point. Run
`journey.py --case extension-rules` for separate server receipts on
loopback and `--case extension-headers` for POST listener removal.
These checks leave exact-package delivery and live rule revocation
open.

Run [package_wasm.py](package_wasm.py) with `--suite` pointing to
`a5b5f69e` and `--browser` pointing to the static binary under
the delegated journey limits. The reduced package uses the suite's
exact `defuddle_wasm_bg.wasm`. Its module worker calls `list_extractors`
and checks a fixed list of eight names recorded with Node v26.14.0.
Reproduce that control with `node run/list.cjs "$SUITE/defuddle_wasm_bg.wasm"`
in `~/.local/share/manganese/worker-policy-5689132`. The test
also requires the script and object violation events and visible
fallback content. It then installs the unchanged suite, requests
subtitles over its normal external interface and uses the debugger
to run the same export in that worker. This checks the worker's
package access and execution policy. The Tansu save workflow still
needs its own test.

The browser passes the manifest's Wasm decision to `lb_run_extension`
before the preload runs. Tag 86 restricts scripts to self. Tag 158
adds only `wasm-unsafe-eval`. Neither permits string evaluation.
Only a package with a worker, a document and the exact Wasm policy
can expose root-level Wasm files to that worker. The loader snapshots
them within the existing package budget. The browser checks that
the package remains enabled before replying with `application/wasm`.
Package documents keep their stricter built-in policy.

Run [suite_worker.py](suite_worker.py) with the same browser and suite.
It uses one disposable profile for two launches. Allow time for the
package's real 30-second alarm. The debugger watches registration,
checks the eight event subscriptions, reads the schedule and retires
the worker. Each retirement must leave a dead session and exactly one
destruction event. The test requires a single service worker target
for each generation, including after two consecutive subtitle requests.

```sh
cpu-slot run --cpus 2 -- agent-admit --memory-max 384M --pids-max 128 --wait 30m -- \
    unshare -Urn python3 -B oracle/harness/engine-page/suite_worker.py \
    --browser "$BROWSER" --suite "$SUITE"
```

The recording at the YouTube origin can request its own subtitles.
Another origin has no sender API and a cross-tab request is denied.
After the first eviction a message must start the next worker without
changing the alarm. After the second, wait for a new registration
before sending any message. The Tansu import timer must advance by
one minute. On relaunch, verify a fresh schedule and actual subtitle
delivery. The fixture has no Tansu account and imports no live data.

The following checks use the earlier distribution at `7e3cbdc`.
The [loader](extensions_linux.rs) reads the suite's descriptive
fields, checks its minimum major against the browser product and
decodes each declared PNG (at most 256 KiB) at its declared size.
It accepts the package's extension-page script and object policy. The renderer
keeps its stricter built-in policy. Notifications use the decoded snapshot.

Run [right_click.py](right_click.py) with `--full`, then with
`--full --organizer`. Run [settings.py](settings.py) with
`--full --via-popup`. Use the same browser, suite directory and
optional Tinyland argument as for the component tests. The loader
in the tests copies the distribution without generated metadata.
It checks the manifest, worker and enabled rule against extensions
`7e3cbdc` as well as the exercised UI assets. Neither the manifest
nor scripts are rewritten for these checks. Hydrogen r2 and the
static browser agreed on the right-click toggle, the dashboard's
offline error, its reuse and the saved language after restart.
The direct host adapter lacks active-tab metadata at popup discovery.

The full [right-click test](right_click.py) marks the installed
worker's global object, closes its target after enabling the action
and requires the next popup to report the action still on. The
worker must disappear before that popup opens. Its replacement must
have fresh globals and be able to turn the action off. In Manganese
the close detaches the debugger, retires the old session and forces
a new target ID. For Hydrogen r2, detach the debugger before closing.
Leaving it attached produces an inspector crash event on that build.
Hydrogen can reuse the target ID, so check the absence and the lost
marker independently on both browsers.

The [static rule reader](request-rules.rs) supports one enabled
resource and one XHR rule. Its paired Origin and Referer must name
the destination origin and its root. A host permission and an
anchored host with a literal path prefix are required. The browser
limits matches to same-origin requests. The network process derives
Origin from the destination. Modified GETs bypass the shared cache.
`journey.py --case extension-rules` checks mixed case, an adjacent
path and a different host against a local HTTP server. Hydrogen
agreed. The direct host left the headers unchanged.

The manifest records requested permissions. The browser reports
withheld permissions on stderr after endpoint discovery. Cookie
access remains withheld. Isolated scripts need [consent for each
copy](#copying-subtitles). Only a worker with
[packaged icons](#extension-notifications) can use its notification
grant. Unknown permissions and duplicate grants fail installation. `--case extension-budget`
checks the distinction along with unsupported policies and icons.
See [offscreen archives](#offscreen-archives) for installed page capture.

### Optional HTTPS access

The extension page and module worker support `chrome.permissions.contains`
and `remove` for a single origin. Only the foreground extension page
can request access. Accept either `https://*/*` or an exact DNS host
such as `https://notes.example/*`. The browser starts each session
with no optional grants and consumes one recent Tinyland button or
keyboard activation per request. Its own banner shows the extension
ID and the full pattern or **ALL HTTPS SITES**. Press Ctrl+Shift+G
after presentation to approve, or Esc to deny. A missing or clipped
prompt, a change of tab, removal and seven seconds without an answer
all deny access.

The browser uses Ladybird's LibWebCommon match-pattern set to check
each worker read. A grant allows a credential-free HTTPS GET of JSON.
It gives no tab visibility, injection, PNG, cookie or header rights.
An exact grant applies to the named host across ports. Removing the
wildcard also removes the exact grants. Removing a single site cannot
exclude it from an outstanding wildcard grant. Revocation invalidates
a pending read even if the same site is granted again before the reply.
Tab and worker replacement preserve the session's current state.
Quitting the browser drops all optional grants.

Rebuild both peers with the Vanadium revision in [vanadium.rev](vanadium.rev).
The musl browser and its unit tests use the same match-pattern library
via the page response file in `MANGANESE_MUSL_PAGE`. The Crabc linker
supplies the page library separately. Use the installed suite above,
the [Tinyland tools](#tinyland-window) and `TINYLAND_XKB_ROOT`.

```sh
cpu-slot run --cpus 2 -- agent-admit --memory-max 384M --pids-max 128 --wait 30m -- \
    unshare -Urn python3 -B oracle/harness/engine-page/optional_hosts.py \
    --browser "$BROWSER" --suite "$SUITE" --tinyland "$tools"
```

Repeat without `--tinyland "$tools"` for the headless denial control.
The [test](optional_hosts.py) uses an installed fixture for a held
worker response, worker eviction and browser restart. It also uses the
unchanged Tansu settings checkbox for denial, consent and revocation.
The debugger observes state and supplies synthetic responses. All
approvals come through the compositor. These checks use no live sites.

### Offscreen archives

Run `journey.py --case extension-offscreen`. The installed worker
can discover, create and close one hidden BLOBS document per
package. The host verifies the grant and the page in its package
snapshot. The page runs in a separate renderer without a tab.
The worker can exchange messages with that page, close it and
start again.

Use [downloads.py](downloads.py) with the browser and limits from
[document blob downloads](#document-blob-downloads). Run once
with `--extension` and once with `--onefile "$suite"`, where
`$suite` is the distribution from [the installed suite](#the-installed-suite).
The second test pairs a test worker with the original Onefile
offscreen document and module. It transfers an ArrayBuffer and
reply port, releases the blob and checks that the closed client ID
no longer resolves. The browser supplies the window identity and
the worker URL. A pending message stays bound to the original
recipient. The clone can carry up to 16 MiB to that window.

For `downloads.download`, the host checks the extension origin,
permission, file name and browser download policy. The owning
document resolves the blob and returns the sealed bytes. The
browser alone writes the file. The default extension collision
policy tries the requested name and then up to 100 numbered
names, each with an atomic no-replace operation. Page downloads
keep their existing replacement semantics.

Each worker test saves two files with distinct names and checks
150,000 bytes per file. Hydrogen r2 returns an ID for a revoked
blob and later reports interruption. The static browser rejects
the request and also checks denial by browser policy. Neither
case changes the files. The direct adapter lacks download policy
control.

Use `--capture "$suite"` separately to exercise the unchanged popup
and worker. Inspect both the HTML and the ZIP directory, metadata,
CRC and PNG bytes. The fixture with a damaged image checksum
tests preservation. The control image must also decode. Hydrogen
r2 and the static browser saved both files, 5,772 and 5,775
bytes. The direct adapter lacks download policy control. The
worker now receives nested results and fulfilled promises from
injected code. Pending results have a dedicated recipient. Calls
from the offscreen document stay bound to their owning worker.

With Tinyland, repeat both captures without CDP. Open the installed
popup with Ctrl+Shift+E and click its capture action. The browser
shows the extension and suggested filename on the selected tab. It
can queue the request while the popup closes. Only a presented
prompt accepts Ctrl+Shift+S. Escape must leave Downloads absent.
On approval verify the same archive contents and integrity checks
as above. The browser resolves the worker's request after saving.
Closing the offscreen document, losing the worker reply channel or
navigating the tab cancels the pending save. Large page capture
remains open.

One window session covers the interruptions in order. Deny a first
save, then request another and kill the worker's process while its
prompt is visible. The prompt must close and the offscreen renderer
must exit. Only the page's renderer group may remain. A late approval
must save nothing. The next request starts a new worker and writes
exactly one archive. Find the worker by its renderer group, the only
one that outlives the blank page's navigation.

The browser treats input on an idle worker socket as its exit. It
watches during waits for a prompt, timer or message and then drops
the worker's reply channels.

### Reading a video transcript

Run [transcript.py](transcript.py) with the full `--suite` path,
`--browser` and optionally `--tinyland`. Add `--current` to check
and install the exact `a5b5f69e` distribution instead of `7e3cbdc`.
Use `--hydrogen` in place of `--browser` for the r2 control.
Serve a local two-line transcript
through a paused HTTPS navigation. The document asks the installed
worker for Markdown and SRT over the external messaging interface.
No popup opens. A request naming another tab must fail. Compare the
entire successful replies, including the source, times, Unicode,
line breaks and end time. Check the presented frame under Tinyland.

The unmodified worker sends a 4,086-character function before
arguments and the call wrapper. With only the larger source limit,
both formats worked after opening the action popup and failed
without it. With the manifest grant both formats matched Hydrogen r2
without the popup. This checks the page extraction path. It does
not play video, contact YouTube or request captions from a service.

### Extension notifications

The same transcript journey opens a local YouTube menu without
a video ID. Compare the installed worker's exact error to Hydrogen
r2. In Tinyland compare the banner it draws to the expected title
and error text, then replace it with a different message. Check
that a click dismisses the banner without reaching the page,
the replacement expires after five seconds and the same click
reaches the page once the banner is gone. The page screenshot
must exclude browser UI.

Only installed workers with the notifications permission and
a packaged manifest icon receive [the API](extension-notifications.js).
`chrome.notifications.create` takes one basic request with a
title, message and packaged icon URL. The two single lines allow
128 and 1,024 UTF-8 bytes respectively. The browser checks the
icon against that worker's manifest and assigns a string ID.
Unsupported types, malformed lines and unlisted icons must
fail without consuming an ID.

The browser shows one banner with the package ID and a 32×32 icon.
It uses the address field's glyphs and clips at the window edge.
To reproduce the expected icon crop, decode `icons/128.png` to RGBA
with libpng. Sample pixel (2, 2) in each 4×4 block. Composite over
RGB (216, 235, 247) in the upper half and (248, 248, 248) below,
rounding each channel to the nearest byte. Hash the opaque RGBA
rows from top to bottom. Compare with the presented frame at (12, 26).
For the installed suite compare both text bands against the fixed
hashes in [transcript.py](transcript.py). Each band is 744 × 24
opaque RGBA pixels beginning at x = 56. The title starts at y = 10
and includes the extension ID. The message starts at y = 52.
To reproduce the references independently, verify `sha256sum -cs SHA256`
in `~/.local/share/manganese/clipboard-9cc8187b`, then copy
`expected.rs` and the address glyph atlas `address.gray` from there
into an empty scratch directory. Run `rustc --edition 2024 expected.rs`,
`./expected address.gray` and `sha256sum title failure success`.
The reference paints the three literal strings from the glyphs.

Headless mode validates and
acknowledges the request without opening a window. No system
notification service is involved.

### Copying subtitles

The transcript journey returns to the video and asks the installed
worker to copy the SRT text. The reference browser reports the
same success label. In Tinyland dismiss an initial request with
Escape and verify that the previous selection is intact. Repeat
with a second window taking keyboard focus. Read the selection only
after dismissal because the reader itself takes focus. Then
approve the actual copy with Ctrl+Shift+C. A second
Wayland client reads the selection through a pipe. Compare every
byte, including the timestamps, UTF-8 and final newline.

Wait for the success notification to replace the prompt. Dismiss
it and compare the video page with the presented frame. Wait for
the extension to remove its progress overlay and compare both
frames with the original video. The first copy schedules removal
after 1.8 seconds and could otherwise remove the next overlay. Start
another copy and close the worker while the prompt is visible.
Once the worker has detached, pause the progress indicator's pulse
and wait for the pause to take effect. The extension leaves that
animation running after termination. Compare the entire presented
frame with the browser screenshot, including the stationary indicator.
Require the prompt to disappear, the request to reject and a late
approval to leave the second client's marker intact. On the same
page request another copy. Require a different worker, a new prompt,
exact bytes after approval and the success message. After the
transcript tab closes, require the original blank tab on screen
before sending `Browser.close`. Otherwise Tinyland can exit while
the remote host is still reading the final update. Keep treating
a truncated message or a nonzero exit as a failure.

A package needs both `scripting` and `clipboardWrite`. Its isolated
script can request a plain text write on an HTTPS page. The
browser checks the world against that installation and accepts
only the foreground document. A single prompt shows the extension
ID and byte count. The keyboard shortcut requires a presented
frame. An unanswered request expires after seven seconds. The
prompt requires a unique pending injection in that world and holds
a weak reference to its reply channel. Losing the recipient cancels
approval. Closing the document drops its reply channel. Headless mode refuses the
write. No clipboard read is granted.

The text must fit in a single 4,096-byte pipe write. Only tab, CR
and LF may appear as control characters. The browser owns the
selection and the script receives no Wayland object.

### Browsing a signed-out GitHub repository

[github.py](github.py) replays the public [octocat tree](https://github.com/octocat/Hello-World)
and its README at their original HTTPS URLs in an isolated network
namespace. The Threadripper recording is in
`~/.local/share/manganese/signed-out/github-octocat`. The script pins
the manifest digest and checks all 144 bodies by SHA-256 before launch.
The manifest lists a digest, MIME type and URL per tab-separated row.
The file URL has both HTML and JSON representations. The bodies are
unchanged. Fetch supplies status 200, content types and the asset
CDN's cross-origin allowance. This does not test live transport or
replay the full response headers.

Use the same short scratch path, checkout variables, XKB data and
Tinyland tools as for Hacker News. Keep the signed-out recording local.

```sh
recording="$HOME/.local/share/manganese/signed-out/github-octocat"
replay=oracle/harness/engine-page/github.py
cpu-slot run --cpus 2 -- agent-admit --memory-max 2G --wait 10m -- \
    unshare -Urn python3 -B "$replay" "$recording" --hydrogen "$HYDROGEN"
cpu-slot run --cpus 2 -- agent-admit --memory-max 384M --pids-max 128 --wait 10m -- \
    unshare -Urn python3 -B "$replay" "$recording" --browser "$BROWSER" --tinyland "$TOOLS"
```

Hydrogen r2 clicked README, exposed `Hello World!` on line one and
returned to the same history entry. It requested 79 scripts and 23
stylesheets. Removing the recorded file responses failed the click.
Hydrogen blocks telemetry pings before interception. Unrecorded
requests and failed page resources remain failures.

Crabc `de07b0c5014c` and musl `c81a748e32c1` passed the visible
interaction with Tinyland input and Alt+Left. Both produced the same
reviewed tree, code and restored tree frames. Both still exit 1.
Neither requested scripts or stylesheets, and all 29 image attempts
failed with `ERR_BLOCKED_BY_CLIENT`. The [image policy](blocked-image.patch)
refuses off-origin images even when intercepted. Keep that control intact.
The exposed desktop lacks GitHub's styling. A separate script-only
`history.back()` attempt on Crabc stayed on the file. The desktop shortcut
does not establish script traversal.

At O1 the owner repeats the tree, file and Back interaction while
signed in, checking the code text, restored location and account state.
No account or session material belongs in the recording.

### Browsing a signed-out Hacker News thread

[Replay](hacker_news.py) the six recorded response bodies from
`https://news.ycombinator.com/item?id=8863` on loopback. The Threadripper
copy is in `~/.local/share/manganese/signed-out/hn-8863`. The script
pins each response by digest, including the query-bearing script and
stylesheet. A new live page may differ. Keep the original HTML and
resource URLs intact. Fail if any recorded path goes unrequested or an
unexpected path appears. No extension or live account is involved.

Use the short Chromium profile path from
[the worker control](#worker-requests-and-service-registrations) for
Hydrogen r2. Use checkout scratch for the native run.

```sh
recording="$HOME/.local/share/manganese/signed-out/hn-8863"
replay=oracle/harness/engine-page/hacker_news.py
agent-admit --memory-max 1450M --wait 10m -- cpu-slot run --cpus 1 -- \
    unshare -Urn python3 -B "$replay" "$recording" --hydrogen "$HYDROGEN"
cpu-slot run --cpus 2 --timeout 750s -- agent-admit --memory-max 384M \
    --pids-max 128 --wait 10m -- unshare -Urn python3 -B "$replay" "$recording" --browser "$BROWSER"
```

Append `--tinyland "$tools"` to the native command with the desktop
tools and `TINYLAND_XKB_ROOT` used by the journey suite. Tinyland sends
both clicks. Compare the entire 800×600 RGBA output with the reviewed
frames, including the logo and story vote arrow. The expanded frame shows replies
from dhouston and BrandonM. Collapsing moves brett immediately below
the first comment. Reopening must restore the original pixels. Inspect
both states again before changing either digest. With SVG decoding,
the only changed pixels in the comment rows were inside three 8×8
vote arrows when expanded and five when collapsed. The story vote
arrow at (18, 50) also appears in both states.
Native CDP screenshot capture rejected this page during development.

At O1, repeat the two clicks with the owner signed in on the live
thread, check that the replies return and that the next thread and
signed-in identity persist. The recording cannot establish that result.

Require the login link and all 71 comment rows. Click the first
thread toggle twice. Both replies must disappear and return while
the next thread stays visible. Hydrogen r2 passed. At `4efaac42`
both native builds left the thread expanded and requested neither
the stylesheet nor the script. Vanadium `1a8b35f` preserves the query
on both requests. Manganese `f86f53d9` checks the path-only reply
against the path from the original request while retaining its serial
and request ID. Crabc and musl passed the toggle and all 99 journeys.
Verify the replay receipts with `sha256sum -cs SHA256SUMS` in
`~/.local/share/manganese/mng11-f86f53d9`. This covers the recorded
interaction only. Keep the installed extension and desktop checks
separate.

### Saving a Hacker News thread

Run [downloads.py](downloads.py) with `--thread "$suite"` and the
same browser, download directory policy and limits as for `--capture`.
[The paired check](product.sh) runs this in both modes.
[The fixture](thread_archive.py) follows the installed suite test
at extensions `7e3cbdc`. It fulfills the HTTPS document and worker
requests locally through separate CDP sessions. It never signs in
or depends on a live thread.

The browser exposes the installed background worker as a
`service_worker` target for Fetch interception. A flattened session
can fulfill requests for that target and use synchronous, by-value
`Runtime.evaluate` in its own worker realm. Closing this target stops
the current worker. The next message can start it again.

The host permits bounded UTF-8 `application/json` replies on
exact HTTPS origins from the enabled package's `webRequest` host
list. A `scripting` permission alone cannot authorize a worker read.
GETs carry
no credentials, use a separate connection, bypass the cache and
reject redirects. The host checks the grant again after the reply.
Image reads still require a live tab grant. The typed JSON body
reaches the worker through Vanadium's page protocol. The worker
parses the response and handles errors.

For the [Organizer fixture](#read-only-chat-fixtures) the installed
worker also asks for Fetch credentials mode `include`. The browser
sends no credentials. For a permitted JSON response Vanadium names
that extension alone and accepts this mode. A worker GET with its
own Authorization header is local only. The header value stays in
the worker. The browser receives a distinct read (tag 143), requires
the origin grant and accepts only a locally fulfilled JSON 200.
Either a missing interceptor or `Fetch.continueRequest` must fail
without connecting. In `--case extension-assets` the listener
receives no connection on continuation, then accepts the control
request from the same worker without the header.

A stale popup request and malformed JSON must each fail before any
download. A trusted click then starts from comment 8, follows its
parent to story 7 and fetches sibling 9. The check requires a single
`hn-7.html`, the story title, both comments, repaired markup and the
ordered item IDs in the exported data. The same assertions passed
on Hydrogen r2. This covers the installed handler and download, with
fixture responses standing in for the network service.

### Desktop and headless qualification

Use [product.sh](product.sh) on Threadripper with one paired build.
Set `TMPDIR` to this checkout's `.work/tmp`, prepare the
[Tinyland tools](#tinyland-window) and export `TINYLAND_XKB_ROOT`.
Use the [TodoMVC input](#four-todomvc-applications), the installed
extension distribution, [Loupe modules](#loupe-reader) and the
[XSH client image directory](#file-selection-and-the-shadowdriver-transfer).
The script takes the slots and private admission leaves for each run.

```sh
page="$TMPDIR/engine-static/page"
for binary in manganese-crabc manganese; do
    sh oracle/harness/engine-page/product.sh "$page/$binary" "$tools" \
        "$tiny_speedo" "$suite" "$loupe" "$sdk"
done
```

At [99399498](https://github.com/laputa-systems/manganese/commit/993994986c0646b46dcecd73ee449390d5b03f18),
the [Crabc replay](#full-browser-on-crabc) produced a 167,825,448-byte
x86-64 browser with SHA-256
`8f7efa5bad4a171674c7049a573e71262ffb6cca2e117eb5945480ddeeafec9b`.
Two fresh replays matched byte for byte on both runtimes. Vanadium
maps temporary C++ assertion paths to stable names. The pinned
dependency build still embeds some fixed checkout paths. The repeat
used the same tool and dependency directories on Threadripper.
That build and its musl control passed 91 browser
journeys first in a Tinyland window and then headless. Many window
checks still drive the page through CDP. The desktop checks also
placed an order without a debugging socket, quit, recovered the
receipt, exercised keyboard and pointer input and matched 12 TodoMVC
frames to headless RGBA. Both modes passed Loupe, uploads, downloads,
right-click, Organizer, settings directly and through the popup,
offscreen transfers and installed page capture. This checks specific
flows of the real suite. Other extension features remain open.

With Vanadium `3d90456e`, [the new pair](#static-results) each passed
99 Tinyland and 99 headless journeys, the full paired checks above
including the installed worker restart, the [video transcript](#reading-a-video-transcript),
[clipboard consent](#copying-subtitles),
the [Hacker News thread](#saving-a-hacker-news-thread) and
[Organizer's three chats](#read-only-chat-fixtures).
The same two binaries passed [the guest and host test](#bctl-guest-and-host)
in both modes. The Crabc renderer pool peaked at 125,784,064 bytes
during the crawler and 125,837,312 in a repeat. Both binaries passed
178 protected cases and all 16 box cases. In the sample each passed
134 required scripted cases and met nine of twelve CSS relations.
On the first Crabc document-download run the renderer disconnected
during the second profile's navigation to `css/css-color/rgba-005.html`.
There was no pressure event. Two further complete runs passed both
profiles. Alternating local and data pages in 600 new targets with
screenshots also passed. The disconnect remains unexplained.
Both passed 4/4 Linux checks and 19/23 [managed SDK tests](#managed-sdk-tests).
The interval case passed on both. Keep tracking the earlier miss.

The window keeps a scale-one emulated viewport when the compositor
configures a different size. During a remote navigation, it reserves
the clipped opening for the child. A refused paint replaces the page
with an error and suspends page input until a valid frame returns.
The desktop test holds a child reply, then exceeds the surface
budget with local frames and checks clicks before and after recovery.
CDP capture still refuses incomplete frames. On exit the client
allows up to half a second for a pending frame callback.

The session can live under a desktop service in the unified cgroup
hierarchy. Put the browser in `manager` beside `renderers`.
Enable memory accounting for children. Set hard no-swap caps of at
most 384 MiB on the session and 256 MiB on the pool. The browser
creates 64 MiB page groups. It checks both ancestors before opening
a profile or announcing CDP. [pool.py](pool.py) exercises a nested
session and independently rejects both excessive limits and swap
on either group.

The [opt-in Laputa profile](https://github.com/laputa-systems/laputa/blob/b9cc765132d1d780e4791c208af405ebd708c155/docs/TINYLAND.md#opt-in-crabc-browser)
and [bctl's x86-64 image](https://github.com/joshuarli/bctl/commit/315253bf93a500b5e48068f3f772312187a56ae0)
pin the same [Crabc executable](https://github.com/laputa-systems/manganese/blob/4b9bc66ab79d94d64d379f4dfa46dd59f31ae42b/oracle/harness/engine-page/README.md#static-results).
The 98-journey build embeds host revision `7734be989db2`.
Use that checkout and overlay this directory from `4b9bc66a`.
Check the 164,305,384-byte executable against SHA-256
`fd3b587161b43b2b0ad51a18ff2f64375cc3daefe842b40386bd3e4f3c5a05f5`.

Laputa builds a local package and checks the extracted browser
beside Ghostty. The QEMU proof opens the window with Super+B and
plays a short stereo cue before submitting the order. Check the captured
channels and transitions on the guest's VirtIO sound card. The appliance
requests no audio device. Require the new document to report the referrer
and order. Enter requests a download. Check the visible filename
and shortcut lines before using Escape, then request the file
again. Require its absence before Ctrl+Shift+S and its exact
contents afterward. Quit, wait for an empty browser cgroup and
recover the order in a new browser. The terminal must survive.
This uses a disposable x86-64 guest. The Workstation default
remains unchanged.

### Appliance networking

Use the same executable in a guest with a separate private profile.

```sh
manganese --headless --appliance --remote-debugging-port=9221 --user-data-dir=/profile/manganese
```

Use `--wayland` for a window. This mode requires an absolute profile
path and a loopback DevTools listener on port 9221. It rejects startup
extensions and identity overrides. The browser selects one network
route before accepting clients. HTTP, TLS and supported WebSockets
open SOCKS5 tunnels to the requested name or address through
127.0.0.1:1080, including loopback destinations. Only the direct
route resolves the name locally. The guest relay forwards requests
to bctl's host destination policy. The usual network workers still
own protocol processing after CONNECT. Keep the VM network boundary
and destination checks even when the browser enforces the route.

Run `--case appliance` in the [paired suite](#desktop-and-headless-qualification).
A local SOCKS peer records each CONNECT for a named site, a redirect,
a worker, its Fetch request and a WebSocket exchange. The test
denies a TLS target and a live HTTP listener, then takes down the
relay. The listener must see no direct traffic. The test also
visits the host alias at 100.96.0.1 and reads a same-origin response.
The browser uses Vanadium's `SetRelayedAddress` only on the guest
route, for HTTP documents without a referrer. This preserves the
original URL and insecure context. Frames and navigations with a
referrer still have their own, more restrictive address checks.

With Vanadium `be36ed91` and host build label `14c384d3b91d`,
the 167,889,328-byte Crabc build had SHA-256
`006f862e57729d02ccab35667d862a9e6c1afae407c05d0a275878d4f45ab0d6`.
It and the [musl control](#static-results) each passed 92 journeys
in Tinyland and 92 headless, including the installed extension flows.
Both passed all 178 protected contracts, both crawler modes, the
ten-origin check and pressure tests. The Crabc crawler renderer
pool peaked at 140,169,216 charged bytes and 140,980,224 on repeat.
Each runtime passed 19/23 managed SDK tests and 4/4 Linux consumer
checks. The VM and the production appliance remain unqualified.

### bctl guest and host

For a real VM rollback check, build both amd64 Reactor image triples
and the host at bctl `812462e7d`. Set `BCTL_BIN` to the resulting
host executable and `BCTL` to its checkout. Set `TMPDIR` to private
checkout scratch and make sure `$HOME/.s` exists.

```sh
agent-admit --memory-max 4G --wait 45m -- cpu-slot run --cpus 3 --timeout 480s -- \
    unshare -Urnm python3 -B oracle/harness/engine-page/reactor_rollback.py \
    "$BCTL_BIN" "$BCTL/.work/runtime/nanos-krun" "$BCTL/.work/images"
```

The test uses temporary sparse copies of the images, a private bctl
home and a mount namespace for local CDP name resolution. Both
backends start with empty storage. A wrong-format request must return
`START_FAILED` without starting another browser. Each new session
must read its own cookie and local storage marker at the same origin.
Every step checks the inactive disk's
SHA-256 after removing the session.

For the guest relay test, run the same command with
`reactor_egress.py`. In the private namespace only the host can
resolve `orders.test` to the allowed host alias. Both guests must
load the menu by name and address. The host log must show nonzero
traffic for the name and refuse `denied.test` at loopback. Removing
the private vsock listener path prevents new relay connections.
Reloading the address with a fresh query must fail while CDP stays
connected and the origin receives no more requests.

For the file-transfer check, use bctl [`2a94f7ec3`](https://github.com/joshuarli/bctl/commit/2a94f7ec3bbe2f702f193cfa7bca1478f1eaad34)
for the host and runtime. Assemble an image with the same published
browser and the [upload kernel with corrected link counts](https://github.com/joshuarli/bctl/commit/376c0fe938bbb01941b9de798a48f2ad12d1c6da).
Keep the original Hydrogen control. For the negative control assemble
the same browser and guest with the kernel from `2a94f7ec3`. Run
`runtime/build-nanos.sh` and `images/nanos-manganese/build.sh` at
each revision. The system volume carries kernel modules. Pair it
with the `nanos-manganese.kernel.img` from the same build. Run
the second assembly in the first checkout too. Compare the SHA-256
of `rootfs/usr/local/bin/{bctl-guest,tinyland}` and
`rootfs/opt/browser/manganese` between builds to rule out changes
to these programs. Separate checkout paths affected the first two hashes.
Use the rollback command above with `reactor_transfer.py`. It requires
the canceled event under the deny policy, an empty share, the completed
retry and exact bytes in both directions. Only the new Manganese
session requests `--grant-input-bin`. Selection of the neighboring
receipt must fail. The granted name must also fail when it is a
symlink or has a second hard link. Both refusals must leave the
file input empty. Remove the alias and select the same regular file.
Once the authorized upload succeeds, the test reopens the same session
and requires selection of the surviving input to fail without a
fresh grant.

Use the Linux fixture from bctl's `test/manganese-host-name` branch
at `f307741690f8ef94579e2deb561bff14f005e114`. Its guest and policy
match `integrate/manganese-native` at `812462e7d`.
Set `BCTL` to the checkout, `BCTL_GUEST` to the image's bctl-guest
executable, `CLIENT` to the absolute integration test path printed by
`cargo test --release --locked -p bctl --test manganese --no-run`
and `MANGANESE` to the absolute browser path. Export both executables
in the environment. Use the same Tinyland and XKB inputs as the
paired product test. Run from Manganese on Threadripper, once with
`--window "$tools"` and once without that pair.

```sh
export BCTL_GUEST MANGANESE
cpu-slot run --cpus 2 -- agent-admit --memory-max 384M --pids-max 128 --wait 2h -- \
    unshare -Urn python3 -B oracle/harness/engine-page/bctl.py \
    "$BCTL/tests/runtime-nanos/manganese-entry.sh" "$CLIENT" --window "$tools"
```

Both Crabc and musl passed in both modes. The test checks positive
and negative browser and sandbox reports, starts a real Shadowdriver
session, reads a stored receipt across two launches and waits for an
empty renderer pool. bctl's host policy allows only the fixture's
guest alias among private addresses. The same server addressed by
loopback IP and by `localhost` must be denied. The log must identify
the name and the host's resolved loopback address. After the relay
client exits, a new navigation must fail with a proxy connection
error. Only the permitted request may reach the server on each boot.
The fixture replaces the guest vsock hop
with a Unix socket pair and leaves the actual guest command, browser
and host policy in the path. VM readiness is a separate test.

Reactor tree `dafaf628` booted the preceding `14c384d3` candidate,
then the browser exited with SIGILL. Even `--version` stopped on both
runtimes at an AVX-512 store in the LibGC descriptor constructor.
The static build had reused C++ objects built for Threadripper.
With the [portable inputs](#portable-donor-inputs) both runtimes printed
the version in Reactor. The Crabc image booted its guest service,
then the browser rejected the root-only memory policy before CDP.
The guest needs real session and renderer limits. Keep Hydrogen
as the appliance default until both architectures qualify.

### Live objects in the main world

[`Runtime.evaluate` and `Runtime.callFunctionOn`](handles.rs) can
retain an object in the committed page. Vanadium roots the value.
The browser maps a random CDP ID to that root for one client session.
It drops the association on release, group release, detach or document
replacement. A call result inherits its receiver's group unless the
caller supplies one. A Promise can be retained or awaited by value.
Awaiting a handle result and passing CDP `unserializableValue` remain
open.

Use one receiver or one current execution context. A call accepts up to
64 arguments and 1 MiB of UTF-16 declaration and JSON data together.
Each argument is a same-session handle, JSON value or empty record for
`undefined`. The VM parses the data separately from the declaration.
This preserves an own `__proto__` key and lone surrogates.

* Run `--case object-handles` to update a button across two collections,
  pass nested JSON, await a timer through a returned array and check
  invalidation. Hydrogen r2 matched. The direct host's BiDi handle
  reproduced the counts 4 and 7 and the DOM edit before disowning it.
* Run `--case handle-budget` on the embedded browser. Two sessions use
  the same group name. Only the owner may pass or release a reference.
  At 256 retained objects a new retention attempt must fail before
  running the script. Detaching the owner restores capacity.

### Awaiting script results

The pinned Shadowdriver preload returns a Promise. With
`Runtime.evaluate`, `awaitPromise` and `returnByValue`, Hydrogen
and the [direct host](../engine-host/README.md) returned `undefined`.
The embedded host used to report a copy error.

The [browser](await.rs) keeps the command and frees the source
buffer once the page returns a pending ID. The [page](inspection.rs)
roots the Promise. Ordinary page turns still handle timers and
browser services. A poll reads the result without running the
expression again. On detach the host cancels the wait, and on
document replacement the old command fails. Neither operation
tries to cancel the underlying JavaScript.

Run `--case promises`. Check microtasks, timers, a flat object,
an XHR sent just once and rejection before and after returning
from the script. Hydrogen matched the primitive values and
`Uncaught (in promise)`. The direct CDP adapter returned an
undefined result with the reason as the exception text. The
embedded host follows Hydrogen here. Object reasons and script
exceptions give a generic exception. Returning nested
objects by value remains open.

The same case starts two expressions, explicitly collects the heap,
settles them in reverse order and checks command and session IDs.
A seventeenth outstanding wait must fail before running the script.
Detaching the owning session must free the slots. Navigation must
reject the outstanding command and drop the old page globals.

The static [pool trial](pool.py) also runs the Rust SDK's actual
[render pool](../native-shadowdriver/linux/render.rs) against four
distinct pages concurrently in one generation. It checks each
document-start hook, title and page marker, two stable visual
samples, layout dimensions and reported targets. It terminates
the pool and closes the browser. Keep this check separate from
the ten-tab crawler and the broader managed launch suite.

### Managed SDK tests

Use the [static browser](#static-browser) and set `SHADOWDRIVER_SOURCE`
to a Git checkout containing `9f2e4a138a26def6f3537c2a94ed51e0175f96b8`.
The runner stages that workspace intact because removing a member
changes Cargo's lockfile. It verifies the upstream lockfile and builds
only the Rust SDK test targets offline. No Python or Node client runs.
The runner prints an absolute suite directory under this checkout.
Keep it with its source and fixtures for the duration of the run.
Each suite builds in a fresh target directory because the tests
embed their source path. Run `chromium_tabs` from two successive
builds to check that the second has its own writable test cache.
Each group exits unsuccessfully on a test failure, a missing test,
leftover page groups or a memory limit event.

```sh
driver=oracle/harness/native-shadowdriver/linux/run.sh
suite=$(agent-admit --memory-max 3G --wait 30m -- cpu-slot run --cpus 2 -- \
    env CARGO_BUILD_TARGET=x86_64-unknown-linux-musl \
    RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=pie -C link-arg=-fuse-ld=mold -L native=/usr/local/lib/manganese/static-unwind" \
    sh "$driver" --build-suite)
run_managed_group() {
    cpu-slot run --cpus 2 --timeout 2100s -- agent-admit --memory-max 384M --pids-max 384 --wait 30m -- \
        unshare -Urn python3 -B oracle/harness/engine-page/managed.py --target "$1" "$suite"
}
run_managed_group chromium_tabs
```

Run each other group by name in its own leaf. The upstream HTTP
fixtures can exceed 128 tasks, including listener threads. The
[runner](managed.py) mounts the static executable read-only as
`chrome` under the suite path in a private root. The SDK checks
the staged path and the process name. The only [patch](../native-shadowdriver/linux/managed.patch)
selects the supported headless arguments for this runner, including
on reconnect. It requires the sandbox and refuses extensions.
For `BrowserNative` it adds [`--user-agent-policy=native-only`](../../../docs/development.md#native-browser).
The default Linux launcher uses the same arguments for both identity
modes. The SDK now checks the managed PID and mode in `browser-identity`
alongside the live executable and arguments. Close warm browsers from
older SDK versions before reconnecting. The profile can be reused.

The client needs Alpine's `/bin/ps` from procps and its shared
libraries to find a live owner without the PID file. The runner
mounts them read-only in the client's private root. Without this
lookup, the missing metadata trial could lose the rendezvous files
before checking the identity mode. These files belong to the test
environment. Neither static browser depends on them.
The tests, CDP transport, profile checks and assertions are unchanged.
This exercises isolated loopback fixtures. It does not qualify
Chromium's full launch policy or a production native backend.

For the Hydrogen r2 control, leave `MANGANESE_TEST_LAUNCH` unset.
Set the staged browser and library paths from the
[client trace](../../../docs/native-requirements.md), including
`SHADOWDRIVER_CHROMIUM_BINARY` and the package's font configuration.
Run the same binaries unmodified. With `group` set to one of the
names below, keep the host user ID and the Chromium sandbox.
Use a short `TMPDIR` for Chromium's sockets. A private symlink
under `$HOME/.s` to the scratch directory works.

```sh
(
    cd "$suite/source" || exit
    agent-admit --memory-max 2G --wait 30m -- cpu-slot run --cpus 2 -- \
        timeout -k 5 300 unshare -cnp --keep-caps --mount-proc --kill-child \
        sh -ec 'ip link set lo up; exec "$1" --ignored --nocapture --test-threads=1' sh "$suite/$group"
)
```

The runner checks the exit status and the pinned Rust toolchain's
JSON test report. A successful process with zero matching tests
is a failure. At `8b83347f`, `chromium_persistence` passed 4/4 on both
Hydrogen r2 and published Crabc `6dca7b73`. Both identity orders reject
missing or stale metadata, a mode from another process and a change
of mode on a warm process. An explicit external connection still
reports unverified launch policy. On Linux the compatibility test
requires the macOS-only option to fail before profile creation, then
checks a supported launch and reconnect. The positive macOS launch
still requires its own platform run.

Use `--browser "$TMPDIR/target/x86_64-unknown-linux-musl/release/manganese"`
with `--target chromium_persistence` to check the `make native-release`
control. At the previous pin this passed three of four,
including the missing and stale metadata cases, both identity orders
and the explicit external connection. The SDK rejects the macOS
compatibility option on Linux. This separate control has not been
requalified with the current SDK.

With SDK `9f2e4a13`, published Crabc passed 22/23 tests and all four
separate Linux controls. All 15 original capture test names passed on
both Crabc and Hydrogen r2. The two corrected cases now terminate the
owned browser before testing pool recovery and install the actual Grab
hook before testing finalization. Both also exercise the negative cases.

Hydrogen r2 passed `shd56_detach`. Crabc still failed its root detach
assertion after 12 successful renders. The [trace comparison](sdk_detach.py)
records the distinct target lifetimes. Keep that failure visible alongside
the independent retry and exhaustion check below.

With SDK `5ff073fa` the published Crabc browser at `4efaac42` reproduced
the same four failures as the earlier native run below. The separate
Linux controls passed 4/4. The Hydrogen column records the earlier pin.

| SDK group at `401a3c99` | Static with Vanadium `3d90456e` | Hydrogen r2 |
|---|---:|---:|
| `chromium_tabs` | 2/2 | 2/2 |
| `crawler_tabs` | 1/1 | 1/1 |
| `chromium_persistence` | 3/4 | 2/4 |
| `shd56_detach` | 0/1 | 1/1 |
| `capture_contract` | 13/15 | 13/15 |

With Vanadium `07ac4297` the Crabc run of
`unfinished_interval_reaches_a_diagnostic_deadline` reported a deadline,
the correct reason and one pending interval, but zero layout shifts.
The whole capture group then recovered from 12/15 to 13/15 on repeat.
The fixture schedules one height change 50 ms after restoration.

For a timing control, serve the pinned SDK's `interval-deadline` fixture
on loopback. Install `ts/browser/generated/document_start.js` before
navigating. After load, await `pre_capture.js` then `final_readiness.js`
with `Runtime.evaluate`. Repeat while waiting for `#deadline-shift` to
reach 2000px between scripts. On each runtime, both immediate runs
counted a shift and both delayed runs counted zero. All eight ended at
2000px with reason `intervals` at the deadline. The observer in the final
script can miss a change that already happened. The original run did
not record that ordering. Keep its failure and the SDK assertion.

The crawler used to stop on `about:blank#second`. It now passes
with the [fragment command](#same-document-history). The detach workload
uses cross-origin frames and page-initiated navigation. The
[cross-site child](#cross-site-child-navigation) and the browser's
[localhost resolution](../../../docs/development.md#native-browser)
now let all 12 combined renders finish inside the private root. The
run still failed because it never detached the root session. The
document-start isolation test now passes with [a new page](#page-initiated-document-navigation).
Pool relaunch and reveal finalization failed on both browsers at that pin.
The [image policy check](#pausing-image-requests) now passes for
unapproved HTTP egress. The [service worker](#worker-requests-and-service-registrations)
also passed the explicit prefix check. Its blocked request never
reached the server and the other request succeeded.
The [socket relay](#websockets-on-loopback) brings
`readiness_waits_for_fetch_xhr_timers_and_custom_elements` to a pass.
The [dedicated worker](#dedicated-workers) now passes
`frame_and_worker_targets_are_reported` with a live child frame.
The pinned SDK's
`pre_capture_serializes_resources_and_shadow_dom` now passes.
After the image preloads arrived, the previous failure at
`tests/capture_contract.rs:419` was a missing `/dynamic.css` in
collected responses. The browser now captures the timer-inserted
stylesheet, preserving the initial sheet order and shadow content.
Keep the failing groups in the qualification. A focused render pool
pass does not close these obligations.

### Linux consumer checks

Run `run_managed_group consumer` and repeat the Hydrogen command
with `group=consumer`. The [four Linux checks](../native-shadowdriver/linux/consumer.rs)
use the same SDK and fixtures as the five groups above. The Grab policy
and reveal script come from that same checkout. Their contents match
the earlier control at `31e59198392509062b42a9a7efaf37a7398b8cd9`,
which passed on both browsers. Keep these results separate from the
23 pinned tests.

* `chromium_persistence` requests native compatibility on Linux.
  `ensure_chromium` rejects this macOS mode before launch. Check
  the error kind, the reason and the absence of a live profile.
* The pool recovery test in `capture_contract` calls `force_terminate`.
  This sets the pool's stopping flag. Check that later renders return
  `PoolClosed`. To test recovery, kill only the browser owned by the
  test through its PID file descriptor, wait for exit and render again
  through the live pool. Check the new PID, generation, content and
  the previous generation's provenance. As in the pool death check,
  the test reclaims the killed browsers' empty renderer groups. A live
  renderer, an unrelated group or a memory limit hit fails the run.
* For a deterministic detach, use a second SDK connection to close
  the checkout tab once its script reaches the server. Verify the
  retry captures the page. Repeat on each of the SDK's three attempts.
  Require a transient page error identifying a detached session, four
  different closed tab IDs, five checkout requests and a successful
  subsequent render in the original browser generation. This tests a
  deliberate close. Keep the separate frame-promotion case in the suite.
* Before `9f2e4a13` the finalization test expected a Grab marker without
  supplying a hook. Generic readiness leaves the page alone.
  Render the same URL with and without Grab's `offline_reveal_hook`.
  Check the hook report, revealed content, carousel, closed modal
  and readiness counts.

### Cross-site child navigation

Run `--case remote-frame` on the two [hosts](../engine-host/README.md#how-to-isolate-a-missing-capability)
and Hydrogen r2. A checkout embeds one unnamed order frame on the
other loopback hostname. Each script can see its peer's window proxy
and cannot read the other document. The order frame posts a list,
the parent replies with a record, and the exchange repeats after a
reload. Verify the source window stays the same and a reply with the
wrong target origin never arrives. A timed top-level navigation to
the receipt must discard both documents. Clear the checkout events and
wait for load before inspecting the receipt. The HTTP request alone
can arrive while the checkout still owns the command channel.
[The navigation test](#page-initiated-document-navigation) separately
holds the parser and verifies which global receives queued commands.

The [frame owner](frame-host.rs) fetches the child document with
a fresh network session. It supplies the parent's serialized origin as
referrer and admits a 200 HTML response without redirects or framing
restrictions. The [frame process](remote-frame.patch) has no first-party
storage, cookie jar or parser network access. It runs under the same
limits as the parent. Each process has one live peer. The
[message queue](frame.rs) holds at most 16 actions and each message
is limited to 4,096 bytes. The browser checks the
record before forwarding and the receiver checks it again. Neither
sender specifies a source origin or a session ID. The browser requires
the active child to finish its prompt-free `beforeunload` event
before starting a reload or the parent's scripted navigation. A
reload obtains a new process and retires the old one. Removing the frame drops pending
loads and the process. Check both transitions with [the pool test](pool.py).

A child refused by the network never gets a process. The parent
can still remove its frame and capture the page. Match the failed
request to its CDP event in `--case child-refusal`.

The local child contracts still apply. A different port on the same
hostname remains outside both child paths. The remote trial excludes
form submission, subresources, storage, transferable objects, nested
frames, additional child slots and keyboard input to the child.

### Input to a cross-site child

Run `--case remote-input` on the embedded and direct hosts and on
Hydrogen r2. The checkout places a bordered order frame under a
sibling with a clip. Verify that covered and clipped clicks stay
on the parent. The button must receive a trusted click and wheel
event at child coordinates (100, 42) from a pointer at (137, 61).
After removal the parent must receive the click at that position.

The owning page asks LibWeb for the actual hit and translated point.
Only a mouse or wheel reply can carry this point. The browser checks
the one active child and its viewport, then sends that child the
original action through its own page channel. CDP and desktop
pointer events share the same route. Cross-frame dragging, keyboard
focus and wheel chaining remain open.

### Painting a cross-site child

Run `--case remote-paint` on Hydrogen, the direct host and the static
browser. Each browser compares its own screenshots. A 120 by 64
frame must report its viewport, match the local tile through a
113 by 58 clip with a sibling covering part of the tile and match
the empty page after frame removal. The child serves one request.

The parent renderer paints the frame slot over black and over white.
The difference gives the child contribution per pixel after clipping
and occlusion. The renderer refuses changed placement or unequal
channel differences. The [browser](frame-layer.patch) checks the
layer and the opaque child surface, then uses Vanadium's compositor
to combine the two before PNG encoding. Neither renderer receives
the other's pixels. This test covers a stationary rectangular child.
It leaves transforms, filters and moving or resizing a child open.

### Local frame behavior

Use the static page and the delegated limits described above. Run
`journey.py` once for each of these `--case` values.

| Case | Required result |
|---|---|
| `child` | The child's script paints the same pixels as a red CSS box. Removing it changes the screenshot. |
| `child-pixels` | A blank child's clipped and translated boxes follow edits and resizing. Removal restores the background. |
| `child-budget` | At the exact pixel and surface limits the frame matches a CSS box. Pixel, count, width and height overflows each refuse capture. Reducing the size or count restores it. |
| `child-input` | A trusted click through the frame border focuses the child. It receives text and the parent regains the hit area after removal. |
| `child-network` | Match three documents in the frame tree to their Network events. Check each response body by request ID. |
| `child-missing` | Show the HTML body of a 404 in the child and keep the parent and its frame tree usable. |
| `script-link` | Click a `javascript:` link. Its script runs once with no request and no history entry. |
| `child-tree` | Read four direct children in order, including two loads of the same URL, a blank and an inline document. Remove each in turn and verify every surviving frame and loader ID. |
| `child-form` | Submit a GET form to the second of two named frames and leave the first blank. Check direction, UTF-8, duplicate fields, replaced query, child URL and the server's request list. |
| `child-load` | Two child documents load after eight parser scripts. Relative URLs, bodies, globals and script effects identify the right document. |
| `child-inline` | An inline document inherits its creator's origin and base URL and keeps a distinct global. |
| `child-refusal` | Check both the navigation failures and every server request for cross-port, sandboxed, fragmented, credentialed, restricted and nested loads. |

The browser assigns a separate frame ID to each initial child request.
The loader ID matches the request ID. The page's DevTools session
continues to own events and response access for all three documents.
The test matches Hydrogen, including the request's document URL.
[`Page.getFrameTree`](frame-tree.rs) lists live local children in
document order. A fetched child's document serial selects the
browser's saved URL and IDs. Blank and inline children have no
request. The browser tracks them by the live element key and
retires missing entries on each read. A new top document starts
with no child IDs. Nested and remote enumeration remain open.

Hydrogen r2 agreed on both journeys, including the name fallback
to an element ID. The direct host showed the same ordered URLs
and contents and the same survivors after the first removal.
Its adapter does not implement this CDP tree query. The static
browser's `child-budget` journey reads 16 children with 241-byte
UTF-8 names, refuses a single extra byte or a seventeenth child,
then recovers every ID after each correction.

The initial local HTML replacement runs through LibWeb's history
executor. Only an initial blank child can take this replacement.
An attempt to load over a fetched document stops before requesting
the new resource. The browser admits a direct same-origin HTTP resource only
during commit. The request carries the serialized path and optional
query, together at most 4,096 bytes. The reply identifies the path
alone. The loader checks that path against the part before the first
`?` and uses the original URL for the child. Delivery requires a
matching serial, HTTP 200, UTF-8 HTML
up to 1 MiB and no redirect, frame restrictions or Refresh. The
[network tests](image-network.patch) exercise the response policy
separately from the renderer. They accept exactly 1 MiB and reject
one extra byte of encoded or delivered HTML. The static
`navigation --child-form` check submits a right-to-left field and
checks the loader at 4,096 and 4,097 bytes. Inline `srcdoc` needs no network.
A completed synchronous fetch during commit restarts the 32-turn
drain. The browser still charges every resource to the commit limit.
With a fixed 32 turns the multiple-script fixture could leave the
frame blank. The direct host finished loading both documents.

[Software replay](frame.patch) resolves in-process child IDs without
a compositor service. One capture permits 16 child surfaces and
2,097,152 child pixels in total, up to 8,192 pixels per side.
Input follows the focused document
after a same-origin check. Hydrogen and the direct host passed the
clipping, focus and inline fixtures. The old embedded page produced
the same screenshot before and after editing a blank frame.
After wide content shrinks, the viewport releases any unused
scrollbar gutter. A separate check with a plain block reproduced
the earlier stale 15-pixel strip. Hydrogen and the direct host
both recovered their original blank frame.

Out-of-process children, new navigation in an existing child,
independent child history and frame-specific DevTools sessions
remain open.

### Same-origin PNG, JPEG and WebP files

The static page uses the document's resource channel for images.
The browser checks origin, method, path, a successful HTTP status
and the [media type and signature](image_format.rs) for PNG, JPEG,
WebP, GIF, BMP, ICO, JPEG XL or SVG before forwarding bytes. A missing or
mismatched signature fails. Extension workers still accept only
PNG images. The page receives a sealed binary attachment. Style sheets
and scripts still require UTF-8.
The [renderer](image.rs) uses the existing Rust codecs. Allow one
frame up to 4 MiB encoded, 8,192 pixels per side and 2,097,152
pixels total. For PNG the page and extension decoders use the same
pinned `png` 0.18.1 library as `img-png`. Its full-frame reader
reassembles Adam7 passes and expands palettes and packed samples to
8-bit channels. Expand narrow pixels backwards in the RGBA buffer
to avoid allocating a second frame. Reject animation and require
the complete trailer before returning pixels. [JPEG](jpeg.rs) accepts single-scan,
8-bit grayscale, RGB or YCbCr input. Reject APP1 and APP2 before
decoding, including EXIF orientation and ICC profiles.
[WebP](webp.rs) uses the Rust codec already in the image workspace.
Check the RIFF length, require a still image without metadata, apply
the same pixel budget before decode and compare decoded dimensions
with the header. Animated, progressive and color-managed JPEG and
WebP images remain unsupported.

The [still PNG decoder](still_png.rs) converts an embedded ICC
profile to sRGB with the same workspace [color converter](../../../crates/color)
used for JPEG XL. Check the profile's color space against the PNG
samples, then convert straight RGBA in place after the last complete
frame. No profile means no conversion. Verify the swapped red and
green channels with the tagged and untagged image cases in the
`css/css-color` canary.

The browser and static facade skip complete XML comments before an
SVG root. A comment alone, an invalid double hyphen or a different
root cannot select the SVG decoder. The `css/css-backgrounds` canary
exercises commented SVGs under `background-size/vector` and tagged
PNGs under `background-origin`.

The static browser reuses the workspace GIF, bitmap, icon, JPEG XL and
SVG codecs. The [GIF overlay](gif-bounds.patch) rejects a second frame,
a missing trailer and LZW expansion past the destination. For an embedded
SVG image the static build uses the [isolated renderer callback](image.patch)
instead of opening another document. The [rasterizer](../../../crates/svg/src/raster.rs)
requires an SVG root, caps XML at 128 KiB and 4,096 nodes, limits each
side to 2,048 pixels and disables external resources. This route does
not implement live SVG documents or animation.

Run `desktop_images.py --browser PATH --tinyland DIR --hydrogen PATH`
under `cpu-slot run --cpus 2 -- agent-admit --memory-max 384M --pids-max 128 -- unshare -Urn python3 -B`
with the pinned keyboard data and a short checkout scratch path in
`TMPDIR`. Each image needs a new background marker and the four expected
pixels in the 800 by 600 Tinyland capture. Hydrogen r2 independently
decodes the eight inputs and the browser's PNG and WebP canvas exports.
The browser must reject an SVG with an external image, unrelated XML,
a mismatched MIME type and a truncated GIF without additional requests.
This witness covers only the eight retained files. AVIF remains paused.

A local size-sealed file holds the straight RGBA pixels. LibCore needs a writable mapping, so the file stays inside
the renderer. Files sent across the page socket keep the write seal.

[The binding change](image.patch) queues the result with the live
LibWeb request rooted. A complete frame with no retained source must
stay available for repaint. The recording owns its image resources
and the painter binds their IDs for one replay. There is no image
worker or new renderer permission.

Run `--case image` for a one-pixel red sample scaled to 96 by 96.
Run `--case jpeg-image` to display the [2 by 2 JPEG](../../probes/capability/fixtures/sample.jpg)
in a 96-pixel square. Check intrinsic dimensions, removal from view
and exact equality with the same document painted in `#fe0000`.
Hydrogen r2 and the direct host both passed this comparison.
Run `--case webp` to compare the [WebP fixture](../../probes/capability/fixtures/sample.webp)
to `#ff0002`. Hydrogen r2 and the direct host both matched. The
direct host returned PNG for a WebP data URL request. The embedded
page uses the [canvas binding](jpeg.patch) for data URLs, blobs and
OffscreenCanvas. All three paths must agree byte for byte at quality
one. Reload the exported image over HTTP and check exact RGBA values
for red, half-transparent green and transparent black. Check lossy
output for zero quality and the default of 0.8, including an
out-of-range argument. An unsupported type still produces PNG.
The synchronous encoder converts premultiplied BGRA to straight
RGBA inside the renderer. The [link check](measure.sh) requires the
Rust `webpkit` archive and rejects a native `libwebp.a` member.

Run `--case png` for a red and blue image and an indexed background.
The two captures must match equivalent CSS boxes and survive hiding
and showing the element. Bad bytes, short JPEG and WebP files,
swapped media types, an unrelated type, a missing file
and a PNG over 4 MiB must leave the DOM usable but refuse partial
screenshots, even after removing the element. The server log must
show no GET for an image on a second loopback port, then a successful
GET when that port serves its own page. `--case incomplete`
also checks a disallowed query with no image GET.

The network tests send sealed replies through the worker socket. Both
lengths at 4 MiB must pass. One extra byte in either the encoded length
or the delivered body must fail before any image decoding.
The packet tests require immutable attachments between processes.
The decoder test checks that LibCore can update the renderer's private
pixels in place. It cannot truncate or extend the file. Neither kind
of file permits execution.

### Scripts at document start and on a timer

[The worker](requests.rs) accepts a sequence of sealed UTF-16 scripts
between the address and the document. It checks increasing command IDs
and applies the protocol limits of 128 scripts and 1 MiB in total before
converting to UTF-8. Unsupported encoding and an unpaired surrogate
produce a typed failure. An acknowledgment confirms installation only.
At commit, LibWeb runs each classic script on the empty document before
the parser sees the first token. The browser owns the list of scripts
to send on the next navigation. Late execution uses the live document.

The static replay runs the page and packet tests before linking. The
script test fills the byte budget with characters that expand to
1.5 MiB of UTF-8. It rejects another code unit, accepts empty scripts
up to the count limit and checks that a failed decode spends no
budget. The limit on direct inspector evaluation is separate.

The `startup` journey checks delayed installation, immediate execution,
microtask order, storage access before parsing, a throw followed by
another script, removal and a one-reload script. The previous worker
closed its channel on a valid preload and on an unsupported encoding.
The `services` journey waits for a GET from an animation callback
without further commands. Both the preceding timer and that callback
must read back their own cookie and local storage writes. A sibling
checks the committed values. Both callbacks previously raised
`InvalidStateError`. During a `TakeRequest` turn the same browser
checks of command ID, service serial and document authority apply
as during direct evaluation. This does not authorize nested loading
of script or style resources on a timer.

[The pool test](pool.py) runs both modes of the [pinned crawler](../native-shadowdriver/linux/crawler.rs)
in separate empty roots. The passive control checks Shadowdriver's
fallback values. The instrumented run uses the SDK's actual
`document_start.js` and waits for application readiness. While the
server holds a response, the active tab must report one pending XHR
and the other tab none. Check that the count returns to zero after
delivery and after abort. Check a mutation timestamp as a time in
milliseconds, including fractions. The earlier browser at `e1c8ea78`
passed the passive test but lost the page connection on the first
instrumented navigation.

### Viewport recovery and inline fragments

The `geometry` journey refuses a 1 by 1 capture with no room for
scrollbars, then restores 800 by 600 and requires the original PNG.
The [facade](https://github.com/laputa-systems/vanadium/blob/2346f74308377f555acd07e8d1dc9a69fd258d66/tools/libweb-probe/scroll.c)
checks the same refusal 400 pixels down a document. A refusal used
to leave LibWeb at the intermediate size. The facade restores both
size and scroll position. The host checks the reply against the
request before returning the metrics.

A four-line span previously returned one union rectangle. Using
the same backend IDs, the driver compares `DOM.getContentQuads`
for the element and text node with the live element and DOM range
rectangles. Both gave four quads, moved 40 pixels with the viewport
and returned none after the element was hidden. The host bounds
the list and discards partial output on refusal. To check the shared
geometry independently, require the absolute box at (11, 300) to be
35 by 27 pixels, check the same box after scrolling, and require
20-pixel text lines with 30-pixel spacing. The unit tests fill the
65,536-fragment limit, reject another rectangle and reject a
successful scroll reply with an inconsistent offset. Axis-aligned
rectangles cannot describe arbitrary transforms.

The independent source review closed for these one-page host calls,
including the preload batch limit and recovery after invalid input.
Review future interface changes separately. The review excludes
VM reuse, the full sandbox and the final shipping binary.

### Pausing image requests

The `interception` journey serves a PNG on the document origin and on
another loopback port. The direct Ladybird host fetched the second
origin. Its CDP adapter rejected `Fetch.enable`. Hydrogen fetched the
image without interception and honored `Fetch.failRequest` with no
second request to the image server.

In the private browser the [page reports](blocked-image.patch)
an off-origin HTTP or HTTPS parser image for refusal. The browser
publishes the URL with no request headers. A matching client can
pause the attempt and record why it blocked the URL. Neither
`continueRequest` nor a synthetic PNG in `fulfillRequest` can bypass
the refusal. No connection reaches the other listener. For a local
image a failure prevents dispatch and a continuation loads the PNG.
The test compares the frame, priority, request ID and type against
the Network events, checks that the loader ID stays separate, then
checks completion, the DOM and both server queues.

The host matches Fetch patterns by URL and resource type before
dispatch. A session can pause one navigation and four concurrent
page requests per target. Each pause has its own ID. Dropping a
request retires only that ID and disabling Fetch releases outstanding
waits. The endpoint and loopback tests cover saturation, stale replies
and out-of-order decisions. The current page protocol groups script
fetches with XHR. Cross-origin image loading and response interception
remain open.

### Concurrent GETs and a persistent order

The [tea counter](order.html) runs on loopback. A trusted click starts
a promotion XHR and three JSON fetches for a product, prices and stock.
The server waits. The page aborts the promotion on a timer, and the
client requires four different request IDs and the matching cancellation
before releasing any response. `Promise.all` joins the other results.
The app fetches the pickup time using the product ID, stores the receipt
in local storage and updates the visible order. [The driver](journey.py)
requires all four successful completions, changed pixels and no late
cookie. It closes the browser and opens a new process on the same
profile. The receipt and screenshot must match without another API call.
The receipt read `Jasmine tea · $3 · 16:30`. The PNG hashes started with
`761e7d88` before the click and `8a94f9fb` after it and on restart.

The [private host change](scheduling.patch) asks for the next deadline
even with all four transfers pending. Without that last take the order
timed out waiting for cancellation. A take can itself fire a timer.
Drain the page's requests into unpolled futures, then check for
cancellations before polling any of them. A taken serial still occupies
one of four active slots until host completion, even after abort.
The page accepts up to eight pending fetches and offers the oldest
waiting serial when an active slot opens. An abort before handoff
immediately frees a waiting slot. Checking a taken serial and
discarding an aborted reply must leave queued page tasks alone.

In `--case assets`, a timer inserts a stylesheet and a script after
the document loads. Both failed on the previous build. On Hydrogen,
direct Ladybird and the new static browser the script ran once,
changed the text and the computed color was `rgb(13, 42, 71)`. The
static case checks both CDP response bodies and types. Serving the
same destinations as plain text must trigger both error handlers
without changing the page.

[Live resource loading](live-assets.patch) uses the current frame,
loader and browser cache policy. Only the initial parser blocks on
the resource service. Live script and CSS responses require successful
status, the right MIME type and UTF-8. Redirects are refused because
the queue cannot communicate the response URL to the page yet.

In `--case queue`, the first eight fetches return their bodies in
input order through `Promise.all`. Hydrogen and the direct host also
returned all eight. With the former page limit the last four failed.
Then the server holds four transfers open. Of four queued requests
one is aborted and replaced, and an attempt at a ninth outstanding
request rejects. Check the JS results and exact set of server GETs.

In `--case silent` an abort handler starts a replacement. As soon
as it sees the replacement, the server sends the canceled response with
a cookie, without waiting for a cancellation event. Checking aborts
before the last take announced the new transfer first. The fixed browser
announced cancellation first and rejected the late cookie in three
consecutive runs. The earlier run showed reversed events only.

Transfer completion can precede the page callback. The silent
replacement XHR signals completion from its load handler. The order
test installs a mutation observer that signals when the receipt is
ready. Wait for those requests on the local server before reading
page state, without sending polling commands to the renderer.

### Four TodoMVC applications

Put [js-benchmarks at 1c2ebe95](https://github.com/LadybirdBrowser/js-benchmarks/tree/1c2ebe95ccc8da2c72b2a3d9c2234615ceb68cd6/TinySpeedo)
under `$VANADIUM/.work/src/js-benchmarks`. Keep the sources out of
Git. In the [static trial shell](#reproduce-on-threadripper) run

```sh
run_page_trial "$p/journey.py" --limits delegated --browser "$browser" \
    --todos "$VANADIUM/.work/src/js-benchmarks/TinySpeedo"
```

[The stager](todos.py) verifies each file by SHA-256 and serves
only the distribution scripts marked as verbatim copies from
Speedometer 3, with local markup and style. The benchmark driver
and its simulated DOM never run. These are functional checks.
There is no timing or Speedometer score.

All four applications (vanilla ES6, Svelte, Vue 3 and React 17)
submitted `Buy tea`, completed the item and cleared it. The test
checks the live DOM, page errors and three distinct screenshots.
The browser clicks the field, inserts text, sends Enter and clicks
outside to commit the change. It then clicks the checkbox and clear
button. The page must observe trusted input, Enter and both button
clicks. Earlier trials set the field and dispatched events in script.
The applications use no persistent store. The orders and profile
journeys check persistence separately.

At `97e92db3` the first three passed but the renderer exited during
React startup. A lookup of `navigation.currentEntry` hit an assertion
before the navigation entry list had been initialized. The [facade](https://github.com/laputa-systems/vanadium/tree/2346f74308377f555acd07e8d1dc9a69fd258d66/tools/libweb-probe)
now sets the entry URL and origin and initializes navigation history
before preloads. The page has one current entry at index zero. The
opaque document still has none.

### Offline Web Audio

Run `--case offline-audio` in [both modes](#tinyland-window). Repeat
it on Hydrogen and the [direct host](../engine-host/README.md).
All three rendered the same 523 stereo frames through a buffer
source and gain node, including the partial final block. Check every
sample, two exact suspension positions, rejection of a duplicate
suspension, and the identity of the completion event's buffer and
the resolved buffer. A second graph checks all four processing
callbacks and the two-block delay before their samples reach output.

The direct host uses a rendering thread. Starting one in the
confined page ended the renderer. The [offline renderer](offline-audio.patch)
now processes one render quantum per event loop turn. A queued
script callback can run before the next quantum without waiting on
the page thread. Suspension stops the chain until resume. The graph
and output stay in checked control-thread cells. This exercises
`OfflineAudioContext`. See [live output](#live-web-audio) for the device path.

### Decoding audio buffers

Use `--case decode-audio`. The [binding](decode-audio.patch) detaches
the buffer and schedules the operation on the media task source.
[The decoder](local-audio.rs) uses LibMedia's WAVE reader on a
complete stream. It needs neither a scan thread nor a media service.
Input and decoded samples each have a 16 MiB ceiling. The reader
sets the sample bounds and checks block alignment. Resampling uses
the existing [Chromium sinc kernel](../../../crates/audio-dsp/src/resample.rs)
and the [same license](../../../crates/audio-dsp/LICENSE.chromium).
The kernel compiles directly into the binding without the FFT
library. The audio DSP crate retains its public error type.

Check the callbacks and promises, reuse of a detached input, an
empty buffer, a short header, an incorrect frame size and both
limits. Compare stereo channels for unsigned 8-bit, signed 16-,
24- and 32-bit integers and 32-bit float. The fixture has a padded
metadata chunk. It plays the 16-bit result into an offline graph
and checks the output. Test upsampling and downsampling separately.

The direct host and the prior embedded build rejected the first
valid WAVE. Hydrogen r2 agrees on the valid inputs and resampling.
It accepts a 16-bit mono header that claims three bytes per frame.
Keep the donor's error on this inconsistent header. The test reaches
the size controls only on the embedded candidate. Compressed audio
and HTML media element playback remain open.

### Live Web Audio

Run `--case realtime-audio` in both modes. A trusted click starts
a 48 kHz context. Require the buffer source's end event and at
least 190 ms of context time for the 200 ms input. Check the clock
stays fixed during suspension, that a scheduled oscillator stops
after resume and that a closed context rejects another resume.
Repeat on Hydrogen r2 and the direct Ladybird host.

The previous embedded page closed on the first click. The default
page client rejected the request for a playback group. Give Web
Audio the same [page ID](capture-clients.patch) as media elements.
Keep LibWeb's [real-time graph](realtime-audio.patch) and rate
conversion. Vanadium mixes its running contexts on the page thread.
The browser polls for one 10 ms stereo block at a time. Keep the
earlier of the page timer and the next block deadline. A busy page
can still miss a deadline.

For a standalone window, pass `--wayland --alsa-device=hw:0,0` to
select playback card 0 device 0. Only the browser can open the
[ALSA playback node](alsa_linux.rs). Only the foreground document
can submit samples. The first nonzero block opens the device for
signed 16-bit little-endian stereo PCM at 48 kHz. Allow at most
two pending blocks outside the driver. Drop the stream on a change
of document or focus, or after 250 ms without audible samples.
On a device error, log the failure and disable playback for this
window. There is no device by default. Appliance, debugging and
headless commands reject the option. The CDP journey exercises the
graph and clock only. Check the samples separately on the Laputa
guest's virtual sound card. HTML media playback is a separate path.

### Same-document history

Use `--case fragments` to drive `Page.navigate` on the current
document. The [browser](fragment.patch) and page both check the
base URL before a push. The target gains a history entry and keeps
its renderer, loader, certificate chain and script context. The page
can call storage services during the navigation. Check the four CDP
events, the absence of a new loader in the command reply, a repeated
hash, an encoded space and an empty fragment. A canceled push must
leave both histories intact. Refusing a text fragment directive
must leave the old document usable too. A pending XHR and an awaited expression
started before the first push must still finish. Hydrogen and the
static host both give each start event a distinct loader ID while
preserving the frame's original loader.

A held navigation keeps a second push queued. `Page.stopLoading`
cancels both pending commands and leaves the old document and both
histories unchanged. The next push must succeed. The browser checks
the stop signal under the target registry lock before dispatch, then
releases the lock for the synchronous page operation. After dispatch
a stop has no pending transfer to cancel. If the browser cannot
publish a confirmed push, retire the document before more commands.

Hydrogen and the static browser both kept the blank tab's global
and advanced its history on each push, with no second hash change
for a repeated URL. The direct host kept the global but reported
a loader and no history growth. Removing the fragment with a fresh
`about:blank` navigation replaced the document in both Hydrogen and
the static browser. In that case the new static page reported one
entry while Hydrogen carried the prior count into the new page.

Before scripts run, the [static page](https://github.com/laputa-systems/vanadium/tree/1ddfcb00175485df19b4611aa34835a4ba9dfbc4/tools/libweb-probe#same-document-history)
gives the document its current session entry. LibWeb had treated the
first fragment change as an operation on the initial blank document.
Run `--case history` for a fragment link followed by `replaceState`
and `pushState`. Observe one hash change and history length deltas
of one, one and two. Hydrogen also counts its initial blank entry.
The [window](#keyboard-history-navigation) also traverses HTTP
entries. Full session history restoration remains open. The
initial entry of a same-origin blank iframe can be replaced without
advancing the parent's history. Rejecting that update cost two
sample documents. With it, both profiles returned to 127/134 and
passed 6,908/6,908 in Shadow DOM's declarative getHTML test.

### Page-initiated document navigation

Run `--case activation` to follow a link, submit an order by GET and
open the receipt through script. Check the trusted click at each
step. The query must include the clicked submitter, exclude disabled
inputs and replace the old query on the form action. Each document
checks the previous URL during parsing. Hydrogen r2 passed. The
direct host sent the right requests in isolation. Its CDP adapter
timed out waiting for the first post-click load event here. The
standalone Tinyland check repeats the order without a CDP listener.

LibWeb may ask the UI to finish the unload decision after user input.
The page adapter completes the local check only on an active top-level
document without a child or a beforeunload listener. The static probes
reject both a possible prompt and a POST form. Fetch submissions use
a different path. A navigation carries no grant of user activation.

Run `--case navigation` on the static browser. A timer calls
`location.replace` and then the next page calls `location.assign`.
Check each document request, loader change, frame ID, title, history
entry and fresh document-start state. Reject a redirect off origin
before the second server sees a request. During a held load the old
page must still run a timer and finish a fetch. Stopping the load
keeps that document and its history.

Exercise two races in the same journey. Queue a fragment push on
the client while an earlier document load waits. Supersede that
load from script. The push runs first, so the script's old source
entry can no longer start a GET. Then hold an image inside the
replacement parser. Queue an evaluation and use a browser command
as a barrier before releasing the image. Only the old document
may see that evaluation or return its result.

The [host](page-navigation.patch) resolves a path and optional query
against the committed HTTP or HTTPS document. It checks origin on each hop
before cookies and dispatch. Push and replace both require the
original target and history entry. A new document gets a new command
channel. The browser services the old page while fetching and drains
a snapshot of its queued commands before commit. Never replay them
in the new global. This trial covers top-level GETs under the default
referrer policy.

Run `--case origin-navigation` for script navigation between two
loopback origins. Start on a path with a private query. Seed local
storage in both origins and Lax and Strict cookies at the destination.
Check the server's headers, the request reported by DevTools and the
values visible to the destination's first script. The two hosts use
separate storage. Changing only the port still changes origin, but
keeps the site and both cookies. Crossing from `127.0.0.1` to
`localhost` sends only the Lax cookie. The referrer in both cases
is the source origin with a trailing slash.

The [browser](location.patch) resolves a same-origin path against the
committed URL. For a new origin it requires a canonical HTTP URL with
a literal loopback host or `localhost` and checks the port before any
request. A script can propose a destination. Only the browser supplies
the source and filters the referrer, for both the GET and the next
document. Each redirect must stay at the selected destination origin.
The trial still excludes prompts, URL credentials and fragments on a
different document.

In `--case origin-retry`, cache a stale response with an ETag.
Return an unrelated validator on the 304. Check the browser retries
without the validator and loads the replacement body. The cross-site
GET, validation request and retry must all omit the Strict cookie
even though the new document sees both cookies.

Hydrogen, direct Ladybird and the static browser reached the second
document of the SDK lifecycle fixture. For a timing control, hold the
response to `/next` for 750 ms. After the server receives that GET,
evaluate `JSON.stringify([document.URL, window.standing])` with
`window.standing` set in the original document. Both Ladybird hosts
returned the original URL and value before release. Hydrogen waited
and returned the new URL and null. Wait for `Page.frameNavigated`
to inspect the replacement reliably across hosts.

### Reading the live document

The static page sends its active document to [one Rust traversal](https://github.com/laputa-systems/vanadium/tree/2346f74308377f555acd07e8d1dc9a69fd258d66/tools/libweb-probe#reading-the-live-document).
It enumerates connected nodes and attributes and counts listeners.
The host still validates each record and owns the serialized result.
A callback can refuse a record. The walker stops before reading the
next one. The page uses the donor's abort-on-panic release profile
for inspection and key dispatch. Neither may unwind through C++.

The old and new walkers both passed `navigation --snapshot`. The
13 records covered a script-edited style, SVG, text and a comment.
The fixture refused every position in turn. The lifetime check
preserved node identities through young and full collections and
then observed the replacement text after XHR. It ran 37 collections,
six young. With the new walker the 60 sample and 356 protected rows
matched the previous run byte for byte, including five outstanding
margin cases. The shell bytes also matched. The four C++ facade
objects shed 2,285 text bytes. The full browser grew 75,936 bytes.

### Keyboard and text input

Only the private build applies [the dispatch patch](keyboard.patch).
[The browser](keyboard.rs) accepts up to 4096 UTF-8 bytes through
`Input.insertText`. For `Input.dispatchKeyEvent` it supports
unmodified lowercase ASCII letters, digits, Space and Enter. Supply
matching text on `char` or `keyDown`. Only use one of these paths
per stroke. Send `keyUp` to finish a stroke. The split path starts
with `rawKeyDown`. The pinned form helper instead sends a textless
`keyDown` with the physical code and Windows virtual key code, then
`char` and `keyUp`. It uses Shift for uppercase ASCII letters.
When supplied, the native virtual key code must match for split input.
Backspace has only down and up phases. Ctrl+A requires `KeyA`,
virtual key 65, modifier 2 and exactly one `selectAll` or `SelectAll`
command on raw keydown. Release it without commands. General
modifiers, other shortcuts, repeat and IME remain open.

The `keyboard` journey requires separate trusted keydown, keypress
and keyup, one edit per character phase and a trusted Unicode edit.
Canceling beforeinput prevents a third edit. Inconsistent requests
fail before dispatch. Space scrolls while held and the browser
observes one scrollend after release. At `bea13f23` the first
key request returned CDP error -32601.

### Computed accessibility

The embedded browser asks LibWeb for the current document's computed
roles, names and descriptions. The renderer maps light DOM entries
to its snapshot keys. The browser validates preorder and resolves
keys against the same document's backend IDs. Unknown or duplicate
keys fail the request. The existing value size and node limits apply.
Use `--case accessible-controls` with Hydrogen r2 and both browser
builds. The fixture checks a label, a hidden button and the identity
of a button renamed by trusted input. This covers the top document's
`Accessibility.getFullAXTree`. Subframe traversal, partial trees and
accessibility notifications require separate checks.

`DOM.resolveNode` takes one frontend or backend ID for the current
document. It binds the corresponding snapshot index in the main realm,
using the session's ordinary Runtime object quota and release rules.
`DOM.getBoxModel` reads committed element boxes in viewport CSS pixels.
The rectangles are axis aligned and omit elements without a committed
box. Rotated corners and fragmented inline geometry are outside this
check. The journey compares a resolved input with the page's own node,
checks group release, verifies all four edges of a styled block and
requires a hidden control to have no box. The submit button's border
must also agree with its independent content quad before activation.

The private build overrides the unpublished `web-protocol` crate and
builds both processes with the same [Vanadium revision](vanadium.rev).
External exhaustive matches must handle `ToPage::Accessibility`, `ToPage::ResolveNode`,
`KeyboardInput::SelectAllDown`, `SelectAllUp`, `ShiftRawDown`,
`ShiftCharacter` and `ShiftUp` when adopting that revision. Keep
the normal workspace's Cargo pin independent of this build.

### Text insertion

The `insert` journey compares an empty text insertion at a caret
with one over selected content. At a caret Hydrogen accepts the
command without firing either input event. Over a selection it
dispatches a trusted, cancellable beforeinput and deletes the text
only if allowed. The embedded build matches those observations.

The [facade check](https://github.com/laputa-systems/vanadium/tree/2346f74308377f555acd07e8d1dc9a69fd258d66/tools/libweb-probe#keyboard-and-text-input)
also moves focus inside handlers. For a combined stroke, changing
focus during keydown edits the second field. The same is true of
changing focus in beforeinput during text insertion. In both cases
the pinned Hydrogen browser agreed. One difference remains. With
two inputs, let a keypress handler focus the second and send raw
keydown, char and keyup for `d`. Hydrogen returned to the first and
appended `d`. The trial kept the second focused and inserted nothing.

### When the client is silent

An empty request check can now return a single nonzero relative delay.
The page asks for the earliest timer or requested frame. A pending
abort or ready work requests a prompt check. The [browser](scheduling.patch)
keeps at most one deadline per document. It waits at least 4 ms,
checks for closure and responses before the turn and rotates the
tab queue afterward. A fresh check replaces the deadline. Idle and
navigation clear it. An unsolicited packet, zero delay, wrong request
ID or attachment fails protocol validation. A wake grants no network
access. Transfers still need browser approval.

The `silent` case in [journey.py](journey.py) sends no commands
between scheduling and receiving the final network event. A timer
and frame start the first GET. Its response starts another timer
and frame. A microtask starts a second GET. Check the server paths,
user agent, request IDs, both status codes and bodies, callback
order, DOM and changed pixels. A separate timer aborts a pending
request. Observe the cancellation before releasing the response and
check that its late cookie never appears. The abort handler must
start another GET on the same page, with a new request ID and the
expected status and body. A network completion can precede the
script callback. Wait up to five seconds for that callback after
the network event. This checks that the browser consumed the
canceled serial and released the transfer slot. The previous browser at
`2a2e63a6` timed out waiting for the abort. The earlier request-only
test at `003c42c6` timed out waiting for the first GET. The test runner
terminates the browser on failure and drains empty page groups.

A [separate facade check](https://github.com/laputa-systems/vanadium/blob/1e8a707a6ed693c7016099f53cb37ee5172fae81/tools/libweb-probe/requests.c)
arms 400 ms and 30 ms alarms. The earlier deadline must win and
clearing it must restore the later deadline. Twelve runs passed
against the static archives. Moving the early alarm to 600 ms failed
the first check. Omitting cancellation failed the second. The final
check also clears the 400 ms alarm. Only a longer deadline or no
deadline may remain. This passed 24 runs and failed without the last
clear. A longer internal timer remained in the trial.

### Sharing public suffix rules

A numeric loopback address does not exercise suffix lookup. The static
pool test also visits `localhost` with one and ten tabs. Both spellings
must complete an XHR and a callback fetch on tab ten. The host supplies
each response. The [named fixture](https://github.com/laputa-systems/vanadium/blob/2346f74308377f555acd07e8d1dc9a69fd258d66/tools/libweb-probe/requests.md#concurrent-transfers)
keeps preload decisions. The isolated HTTP-only origin has no dynamic
HSTS history. Without the fixture provider a missing RequestServer
upgraded every localhost XHR to HTTPS and the origin check rejected
it. Other hosts and ports cannot use this channel. Real profiles need
browser-owned policy. The [HSTS control](https://github.com/laputa-systems/vanadium/blob/2346f74308377f555acd07e8d1dc9a69fd258d66/tools/libweb-probe/lifetime.cpp)
keeps the provider's answer before activation, for other hosts and
after teardown. A positive preload answer still takes precedence on
the active fixture host.

[LibURL](suffix.patch) still normalizes the host, handles the final
dot and walks the domain labels. For each candidate suffix it lends
the bytes to [the lookup](suffix.rs). The boundary rejects null,
empty and oversized spans before reading. A lone dot is never a
suffix. [The generator](suffix-index.rs)
uses the host's `publicsuffix` and IDNA versions with the [browser
list](../../../crates/url/src/effective_tld_names.dat). For every listed
name and parent it asks the host matcher about the name itself and an
unlisted child. Check the exact name before inheriting a wildcard from
the parent. This preserves explicit exceptions. A single unknown label
is a suffix only when the caller requests the implicit star.

[Build and test](suffix.sh) an immutable index in the private URL
crate. Compare it against the host matcher with both star policies
over the ASCII rules, parents, child and grandchild probes and
trailing dots. The static facade tests need a separate URL archive.
The browser links its existing URL crate once and rejects libpsl,
libidn2 and libunistring in the map. The independent source review
covered the callback and the fixture's provider lifetime.

These three builds used Vanadium `8825808`, a blank tab and the
same HTTP menu in fresh processes. The values sum renderer
`RssAnon` in KiB from `/proc/PID/status`. Calling `suffix_lists()` in each
page materialized two runtime lists. A ten-tab IP check missed the
extra 38 MiB. The final table contains 10,725 names and offsets
into read-only bytes. It needs no per-page list construction.

| Page lookup | File bytes | One localhost tab | Ten localhost tabs | Ten IP tabs |
|---|---:|---:|---:|---:|
| Original libpsl | 165,956,376 | 15,296 | 85,936 | 85,944 |
| Host runtime lists | 165,335,664 | 19,228 | 125,252 | 85,892 |
| Host index | 165,565,864 | 15,288 | 85,848 | 85,860 |

For the original comparison, link the pinned PublicSuffixData object
and the three native archives from `35a9ee22` with that probe.
For the runtime-list comparison use the host matcher from the index
test as the callback. Run `pool.py` as above and compare the
`with blank` lines. Pool charges, file mappings and browser RSS are
separate measures. These observations establish no memory budget for
real sites.

The crawler and profile journey caught a separate regression at
`8825808`. Serializing the host of a data URL triggered LibURL's
missing-host assertion. The static `navigation --opaque` case now
checks the exact URL and opaque origin. The final browser below
checks the host only for HTTP.

The change deliberately aligns the page with browser policy. For
the comparison take both lists, remove `!` and leading `*.` from each
rule, convert to ASCII, and add each base, `fixture.` child and
`next.fixture.` grandchild. Include `local.invalid`, `invalid`, `test`,
`localhost`, `co.uk`, `github.io`, `a.ck`, `www.ck` and `ck`. On 31,463
distinct names, `psl_is_public_suffix2` with both sections and the
implicit star differed from the host matcher 476 times. Applying
the host matcher to the donor list instead changed 173 answers.
The 307 same-list differences were all wildcard bases. For example,
`*.kawasaki.jp` needs a label in place of the star under the
[list format](https://github.com/publicsuffix/list/wiki/Format).
The host rejects the bare base as a suffix.

| Input | SHA-256 |
|---|---|
| Chromium list in the host | `d4d5c24befb4a21306ace7f28cb04d35121d90f300f8c56c442937f9d1b5e278` |
| Donor `libpsl-public_suffix_list-bfd12e.dat` | `fec2c726dc5f1fe42e863e41299e58954565ddf85eec7681abade762274c236d` |

### Origin changes with a pending transfer

After both crawls, [the static pool test](pool.py) opens two
independent loopback servers on different ports. A sibling at B
stores its own marker. A new tab at A must start without it. The
new tab writes A, starts an XHR and navigates to B while A holds
the response. Repeat from B back to A with a second pending XHR.

For both moves, match the canceled request ID and the destination
document URL and loader ID through the load event. Before releasing
the response, check that the old PID and renderer cgroup are gone.
Check the new renderer's limits and require the same sibling and
blank-page processes throughout. After release, reject any late
cookie and require the destination's own marker. Cookies share a
host across ports. Only the storage assertion distinguishes the two
origins. This checks top-level replacement on loopback. Nested frames,
redirect chains and general isolation review remain separate.

### Address limits and link checks

LibGC originally reserved 1200 MiB of sparse tables in **every**
process before entering `main`. The network worker then faulted while
growing its stack under the unchanged 384 MiB address limit. In
[page-tables.patch](page-tables.patch) the page process alone selects
the tables before startup. The facade refuses to start without them.
The [facade tests](check-static.sh) require that refusal, then exercise
navigation, smoke, requests, scroll, solid pixels and text in separate
empty roots. The browser-death test also checks virtual size against
the network worker's hard limit during a live request.

The [link report](measure.sh) counts distinct objects with positive
input text sections in mold's map and sums those section bytes. Count
a Rust static library's contents once, including bundled dependencies.
Archive membership does not identify the language or prove a capability
is available. The report excludes data, symbols and debug information.
The map must retain the facade, LibGC, LibJS and LibWasm Engine.
Text from the control JS engine, either JIT, Fontconfig, Vulkan,
libpsl, libidn2, libunistring or the native JPEG encoder fails the build.

### Static results

On 2026-12-29 the browser linked a 163,871,160 byte static PIE,
SHA-256 `1bbb76776624831853f51b7fd0e6436920b46a5325a2f5ce6bc449714dc5ea59`.
This identifies one local build. For this run the [page facade](https://github.com/laputa-systems/vanadium/tree/3d90456efb029a6797590586ec12d0733c253003/tools/libweb-probe)
and [navigator binding](navigator.patch) were rebuilt together.
The host and static controls use the same donor archives.
The Crabc build was 164,305,392 bytes, SHA-256
`3e2782e7d944f0ebbd3406a4befa6db730d57b8e9c7dad2f4ce6acb09a48adac`.
A second static replay reproduced both binaries and the musl link
inventory byte for byte. Both report `2004d4fa6df9`. To repeat the
build label, start a
disposable worktree at that revision and overlay this revision's
`oracle/harness/engine-page` there. Both links read HEAD.
The page-linked shells matched the [first portable pair](#portable-donor-inputs)
byte for byte. Each passed all 93,004 admitted cases with the
[page environment](../engine-js/README.md#crabc-on-x86-64).
That grade excludes browser integration.

* The facade passed its navigation, input, form, storage, viewport,
  emulation and pixel checks. Both deep-tree and missing-table
  refusals passed. The browser passed all 99 journeys in each mode, including 19/19 local pages,
  trusted input, a Greek XHR reply, cancellation, late-cookie rejection
  and local storage across restart. The Greek page changed from PNG
  `4fbff8eb` to `ce7683ec`, matching the shared build. All four
  [TodoMVC applications](#four-todomvc-applications) also passed.
* [The crawler](pool.py) passed both passive and instrumented
  Shadowdriver journeys and the [four-tab render pool](#awaiting-script-results).
  Each ran with two executables in a fresh
  isolated root. Only the test and browser binaries
  supplied application code and resources. In passive mode ten tabs and the initial
  page used 88,764 KiB of anonymous RSS in one snapshot. The renderer
  pool peaked at 107,782,144 bytes charged and the whole trial at
  150,786,048. Neither limit recorded an event during either crawl
  in that run. A repeat peaked at 107,548,672 renderer bytes.
  On the `48ed3709` build one passive crawl failed on admission with
  `net::ERR_INSUFFICIENT_RESOURCES` before reaching ten tabs. Four
  successful trials spanned 122,249,216 to 209,793,024 renderer
  bytes. No huge-page counter was collected on the failed run.
  The opt-out removes one source of variation. The cause of that
  refusal remains open.
  File-backed RSS sums shared pages more than once. Group charges
  include kernel memory and can omit cache pages charged elsewhere.
* [Both origin changes](#origin-changes-with-a-pending-transfer)
  retired the old renderer before the late response. Both markers
  survived and the sibling stayed live. No renderer group remained
  on exit and neither budget was exhausted.
* Deliberate page and aggregate pressure then produced one group kill
  each. The page test preserved the other tabs. Both tests loaded a
  replacement. The aggregate check uses a fresh renderer pool inside
  the same trial group. File pages left by a retired renderer can
  otherwise make the starting charge exceed the single-page limit.
  One Crabc repeat at Vanadium `5f0a3a2b` failed to open the
  replacement after the aggregate kill. The browser reported EOF
  during navigation and CDP rejected the viewport request. Three
  complete reruns passed. Running `aggregate` ten times with a new
  delegated pool for each trial passed on each libc. The cause
  remains open. Keep the immediate replacement check.
  Killing the browser during a pending XHR left no live
  page or network worker. Network virtual size was 132,228 KiB under
  the original 393,216 KiB ceiling. The renderer alone had roughly
  97 GiB of virtual mappings, 64 MiB extra address headroom and a
  separate 64 MiB no-swap charge cap. See [limits](#renderer-limits).
* Both profiles in the [web sample](#paired-web-sample) passed
  134/134 required assertions and 9/12 CSS relations. The [first static
  build](https://github.com/laputa-systems/manganese/tree/882a87c9/oracle/harness/engine-page#static-results)
  passed 113/134. All ten previously complete documents matched their
  earlier results. Both observers, abort, ranges, selection and shadow DOM
  now complete. The [child document](#local-frame-behavior) in the custom
  elements test added five passes. A GET form targeting a named child
  added the last two in the directionality test. With
  [indexed PNG](#same-origin-png-jpeg-and-webp-files) the fixed background image
  matched its reference. For custom elements, form directionality
  and the CSS image, a process trace on an
  [earlier build](https://github.com/laputa-systems/manganese/tree/adde8d11/oracle/harness/engine-page#static-results)
  identified all three as renderer assertions.
  The first two called the default navigation handler at
  [Page.cpp:2218](https://github.com/LadybirdBrowser/ladybird/blob/1f8ec02e2e85d75e49e53f60400306f667f28ce9/Libraries/LibWeb/Page/Page.cpp#L2218).
  The CSS image required a resource loader at
  [Fetch.cpp:204](https://github.com/LadybirdBrowser/ladybird/blob/1f8ec02e2e85d75e49e53f60400306f667f28ce9/Libraries/LibWeb/CSS/Fetch.cpp#L204).
  Three CSS relations still failed. The sample cannot
  promote a protected pass or qualify a web area.

### Remaining native code

Of 961 C++ inputs reported by Ninja, 676 contributed 4,896,420 bytes
of text across 19 Ladybird components. Six additional facade objects
contributed 209,274 bytes. Some of the largest inputs follow.

| Input | Objects | Text bytes |
|---|---:|---:|
| LibWeb bindings archive including bundled Rust | 178 | 40,416,983 |
| Skia | 615 | 4,359,252 |
| LibWeb C++ | 360 | 2,993,431 |
| OpenSSL crypto | 858 | 3,461,957 |
| ICU internationalization and common | 321 | 1,845,003 |
| HarfBuzz and subset | 48 | 910,013 |
| FreeType | 29 | 551,034 |
| LibFetch C++ | 52 | 474,712 |
| GNU C++ library | 88 | 402,401 |
| AK C++ | 38 | 287,420 |
| LibWebCommon C++ | 58 | 114,754 |
| LibUnicode C++ | 29 | 302,837 |
| Compositor C++ | 12 | 165,469 |
| LibCore C++ | 27 | 113,004 |
| LibGC C++ | 15 | 119,517 |

The map also contains 27,687,488 bytes of ICU data outside the text
totals. At `d51e0380` the disabled Wasm JIT still contributed 395,533
text bytes within the Rust archives. Removing the compiler reduced
the file by 625,728 bytes in the measured builds. The host and
renderer limits stayed in effect. No executable-memory permission
was added.

The two font files carry their own notices. Preserve them on import.

| File | Copyright and license | SHA-256 |
|---|---|---|
| SerenitySans-Regular.ttf | SerenityOS developers, 2021, BSD-2-Clause | `cb6d40cf3c6f143ac40fd8e9fae1806256429b49efd748e71db38ee4d4beeead` |
| NotoEmoji.ttf | Google, 2013, OFL-1.1 | `2a9f7623ab96cd6e82f90257ccd1bd4fe66ea982a0acf70d0d7aa1166e2c0885` |

Keep [Ladybird's notice](../engine-js/LICENSE.ladybird), individual file
headers and the installed vcpkg `share/*/copyright` files with the
corresponding sources for review. This trial has no distribution bundle
or clearance. The [integration plan](../../../docs/roadmap.md#bringing-the-engine-into-the-browser)
orders removals and replacements by the actual consumers.

## Collector and page lifetime

The embedded experiment uses Ladybird's LibGC. The independent source
review covered the pinned LibGC tree
`f114fdc47f108f084cd6f5bfe2b4690a56595696`, [inline reclamation](decommit.patch)
and the [page-only tables](page-tables.patch) against Manganese
`882a87c9` and Vanadium `d970dc0`. A follow-up covered the
[weak-token change](weak-tokens.patch). Independent review of
collector lifetime closed for one page per process at Manganese
`7bf882a6` and Vanadium `1562265`. That included callbacks, cancellation,
paused tasks and Stop. Recheck changes that affect these paths. The
review did not qualify VM reuse, the control heap, the browser sandbox,
the final linked runtime or all transitive host calls.

* The page thread owns the heap. The facade keeps explicit roots for
  the traversable and document. Borrowed data lasts for the synchronous
  call. A Rust container that keeps a cell longer needs an explicit
  root or a traced edge. Stores into old objects must dirty the owner
  card, including references in external storage.
* Host frames can hold temporary cells. Keep stack scanning enabled
  during page calls. Only [the isolated interpreter test](registry.rs)
  forces movement, between scripts while the VM owns the active global
  context. It compares addresses before and after collection and uses
  the previously registered tokens again.
* Only the page role reserves the descriptor and card tables. The
  marker count must be one before any code caches it. Reclaim discarded
  blocks inline. Linux can retain the pages after a lazy discard.
  Continue to enforce the page and pool charge limits.
* A worker closes its outstanding requests and drops both roots at Stop.
  Process exit ends the lifetime. Do not reuse the VM after Stop or
  initialization failure.

The mixed test found a retention difference. Registering a target as
its own unregister token kept it alive through full collections. A
dead token could also remain reachable through a live target.
[ECMAScript](https://tc39.es/ecma262/multipage/managing-memory.html#sec-finalization-registry.prototype.register)
distinguishes these weak references from the held value. The patch
visits only the held value strongly, clears each dead slot at sweep
and retains live token chains by identity. It registers surviving
slots with the moving collector. Only dead targets queue cleanup.
No Web API promises a cleanup deadline.

### Reproduce the collector checks

Use [the static browser environment](#reproduce-on-threadripper).
Set `FORGE_ROOT` to Vanadium's unpacked
[compiler pin](https://github.com/laputa-systems/vanadium/blob/844c839/docs/roadmap.md).
Run the two compiler checks on Threadripper.

```sh
export FORGE_ROOT
for compiler in llvm forge; do
    agent-admit --memory-max 2G --wait 30m -- cpu-slot run --cpus 2 -- \
        sh "$p/gc-tests.sh" "$compiler" || exit 1
done
```

[The standalone tests](gc-tests.sh) use the upstream Rust unit
configuration, the pinned inputs and a pruned lock with identical
package versions and checksums. They do not link the browser allocator
or AK's C++ math shim. Both LLVM and strict Forge passed 33 tests in
debug and release. With the inline reclamation patch removed all 32
upstream cases passed and [the added case](block-reuse.rs) detected a
decommit thread. It checks 16 discard and reuse cycles in one pool.

The static build also runs the upstream C++ and Rust API tests against
the browser's actual link inputs. [Both link maps](gc-link.sh) must
retain the patched table initializer and Rust reclamation code.
`LIBGC_VERIFY_MINOR_GC=1` makes the collector check reachability
during young collections. The full suite uses the upstream default
virtual reservation. The tail-capacity test requests that entire
range. Applying the page's 16 GiB primitive storage limit to it fails.
Run the upstream `cage_*` subset separately at 16 GiB, as the donor's
CMake configuration does. The browser keeps the smaller reservation.
All 168 checks passed, as did the two smaller reservation checks.

The [lifetime test](https://github.com/laputa-systems/vanadium/blob/381614a84bb5d710b332f40cc91dc8cf792e4b94/tools/libweb-probe/lifetime.cpp)
checks both table pointers before use, refuses a second initialization
and refuses to reopen after Stop. It keeps an HTTP request pending
across allocations and collection, checks a chain of weak maps and
inspects the object fields through the facade. The response must still
change the DOM and run its microtask. Ten runs recorded 31 collections
each, including four minor ones. The old build retained a token after
its last strong use. The fix passed both the indexed unregister checks
and the [moving test](registry.rs).

At Vanadium `1562265` the test releases the script's last reference
to the active request, aborts before and after the host takes a
request and closes with a transfer pending. It checks paused tasks
and 97 microtasks that need several turns. Twelve runs delivered all
97 in four turns, each with 35 collections including five young ones.
The previous scheduler requested a wake even for a paused queue.

[The shell build](page-shell.sh) selects the AK and LibJS artifacts
from the same Cargo invocation as the page. To compare it with the
[static interpreter](../engine-js/README.md#static-interpreter),
set `DONOR="$page/engine-js"` before entering the pinned grader's
subshell. Export `MANGANESE_PAGE_TABLES=1`, `LIBGC_MARKER_THREADS=1`,
`LIBGC_PRIMITIVE_STORAGE_CAGE_GIB=16`, `LIBJS_JIT=off` and
`LIBWASM_JIT=off`. Run `grade 4 "$DONOR" views-a` and `grade 4 "$DONOR" views-b`. Use the
[complete comparison](../engine-js/README.md#dataview-bounds).

Both before and after the weak-token change, the shell linked with
the page inputs passed the same 92,983 of 93,004 cases. It preserved
all 28,349 control passes. The 21 failures had byte-identical
diagnostics. The shell repeated that result after removing the
Wasm compiler. Adding [text imports](../engine-js/README.md#text-modules)
raised the count to 92,990 on two runs. The [DataView change](../engine-js/README.md#dataview-bounds)
brought it to 93,004 on two runs. The runtime journey now checks
the same getter behavior in a confined page. Browser execution
and web conformance still have separate checks.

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

### Whole web areas

For the [static browser](#reproduce-on-threadripper), select one
exact name from Vanadium's `conformance/web.tsv`. For example

```sh
run_page_trial "$p/sample.py" --limits delegated --browser "$browser" \
    --engine "$VANADIUM" --area dom/lists
```

This runs both profiles over the entire area in target order,
including observation-only documents. The report counts every
required case in the denominator even when its page times out,
cannot load, or reports the wrong names. It scores reference pairs
against the specified equality or inequality. Observations never
increase either score. The summary requires identical per-document
results. A protocol or cleanup error stops the run without a summary.
With neither selector, the script runs the original 30-document sample.

Two profiles agreed on each of these whole areas across the static
builds. CSS Box and CSS Backgrounds use the browser with image
loading. The other rows retain their earlier measurements.

| Area | Documents | Required passed | Observations |
|---|---:|---:|---:|
| dom/abort | 2 | 2/2 | 0 |
| dom/collections | 11 | 55/55 | 0 |
| dom/lists | 5 | 188/188 | 1 |
| dom/traversal | 17 | 1599/1607 | 0 |
| css/css-box | 16 | 16/16 | 0 |
| css/css-backgrounds | 373 | 113/361 | 12 |
| css/css-color | 241 | 219/229 | 12 |

The three CSS Box pairs with replaced elements required PNG images.
Both profiles now meet all sixteen relations. In CSS Backgrounds
both profiles met 113 relations, missed 33 and reported 227 pairs
unsupported. Of those, 205 use vector background sizes. The PNG
decoder does not provide SVG paint. Three unsupported cross-realm
TreeWalker pages account for the eight outstanding
traversal cases.

At `f98f2160` the `dom/abort` renderer exited on `reason-constructor.html`.
Event timing requested random bytes from OpenSSL after confinement
during blank frame creation. The extended `runtime` test also lost the
renderer. The static overlay now routes LibCrypto's Rust
`fill_with_random` through the existing page generator seeded before
lockdown. The same tests passed with the original syscall filter.
This change covers that byte source only. Other OpenSSL operations
still need separate qualification.

These are browser measurements in addition to the development
contracts. They leave both Vanadium's protected set and its
independent engine scores untouched.

### Embedded web canary

Install the same pinned inputs as for the sample. From the checkout root,
use a longer slot for the full run and a private scratch directory for
both profiles. The browser must remain unchanged until the run finishes.

```sh
export TMPDIR="$PWD/.work/tmp"
p=oracle/harness/engine-page
browser="$TMPDIR/engine-static/page/manganese"
cpu-slot run --cpus 1 --timeout 7h -- agent-admit --memory-max 384M --pids-max 128 --wait 30m -- \
    unshare -Urn python3 -B "$p/sample.py" --limits delegated --canary \
    --browser "$browser" --engine "$VANADIUM" >"$TMPDIR/canary.tsv"
```

For a shorter check add `--contracts` or one `--area dom/lists`.
Neither selector reports an overall score. The protected check still
requires every protected pass. Without `--canary` the original sample
and comparison commands keep their existing capture protocol.

The full run checks the target digests and reconciles every area with
Vanadium's `conformance/web.tsv`. It visits all 1,699 scripted documents
and both sides of all 3,848 reference pairs per profile. Each profile
must first report a fresh named pass and intentional failure from the
pinned harness and reproduce known pixels in a fresh control page.
The script names must match the target exactly. A report fingerprint
covers observations as well as requirements.

The canary gives the page up to 20 seconds to return its script
report, as in [the Hydrogen grader](../wpt/capture.py). A two-second
poll raced a two-second timer in the inert base element case in
Shadow DOM. It passed once and timed out once on the direct host.
The shorter sample still polls for two seconds. Keep timeouts,
disconnections and incomplete reports distinct. A late or missing
report earns no passes.

Each reference capture uses the WPT readiness check for fonts, two
animation frames, viewport and pixel ratio, pending tests and running
animations. [The host decoder](pixels.py) validates the static browser's
800 by 600 RGBA screenshots and hashes decoded bytes. A missing or
unready capture cannot satisfy either a match or a mismatch.

Read each document row as area, path, outcome, script score or marker,
details and report fingerprint, separated by tabs. Unreported cases
stay in the denominator. A lost renderer earns zero for the page and
makes the command fail. The canary can continue after a closed renderer
channel during observation. Unexpected protocol errors and failed
cleanup stop it immediately. Different profiles prevent a joint score,
even if the pass totals match. On agreement, compare all 30 area
fractions at equal weight alongside the total out of 177,296. These
results leave the separate feature contracts and their qualification
rules unchanged.

The initial two-second trial used the static browser at `b0ba7e9b`
(SHA-256 `1fedb9f2d0ebdbb680eb84eab150bc7651fcb75459f206de53af501376158c3c`).
Both profiles visited all 5,547 documents. Each counted 162,331
required passes, with 10 script disconnections and one lost reference
case. The pool reported two group kills. The observation-only
`intersection-observer/animating.html` timed out once and completed
once. The command returned failure.

The 20-second run used the browser at `c7e4ca2f` (Vanadium
`6f826bf0`, executable SHA-256
`b5e3c59e0aa1c4851cc992daac7436d3249ae471fe63ae13742136dc70a0b434`)
and the driver at `eceb0a90` (source digest `cab1548a2f0c`).
Both profiles reached the end. Each passed 171,851 of the 173,804
required scripted cases. Of 1,699 script documents, 1,646 completed,
23 were unsupported, 18 incomplete, nine timed out, two disconnected
and one failed. The first profile met 2,661 of 3,492 required reference
relations and the second met 2,662. CSS Box, DOM abort, collections,
lists and traversal met all required cases in each profile.

The comparison failed. The first profile lost the renderer during
the reference capture for `css/css-grid/abspos/positioned-grid-items-negative-indices-002.html`.
The second matched. In a single fresh browser, 16 repetitions of
`positioned-grid-items-026.html` followed by the two negative-index
cases matched all 48 relations. That repeat does not establish why
the full profiles differed.

Both profiles lost the renderer during navigation to the same two
custom element documents. Repeating each twice under the same limits
reproduced both losses. The renderer pool's group OOM counter advanced
only on `form-associated/ElementInternals-target-element-is-held-strongly.html`,
which retains 100,000 element internals and checks the shadow roots.
The loss on `append-children-to-new-parent-cycle.html` remains
unexplained. Preserve both losses in the inventory.

With the Crabc browser from `59bdcd5b` (executable SHA-256
`ff3c0035deeda2017b1e9d8dc3b3020e02a7d210c1b10082a2f838084bc4deef`,
driver digest `5d96c47ec4f5`), the two profiles produced identical
rows for all 5,547 documents. Each counted 171,985/173,804 scripted
passes and 2,662/3,492 required relations. Five areas were complete
and the mean across all 30 areas was 87.88%. These are diagnostics
from a failed canary.

Both profiles lost the two custom element documents above, the forms
case `the-select-element/options-length-too-large.html` and the table
case `processing-model-1/span-limits.html`. The pool reported six group
OOM kills across the two profiles. The total cannot assign causes to
individual documents. Each profile completed 1,650 scripted documents.
Four timed out, 19 reported incomplete results, 21 were unsupported
and `dom/nodes/moveBefore/nonce.html` hit an unsupported response policy.

The local server reported a separate error at shutdown. A request for
`/dummy.css` returned 404. The pinned
[DOMParser document](https://github.com/web-platform-tests/wpt/blob/ce7ec4ba11aa2ceac6c330dbde92af3caa1494bc/domparsing/DOMParser-parseFromString-html.html#L71)
contains that import inside parsed markup and returned 10/10. Its
assertions only cover synchronous script discovery and execution
in that example. Record the request independently of the score.

For a completed pair the driver checks the browser digest before
printing each profile's diagnostics to stderr. A page lost from
either profile fails the run even if the other one completed it.
Server shutdown now preserves that error alongside any missing
resources. The area summaries on stdout still require agreement.
With the same executable, `--canary --area dom/collections` returned 55/55
twice. `--canary --area html/semantics/tabular-data` returned 157/163 twice and
exited 1 with both losses on `span-limits.html`.

### Imports in parsed documents

The [detached import journey](journey.py) parses a style containing
`@import` in a separate HTML document. A fetch from the active document
gives the server an ordering check. The server must see that fetch
before any stylesheet request. After adoption it must see exactly
one stylesheet request and the live element must take the imported
color. Run `journey.py --case detached-import` with the browser and
memory limits used above.

The [loader change](detached-import.patch) completes the import without
starting a fetch when its document lacks a browsing context. Adopting
the style creates a new sheet. Hydrogen r2 passed the journey. The
previous Crabc build and the pinned direct Ladybird control fetched
the CSS too early. The new Crabc and musl browsers passed in both
modes. With the new Crabc build, `--canary --area domparsing` returned
the same 64 rows twice with no missing resource or lost page. Each
profile counted 1,763 of 1,845 required cases, 61 completed documents
and three unsupported documents. The parser example still scored
10/10. The full run above remains a failed diagnostic.

### Protected web cases in the browser

```sh
run_page_trial "$p/sample.py" --limits delegated --browser "$browser" \
    --engine "$VANADIUM" --contracts
```

Use Vanadium's [contract list](https://github.com/laputa-systems/vanadium/blob/c4c597b1cc5841ed250929bdd0da21bf2ce09344/conformance/web-contracts.tsv)
with the same pinned targets as the sample. Both profiles must agree
on every result. The command exits 1 and lists the documents with
missing required passes. An empty list, a duplicate or a path without
a required case in its protocol fails selection. Changing the current
working copy of the list changes the selection.

At `f98f2160` the browser met 172 of 178 relations. The
[ActiveCaption change](caption.patch) brings that to 173.
[CSS Color 4](https://www.w3.org/TR/css-color-4/#deprecated-system-colors)
maps this deprecated system color to Canvas. The donor resolved it
to CanvasText. In the `geometry` journey both light and dark styles
failed before the change and passed afterward. Across the whole
CSS Color area only `deprecated-sameas-002.html` changed, raising
the required score from 218 to 219. Both full-area runs included
the same 12 observations.

The [block margin rules](#trimming-block-margins) closed the five
remaining gaps. All 178 pairs passed through CDP in two profiles.
Across the 356 results only the five CSS Box pairs changed in each
profile. The independent page shell passed the same 178 under
strict Forge.

### Trimming block margins

The [current CSS Box grammar](https://drafts.csswg.org/css-box-4/#margin-trim)
and pinned parsing tests allow block edges. The
[older draft](https://www.w3.org/TR/css-box-4/#margin-trim) also
listed inline edges. The [property patch](margin-trim.patch)
rejects the latter, combines both block edges into `block` and
keeps the property in alphabetical order. [Regenerate the headers](css-headers.sh)
and built-in sheets in the overlay. Inserting a property changes
numeric IDs shared by Rust and C++. [Rebuild](archives.sh) all
226 users of the affected headers and reject missing inputs.
The changed section layout accounts for a different link inventory.
No library was removed in this step.

The [layout patch](trim-layout.patch) tracks an open block start
through children whose margins collapse through them. At the end
it drops the adjoining margins and preserves the enclosing ones.
Run the `margins` journey for parsing, computed style, siblings,
nested edges and changes on a live page. The [same script](margin-cases.js)
on Hydrogen measured outer gaps of 9 and 12 CSS pixels with trimming,
33 and 42 without, then 9 and 12 again. Before the change the browser
returned 33 and 42 throughout. It now matches all three states
and preserves the seven-pixel sibling gap. This leaves fragmentation,
other writing modes and the three uncaptured pairs unqualified.

### Reactor clients and capture

Use the rollback setup at bctl `812462e7d` for both images, the host
and the runtime. Export `BCTL_INTEROP` pointing at bctl `9d3905b5e`
for its client selector. Install uv and lsof and use the client setup
in that checkout's `tests/interop/run.sh` through the agent-browser
version check. To prepare only the clients from this revision, run
the following in that checkout with a private `TMPDIR`.

```sh
head -n 45 tests/interop/run.sh >"$TMPDIR/prepare.sh"
BCTL_RUNTIME=nanos agent-admit --memory-max 2G --wait 45m -- cpu-slot run --cpus 2 -- \
    sh -c '. "$1"' "$PWD/tests/interop/run.sh" "$TMPDIR/prepare.sh"
```

From Manganese, substitute `browser_use.py` or `agent_browser.py`
in the rollback command and allow 1500 seconds. The fixture runs
locally. The browser-use client executes fixed cells in default and
ultrafast modes. Agent-browser first submits Lin by selector, then
uses snapshot references for Name and Submit to post Robin. Require
the fixture record and the updated snapshot. Each script runs both
guests and returns failure if either client exits unsuccessfully.

For `reactor_capture.py`, export `BCTL_SOURCE=$BCTL`, put XSH
`7ba9a973` on PATH and set `BCTL_FORM` to the absolute path of
the example built with `cargo build --locked -p bctl-proof --example form`
in that checkout. Allow 1000 seconds. Each headed and headless guest
must paint a 120 by 96 red tile on white and turn it blue after a
trusted click. Compare all 800 by 600 decoded pixels with those
colors and both captures with the corresponding static frames.
The original bctl Shadowdriver workflow must then locate Name,
submit Ada Lovelace and return a 1280 by 720 PNG. This diagnostic
uses bctl's pinned driver. The frozen Shadowdriver qualification runs
separately.

### Reactor session accounting

In a separate bctl `812462e7d` checkout, apply the candidate image
patch from the corresponding browser receipt. Apply
[`reactor-session.patch`](reactor-session.patch) with
`patch --batch -F0 -p1` before building the native guest. This test
patch only reads the guest cgroup files around browser shutdown. Do
not publish the instrumented image. Leave the kernel and browser
unchanged. Keep both image triples in the rollback fixture directory.

Substitute `reactor_session.py` in the rollback command. Each boot
serves a distinct title and touches an 8 MiB renderer buffer. The
test leaves that target open until bctl stops the guest. It checks
the 384 MiB session and 256 MiB pool limits, no swap, nonzero charges,
monotonic peaks, empty membership after stop, VM exit by pidfd and
an empty bctl session list. The second boot must serve a new page.
Guest charges may outlast membership until VM exit. This checks a
bounded workload. Run the pressure trials separately.

Apply [`reactor-pressure.patch`](reactor-pressure.patch) after the
session patch, using the same command, and rebuild the diagnostic
guest. Substitute `reactor_pressure.py` in the rollback command.
The guest supervisor samples the pool and every page before stopping
the browser, while the failed target still owns its empty group.
It samples again after browser exit. The individual trial requires
one 64 MiB victim, two responsive siblings without limit events,
a pool peak below 256 MiB and no remaining page directories.

Use `reactor_aggregate.py` with that same diagnostic guest. Leave
the initial page, which bears shared startup charges, idle while
six more pages retain 4 MiB buffers in turn. Reactor reports
hierarchical memory events. Require a 256 MiB pool peak, no
individual limit events and a matching empty leaf for every kill.
The second boot repeats pressure and closes the six targets before
creating a replacement. CDP can acknowledge target removal before
renderer cleanup. During the two-second cleanup window, only the
specific insufficient-resources refusal with an unchanged target
list permits another attempt. Report each run's refusal count.
The fresh target must evaluate JavaScript and leave just the initial
page group after closing. Browser shutdown must remove that group.
Run `python3 -B oracle/harness/engine-page/test_reactor_aggregate.py`
to check admission refusals, unrelated errors, registry changes and
the cleanup deadline independently of guest scheduling.
