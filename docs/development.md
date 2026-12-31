# Development

A campaign host is an isolated Alpine Linux x86_64 machine. The campaign target is `x86_64-unknown-linux-musl`, and the source oracle builds only on x86_64. Docker must be able to run privileged containers. The release build contract permits offline Cargo to link pinned static artifacts for retained Blink and V8 after independent rebuild and provenance verification. The approved input inventory and release build are still outstanding. [Requirements](requirements.md)

## ARM64 execution

Use Sentry macOS for ARM64 emulation. The [runtime and dependency
checks](../oracle/harness/engine-page/README.md#arm64-runtime-preflight)
cross-compile offline on Threadripper and run the Linux executables in
the ARM64 Ctrs VM on Sentry. Leave SSH available to the outer command.
If Sentry is unavailable, stop the ARM64 run.

## Set up a host

```sh
git clone https://github.com/laputa-systems/manganese
cd manganese
sh scripts/setup-dev
make check lint
```

`scripts/setup-dev` is idempotent. It installs the packages below, starts Docker (through OpenRC when the host runs it, otherwise `dockerd` directly), installs the pinned Rust toolchain from `rust-toolchain.toml` through rustup, and installs kache from a pinned release after checking its SHA-256, and installs git from the owned git-build release pinned in `.github/tools.lock.json` through `bootstrap/buildlib-run`, linking it into `~/.cargo/bin`. It refuses any distribution other than Alpine. When it starts `dockerd` itself on an overlay-backed root, as inside a container, it uses the `vfs` storage driver, which is correct but slow and disk-hungry for the oracle builder image. Add `~/.cargo/bin` to `PATH` afterwards.

| Package | Consumer |
|---|---|
| `bash`, `python3` | The frozen build driver `oracle/build/chromium-build` and the frozen verifier `oracle/build/scripts/install-runtime.py` |
| `llvm` | `llvm-readelf`, used by the frozen verifier and by `scripts/check` |
| `docker`, `docker-cli-buildx` | The oracle builder image, the launch harness and container workloads |
| `build-base`, `mold` | Linking Rust executables as musl-dynamic PIEs (`.cargo/config.toml`); GCC's static `libgcc_eh.a` supplies the unwinder through the alias `scripts/setup-dev` installs in `/usr/local/lib/manganese/static-unwind` |
| `rustup` | The pinned nightly toolchain and its `x86_64-unknown-linux-musl` target |
| `curl`, `ca-certificates`, `tar`, `xz` | Fetching pinned inputs and artifacts, and the buildlib bootstrap shim |
| `make`, `shellcheck` | `make check lint` |
| `openssl` | The controlled `s_server` peer that terminates the static-RSA GCM suites in `crates/asm-headless-fetch/tests/tls_suites.rs` |

## Native browser

Build and test on Threadripper. The native targets select a static musl
PIE and leave the appliance link flags alone. On the first build after
a pin change, fetch the locked sources under the same admission limits.
The first native build also stages verified fonts from the frozen Hydrogen
archive under `.work/tmp/font-match/assets`. The `font-match` build checks
the font digests before embedding them. A successful staging run writes
a completion marker. An interrupted first run repeats staging on the next
build. No page process opens a font file.

The workspace pins all Vanadium packages together in `Cargo.toml`.
Vanadium supplies the raster, shaping, glyph outline and mask libraries
and the font adapter. Manganese owns font selection, the three binary
oracle adapters and the raster comparison tests. Use the same checkout
and admission limits for these checks.

```sh
export RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=pie -C link-arg=-fuse-ld=mold -L native=/usr/local/lib/manganese/static-unwind"
agent-admit --memory-max 3G --wait 10m -- cpu-slot run --cpus 3 -- \
    env CARGO_BUILD_JOBS=3 RUSTC_WRAPPER=kache CARGO_TARGET_DIR="$TMPDIR/target" \
    cargo test --locked --offline --target x86_64-unknown-linux-musl \
    -p compositor -p raster-2d -p glyph-outlines -p glyph-masks -p shaping
```

```sh
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR"
agent-admit --memory-max 2G --wait 10m -- cpu-slot run --cpus 2 -- \
    cargo fetch --locked --target x86_64-unknown-linux-musl
agent-admit --memory-max 2G --wait 10m -- cpu-slot run --cpus 2 -- \
    make native native-test native-release
bin="$TMPDIR/target/x86_64-unknown-linux-musl/release/manganese"
printf '%s' '<!doctype html><div style="width:32px;height:16px;background:green"></div>' >"$TMPDIR/example.html"
agent-admit --memory-max 1G --wait 10m -- cpu-slot run --cpus 1 -- \
    "$bin" --headless --dump-dom - <"$TMPDIR/example.html"
agent-admit --memory-max 1G --wait 10m -- cpu-slot run --cpus 1 -- \
    "$bin" --headless --screenshot - <"$TMPDIR/example.html" >"$TMPDIR/example.png"
```

Run `manganese`, `manganese -h` or `manganese --help` for the command
reference. `-v` and `--version` print the package version and the Git
revision recorded by the build. Neither command starts a page.
The final dash reads up to 1 MiB of UTF-8 HTML from standard input.
Standard output carries one complete DOM serialization or one 800 by 600
PNG. Invalid arguments exit 2. Unsupported features exit 3. Other failures
exit 1. After an interrupt the browser stops its page and re-raises the
signal. Discard partial output and repeat the invocation.
The native browser understands normal-flow blocks with solid borders,
embedded styles, inline classic scripts and UTF-8 `data:` scripts and
stylesheets. Script and style references are limited to 4096 bytes.
When the parser moves misplaced content before a table, live lists
see the insertion and existing node handles keep their identity.
Blocking stylesheets load once per link in parser creation order.
Two links to the same URL remain distinct even if the HTTP cache
can satisfy the second request.
The browser shapes left-to-right Roman words in the default 16 px Noto
Sans face and paints grayscale glyph masks at quarter-pixel positions.
Other fonts and sizes, fallback, complex inline formatting, scrollbars,
modules and asynchronous script loading remain open. Unsupported loads
fail the document. An ordinary uncaught exception ends the current inline
script.

### Headless DevTools

Start a fresh browser with the same environment and binary as above.

```sh
agent-admit --memory-max 1G --wait 10m -- cpu-slot run --cpus 1 -- \
    "$bin" --headless --remote-debugging-port=0 about:blank
```

The browser writes its WebSocket URL to standard error. Port zero
requests a free port. The listener accepts only IPv4 loopback. Anyone
who can connect can control the browser. Use it on a trusted machine.
Storage is in memory by default. To persist first-party local storage,
give the DevTools command `--user-data-dir=DIR`. Specify a new directory
under an existing parent or an existing private directory (mode 0700)
owned by the running user. Use a dedicated location on a trusted disk.
Only one browser can use it at a time. The browser locks the directory
before opening DevTools and writes under `DIR/Manganese`. Cookies, cache
and other browser state remain in memory.

After navigation to an HTTP or HTTPS page, use
`Storage.getStorageKeyForFrame` with the committed frame ID. Pass its
`storageKey` and `isLocalStorage: true` together as `storageId` to
`DOMStorage.getDOMStorageItems`, `setDOMStorageItem`,
`removeDOMStorageItem` and `clear`. Use `DOMStorage.enable` for events.
Only the current origin has access. A change is visible to all tabs
with that origin. The browser rejects opaque origins and session storage.
The browser accepts storage messages only during the matching script
turn and in order. It derives the origin from the final document URL.
The turn allows 16,384 storage messages and 64 MiB of combined request
and reply data. Sealed UTF-16 attachments keep lone surrogates and
empty strings distinct from missing keys. A fatal cookie or storage
exchange aborts the turn. Unstarted jobs from that turn cannot write
during a later command. Previously committed operations remain visible.
An access or quota exception can be caught without aborting a turn.

Page scripts use `window.localStorage` with `length`, `key`, `getItem`,
`setItem`, `removeItem` and `clear`. Access from an opaque origin throws
`SecurityError`. A script write beyond the origin quota throws
`QuotaExceededError`. A page and its same-origin peers see each
committed update immediately. Named properties and the page's
`storage` event remain unsupported.

The origin budget is 5,242,880 UTF-16 code units including keys and
values, with up to 16,384 entries. The browser keeps at most 1,024
nonempty areas, 131,072 entries and 33,554,432 code units loaded per
session. A rejected write preserves the old value. As in Hydrogen,
a DevTools set beyond the origin byte quota returns an empty success
response without changing the value or emitting an event. Read back
the item to confirm it. An oversized or corrupt stored area fails the
read. No key is omitted to fit a budget.

Use `Target.getTargets` and `Target.attachToTarget` with `flatten` set
to true. Send page commands with the returned `sessionId`. An attached
client can send `Runtime.enable` immediately after `Target.createTarget`.
Up to 32 commands wait for the initial renderer. They stay with that
document. Failed startup rejects them and later loads get a new queue.
`Page.navigate` accepts `about:blank`, `data:text/html` and a subset of
[HTTP and HTTPS](#network-navigation) pages. A successful
navigation replaces the document, loader and JavaScript context. A
failed load leaves the current page in place. Use `Page.getFrameTree`
for the committed URL and loader. Target discovery reports the DOM
title or, when empty, the URL. The endpoint installs the renderer,
title, history and loader under the same lock. A late load event for a
replaced loader has no effect.

The browser sends the final serialized URL, including any inherited
fragment, before the first document-start script. `window.location` and
`document.location` expose the same object. Its `href` and string value
agree with `document.URL` and `document.documentURI`. Standard input
uses `about:blank`. Location assignment and script navigation are
unsupported. The browser resolves requests and selects the storage
origin independently of values reported by page scripts.

The browser product is Manganese and the JavaScript engine is Vanadium.
`Browser.getVersion` reports the same default Linux headless user agent
as the HTTP workers. The page sees this value in `navigator.userAgent`
from the first document-start script. Its platform is `Linux x86_64`
and its preferred languages are `en-US` and `en`.

To keep the browser's own identity across sessions, start DevTools
with `--user-agent-policy=native-only` instead of the default
`--user-agent-policy=configurable`. The browser rejects user-agent
overrides with CDP error `-32000` for the life of that process,
including on newly attached targets. A new connection cannot remove
the policy. Device metrics remain configurable.

By default `Network.setUserAgentOverride` and
`Emulation.setUserAgentOverride` change the target's user agent,
platform and language preferences.
The last attached active session with an acknowledged override wins.
Detaching it restores the next selection before the next script turn.
The browser keeps all three fields together even if two sessions
disagree. Empty fields restore defaults. The override applies to live
page reads, future requests, redirects, parser resources and XHR.
Requests already started retain their snapshot. An explicit agent
suppresses the default client hints. Metadata overrides are unsupported.
Only the two validated HTTP fields reach the network process.
The browser assigns decreasing language quality weights on the wire.
The navigator exposes the plain tags, replacing underscores with hyphens.
The user agent and platform limits are 4096 and 256 UTF-8 bytes, with
up to 32 language entries of 128 bytes each.

`Page.addScriptToEvaluateOnNewDocument` accepts a main-world source.
Set `runImmediately` to run it on the current document too. The
attachment owns the returned identifier. Pass it to
`Page.removeScriptToEvaluateOnNewDocument` or detach to stop future
execution. Each tab admits 128 scripts totaling 1 MiB of UTF-16LE.
Isolated worlds and command-line bindings are unavailable. Each
document starts with an empty tree. Scripts and their microtasks run
before the first HTML token. A `Page.reload` script runs after the
registered scripts and counts toward the same limits for that load.
An ordinary exception ends the script. Unsupported features, including
Promise methods, still stop execution.

`Runtime.enable` announces the main world once per attachment.
`Runtime.disable` stops that attachment's context notifications. Evaluation
stays available. Enabling again reports the current context. Both the
integer `contextId` and the signed decimal pair `uniqueContextId` select
that context until document replacement. Supply at most one. A missing
integer context returns -32000. An invalid or missing unique context
returns -32602. For data and blank pages the context event's origin
is `://`. Storage and network access still use the browser's document URL.
`Runtime.evaluate` shares globals and DOM wrappers with page scripts. It returns the script's
primitive completion value and reports thrown primitives in
`exceptionDetails`. A declaration leaves the previous value intact,
so `4; var b = 3` returns 4. A declaration alone returns undefined.
Returned and thrown BigInts keep their decimal digits in both
`unserializableValue` and `description`, with a final `n`. The browser
validates the canonical signed decimal bytes (up to 1 MiB) before
adding that suffix. A BigInt inside an object cannot be copied by value.
With `returnByValue: true`, an object result is copied once after the
evaluation's microtask checkpoint. Arrays retain their length. Holes,
undefined array entries and nested nonfinite numbers become null.
Undefined object members are omitted. Enumerable own string keys keep
their order. Getters run in the page and can throw. A method named
`toJSON` receives no special treatment. The renderer sends a typed tree,
bounded to 64 levels, 16,384 nodes and 1 MiB. The browser verifies the
tree before writing JSON. Cycles and unsupported values return command
errors. Object handles, stack traces and accurate exception locations
are pending.
`Page.captureScreenshot` returns the current viewport as a PNG. Set
`captureBeyondViewport` to true to capture the entire document at
`cssContentSize` without scrollbars. The browser measures and the
renderer checks the content extent using the current layout viewport.
Neither the offset nor the viewport changes. A request over 2097152
pixels fails without closing the page. Clip rectangles and other
image formats remain unsupported.
`Emulation.setDeviceMetricsOverride` supports desktop dimensions at
scale one, up to 2097152 pixels. `Emulation.clearDeviceMetricsOverride`
restores the default 800 by 600. For a live page the endpoint remembers
only overrides acknowledged by the renderer. A rejected override leaves
both the current viewport and the next navigation unchanged.

The document starts in `loading`. After parsing, `readyState` reaches
`interactive`, then `complete`. Both changes dispatch `readystatechange`.
The document fires `DOMContentLoaded` at interactive and the window
fires `load` at complete. Waiting for asynchronous scripts remains open.
`Input.dispatchMouseEvent` accepts mouse moves and left-button presses
and releases in viewport CSS pixels. The page hit-tests its current
block and inline fragments for each event. Set a positive `clickCount` on the press
to send a click on release. A count of two also sends `dblclick`.
DOM listeners and queued jobs run in the page's own realm. These
events grant no permissions. For `mouseWheel`, provide both `deltaX`
and `deltaY` in CSS pixels, with no button, click count or modifiers.
A non-passive wheel listener can cancel motion. A passive-only path
sees the new offset. Fractional motion accumulates between events.
A changed pixel offset dispatches a bubbling document scroll event.
Dragging, other default actions and full load-event ordering remain open.

The DOM inspector reads the page tree without evaluating script.
`DOM.getDocument` assigns fresh node IDs to one attachment and defaults
to two levels. Use a depth of -1 to inspect the whole tree.
`DOM.querySelector` searches within the supplied node. It returns zero
on a miss and announces previously hidden ancestors with
`DOM.setChildNodes`. `DOM.requestChildNodes` also expands a subtree.
`DOM.describeNode`, `DOM.getAttributes` and `DOM.getOuterHTML` read the
current document, including attribute, text and comment edits. `DOM.enable` takes
`includeWhitespace` with values `none` (the default) and `all`.
The browser assigns backend IDs by the document's stable creation keys.
A snapshot's traversal indices are local to that snapshot. When the
inspector observes a text node reduced to hidden whitespace it retires
the frontend ID on that attachment. An attachment including all
whitespace retains its ID. A visible node moved with `appendChild` or
`insertBefore` keeps its backend ID. A client that saw it removed must
use the new frontend ID, even if the node ends up where it started.
Committing a replacement invalidates both frontend and backend IDs and
sends `DOM.documentUpdated` to active attachments. `DOM.disable`
discards the attachment's bindings and subscription.

For supported layout, `DOM.getBoxModel` returns four CSS rectangles
measured with the same font as the screenshot. A wrapped inline element
has one bounding box. `DOM.getContentQuads` splits inline content at
line breaks and text node boundaries. Explicit breaks have zero width.
Collapsed text and hidden elements have no quads. A visible block
gets its border quad. Text nodes have their own line fragments and
enclosing box. Glyphs that extend beyond the advance can still make
Hydrogen's text bounds larger. Document geometry stays fixed at the
viewport while the contents scroll. `DOM.getNodeForLocation` asks the page for the topmost
element intersecting a CSS pixel. Gaps between inline fragments pass
through to the underlying element. The result can include a backend ID
before `DOM.getDocument` binds any nodes.
`Page.getLayoutMetrics` reads page offsets, document size and client
dimensions directly from the renderer. At scale one, each classic
scrollbar occupies 15 CSS pixels. `DOM.scrollIntoViewIfNeeded` moves
the viewport to reveal an element, centering a fully offscreen target
when possible. Geometry, hit testing, mouse events and ordinary PNGs
use the same offset. Scripts can read both coordinates through
`scrollX`, `scrollY`, `pageXOffset` and `pageYOffset`. The renderer
reuses layout for pure scrolling.
Wheel dispatch enters script and can invalidate layout, as can a
resize. The next layout clamps both offsets. A listener that shrinks
the document and reads the offset before returning can still see
the old position until layout runs. A new page starts at the origin.
Partial reveal rectangles remain open.

The first `DOM.getDocument` starts observation. Each script, input and
network response turn drains changes before the next command. The
browser validates the entire batch against the baseline's document
keys, parent links, node kinds and attributes before publishing events.
A later attachment reads the shared tree and gets its own bindings.
Expanded parents receive child removal and insertion messages. Other
bound parents receive updated child counts. Bound nodes receive
attribute and character data events in order, including intermediate
values. A drain can hold 4096 edits and 1 MiB of changed strings. If
the journal overflows or the snapshot or event data exceeds 8 MiB,
the browser drops the baseline and sends `DOM.documentUpdated` to each
attachment. Request the document again to resume. A malformed edit
ends the page.


`Memory.getDOMCounters` reads the document's node and listener counts
directly from the page process. The node count includes whitespace.
The listener count tracks registrations on the window, document and its nodes
through removal and one-shot dispatch. Event handler attributes remain
unsupported.

`Runtime.getHeapUsage` reads the selected page's JavaScript heap at a
command boundary. `usedSize` is the arena charge including garbage still
awaiting collection. `totalSize` counts each retained block once plus
charged out-of-line storage. It includes unused slots and can exceed
the heap budget. Both exclude allocator overhead and process memory
outside that heap. The page has no separate embedder GC heap or external
string or ArrayBuffer store, so the two other
[usage fields](https://github.com/ChromeDevTools/devtools-protocol/blob/master/pdl/js_protocol.pdl)
are zero. Revisit backing storage accounting when these become available.
`HeapProfiler.collectGarbage` and `Memory.forciblyPurgeJavaScriptMemory`
run the collector synchronously on that page. Neither guarantees a drop
in resident memory. Use the two-target heap test and the crawler
alongside the process samples below.

`SystemInfo.getProcessInfo` on the browser target reports the browser
and its live native page and network workers. Linux supplies process IDs
and cumulative user and system CPU time. The snapshot is best effort
while workers exit. The in-flight XHR test compares the returned IDs with
the child list in `/proc` before and after the network worker exits.

The first navigation can receive inspector commands before it finishes.
`NavigationCommand::commit_rendered` returns the committed document
and its command receiver together. On the first native load that
receiver includes commands already admitted for the new target.
Replacement pages start with a fresh receiver.

The browser admits 16 live tabs and one page operation at a time.
A page operation has a ten-second deadline. Use `Target.closeTarget`
to discard a tab or `Browser.close` to stop the browser. Closing the
browser from a second connection also interrupts a busy page.

`Page.stopLoading` interrupts a pending navigation on that target,
including an intercepted request, a blocked document read or a parser
resource. The navigation returns `net::ERR_ABORTED` without a loader
ID. A paused request ID expires. The previously committed page keeps
its script state. A stop after commit cannot revoke that page or
cancel the next navigation.

### Shadowdriver crawler

For appliance clause 7.5, follow the [XSH client instructions](../oracle/launch/contract/shadowdriver/README.md). They cover the pinned runtime, the historical Python replay and the differential check. The native crawler below uses a separate Rust pin.

Build the static release in this checkout first. Use the local
Shadowdriver Git checkout and its cached Cargo dependencies. The
[probe](../oracle/harness/native-shadowdriver/linux/crawler.rs) adds two
integration tests to a disposable export of Shadowdriver at
`401a3c99ed3f828f687366df5b3cbdb05b6f4ae2`. The export keeps the Rust client code and all
retained package versions. It excludes the Python workspace member
and checks the resulting lockfile digest. Compile offline. The test and browser run in a
new network namespace with only loopback enabled. A private PID
namespace contains the test and its descendants. The export and
private browser profile live in a scratch directory. On interruption
the launcher stops the active process group before cleanup.

```sh
export SHADOWDRIVER_SOURCE="$HOME/repos/shadowdriver"
agent-admit --memory-max 2G --wait 10m -- cpu-slot run --cpus 2 -- \
    oracle/harness/native-shadowdriver/linux/run.sh
```

The release command selects the passive test by its exact name.
The [static engine trial](../oracle/harness/engine-page/README.md#static-browser)
also runs the same journey with Shadowdriver's instrumentation enabled.
Each test starts a fresh browser and profile. In the instrumented run
Shadowdriver installs its generated script before parsing. The active tab
must report one XHR while the server holds its response. A second tab
must report none. Completion and cancellation must both clear the count.

The passive crawler attaches to the browser's local WebSocket. It waits
for document readiness on ten local menu tabs and verifies the document
bytes and all three readiness states.
In every tab it evaluates Shadowdriver's generated `tab_readiness.js`
unchanged and checks each field of the object returned by value.
The passive session has no instrumentation counters. Their zeros
exercise the script's fallback. They cannot establish network idleness.
The menu installs its click handler at `DOMContentLoaded`.
The crawler calls
`human_click` on the first tab. Its click listener changes the display
and requests stock. The server requires the menu's path-scoped HttpOnly
cookie on this request, even after a script tries to replace it.
Another tab reads the basket cookie set by the click handler and
sees its deletion by the response microtask. The server holds
the reply until the crawler
captures the pending order, resizes another tab and clears that override.
Both viewport metrics and PNG dimensions must follow the change. The
order tab must retain its pixels. After release the
crawler checks the XHR bytes, the text node updated with the response
and the class change made by the load handler's microtask. Each capture checks script state, one live click
listener, the serialized DOM and an 800 by 600 PNG. All three states must
differ and the nine other tabs must retain their original captures.
A cross-origin
redirect on a second order must produce a network error and a visible
failure state. Replacing a third tab during its order must cancel the
request and discard that script context. On a fourth tab, a second
click cancels the order before the server replies. The browser must
release the worker, report cancellation and restore the original
capture. The late reply must leave the cookie alone.
A long menu on the last tab puts the order button below the viewport.
It loads an external stylesheet and script. The crawler checks the
URLs, resource types and all three response bodies before it finds
the button by selector, reveals it, checks its quad and clicks
at the new screen position. DevTools and both JavaScript getters
must agree on a vertical offset of 440 through both stock states.
The crawler wheels up and back before and after the stock label
extends the page. Each return to the button must reproduce the
viewport PNG for that state. The top scrollbar thumb must change.
Full-document PNGs must agree across scrolling and change after
the order. The crawler compares browser provenance with
the page navigator and all received user-agent headers. The earlier
order retains its pixels. The test closes all tabs,
checks for leftover processes, reconnects and repeats the capture.
Each successful order increments a counter in page local storage.
The crawler checks the count from a peer and opens a receipt page.
After closing the browser it launches a new one with the same profile.
The receipt must still show two orders and paint the same pixels.
The server checks all 22 requests, including the second launch.

The printed samples use Linux `/proc/PID/status` at zero, one and ten
application tabs and again after closing them. The initial blank page is
always included. File-backed RSS can count the same physical pages in
multiple processes. These figures cannot establish total physical memory
or the private cost of a real site. Page processes remain non-dumpable.
The full render pool and Grab have separate qualification gates.

### Network navigation

Only DevTools navigations can start a network document. The standard
input commands and opaque documents cannot reach the network. For a
loopback test, point `Page.navigate` at an HTTP server you control.
Serve UTF-8 HTML as `text/html`. Relative classic scripts and style
sheets resolve against the final document URL. They must stay on the
same origin across redirects and have a JavaScript or CSS media type.
`Page.getFrameTree` reports the final URL, fragment and security origin.

An attached tab can issue asynchronous `XMLHttpRequest` GETs for UTF-8
text. The browser resolves the URL and requires the document origin on
every hop. HTTP errors such as 404 reach `onload` with their status.
A failed transfer invokes `onerror` with status zero. Other commands can
inspect the page during the transfer. Each tab runs up to four transfers
at once. It starts them in issue order and matches each completion by
serial. The page keeps the remaining requests queued. After a script
turn, the browser checks each outstanding serial with the page.
If the script called `abort()` or
reopened it, the browser drops the transfer, releases the matching page
slot and can start the next request immediately. DevTools reports
`Network.loadingFailed` with `canceled` for an interrupted transfer.
The browser discards partial responses before applying cookies or
cache changes. Replacing or closing the tab cancels all outstanding
transfers and reaps their workers. A one-shot command rejects a
page that still has a pending request.

Use `Network.enable` for document, linked stylesheet, classic script
and XHR events. Use `Network.getResponseBody` with the corresponding
request ID after `Network.loadingFinished`. Network requests from
the HTML parser use the final document's URL without its fragment
as the initiator URL and referrer. Each has its own request ID across
redirects and shares the loader ID of the document. Parser line and
column numbers and data URL events remain open.
Each Network session admits one pending document stream, one
blocking parser stream and four live subresource streams. A stalled
parser therefore cannot evict an earlier page's active XHRs.
A successful commit drops older loaders. The last
4096 completed request IDs distinguish evicted bodies from unknown
requests. If an XHR fails before any bytes arrive, DevTools can still
read its empty stream but has no response body. A new document,
including a local one, expires both active and retained requests.
Per-resource and total buffer limits apply to stored bodies,
with the newest responses retained first.
`Fetch.enable` can pause the document before resolution. Continue, fail
or fulfill it on the owning session. Include a supported Content-Type
when fulfilling a document. Authentication challenges,
subresource interception, request overrides and
response-stage interception remain open.

The browser shares a private in-memory cookie jar across its tabs.
It selects first-party cookies after the URL and origin checks on
each hop. Only the selected field crosses to the network worker.
The browser applies individual Set-Cookie fields on accepted responses,
including redirects and fulfilled documents. These fields stay out of
the ordinary request and response events. An oversized field set
(over 128 lines) or outbound Cookie value (over 64 KiB) fails the
transfer. The jar keeps at most 180 entries per domain and 3000
overall. [Eviction](https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.7)
removes expired cookies first, then favors secure entries within a
domain and recent access within each group. Exit drops the jar.
The native target builds the canonical cookie types and jar without
the optional `storage` feature. Existing profile users retain the
default disk store.

DevTools and the browser use the same jar. `Network.getCookies` uses
the inspected page by default or up to 64 URLs. It includes HttpOnly
cookies, respects the partition and returns each matching cookie once.
`Network.getAllCookies` and `Storage.getCookies` return the entire jar.
Use `Network.setCookie`, `Network.setCookies`, `Network.deleteCookies`,
`Network.clearBrowserCookies`, `Storage.setCookies` or
`Storage.clearCookies` to edit it. Only the default browser context
exists. Batches above 3000 cookies or 4 MiB are rejected.
The browser can answer during a document interception pause. A resumed
request selects cookies after that pause. Synchronous parser resource
loads still occupy the page host.

The page uses the same jar through
[`document.cookie`](https://html.spec.whatwg.org/multipage/dom.html#dom-document-cookie).
Each read or assignment makes a synchronous request on the current
page command. The browser selects the final document URL. The request
carries no URL or cookie privileges. The browser excludes HttpOnly
values and rejects script attempts to create, overwrite or delete
them. Rejected cookie lines and accepted writes receive the same
acknowledgement. Pages without a network origin get `SecurityError`.
The browser checks command and sequence numbers independently of
parser fetches. A command admits 1024 operations of at most 64 KiB
each within its original deadline. Unpaired UTF-16 surrogates in
assignments remain unsupported.

After interception and cookie selection, a normal GET can reuse
a fresh 200 response in the browser's private memory cache. It matches
the URL without a fragment, resource type, outgoing cookies and
`Vary` fields on the prepared request. The cache keeps one variant
per URL and resource type. A different variant misses. The browser
checks policy again on delivery and updates `Age` on reuse. It
never replays `Set-Cookie`. See [HTTP caching](https://www.rfc-editor.org/rfc/rfc9111.html#section-4).
Qualified `no-cache`, unsupported Vary fields and excessive field
counts skip storage. Fulfilled interceptions never populate the cache.

A stale entry, or one selected on ordinary reload, can supply
`If-None-Match` and `If-Modified-Since`. The browser only sends
validators for the selected variant. It accepts an entity tag up to
4096 bytes from HTTP/1.1 and newer, and a valid modification date up
to 128 bytes. Bare `no-cache` requires validation on every reuse.
A matching [304](https://www.rfc-editor.org/rfc/rfc9111.html#section-4.3.4)
updates the headers and returns the saved body with status 200.
DevTools sees a network response with zero body bytes transferred.
New cookies take effect once. A 304 cannot carry a body.
At least one validator must be returned and every returned validator
must match. A 304 may omit the saved modification date when it returns
the matching entity tag. A failed match, clear or replacement during
validation triggers one unconditional retry under the same deadline.
The retry selects cookies again. A change of credentials prevents
storage under the earlier identity.

The browser evicts least recently used entries above 128 responses or
32 MiB charged for decoded bodies, serialized metadata, certificate
chains, URLs and cookie values. `Network.clearBrowserCache` evicts
all entries and revokes writes from earlier requests still in flight.
`Network.setCacheDisabled` and `Page.reload` with `ignoreCache` send
`Cache-Control: no-cache` and `Pragma: no-cache`. Ordinary reload sends
`Cache-Control: max-age=0`. A bypass omits validators. Both modes can
refresh the entry. Parser resources inherit navigation policy. XHRs read the
current policy when starting. On a hit, DevTools reports
`Network.requestServedFromCache`, zero transferred bytes and the
decoded response body. Run the `network::cache` tests with the native
suite to exercise hit, miss, interception and clear during a stalled load.

The browser checks the [Fetch port list](https://fetch.spec.whatwg.org/#port-blocking),
redirects, origin, response policy and type. IP literals keep their exact
address. The browser tries IPv6 and IPv4 loopback for `localhost` and
names ending in `.localhost`, even in an empty filesystem without a
hosts file. The URL and HTTP authority keep the requested name. Other
names use the system resolver. A separate filtered process receives one connected
TCP stream. It uses HTTP/1.1 on cleartext streams.
For HTTPS the worker verifies the peer with the embedded Chrome Root
Store and offers `h2` and `http/1.1` through ALPN. Without ALPN it
uses HTTP/1.1. The HTTP/2 path uses the existing `h2-client` settings,
omits connection-specific fields and checks the encoded length before
decoding. The browser validates the sealed response again. DevTools
reports `h2` for that protocol. See [HTTP/2 message framing](https://www.rfc-editor.org/rfc/rfc9113.html#section-8.1).

A document keeps one HTTP/2 connection for its HTTPS authority, including
the port. After the first successful response, up to four transfers can
share it. Redirects, scripts, styles and XHR use the same browser checks
on each request. The worker checks the authority again. Requests that
start before negotiation completes can still open separate connections.

MN9 assigns request numbers 1 through 32 in order on a connection.
Canceling a request spends its number. The final request releases the
worker after earlier streams finish, even when it was canceled.
A reply can arrive in any order. The browser checks its number, resource
type and attachment against the pending request before delivery. Dropping
a pending transfer sends its number in a cancel message. The worker drops
that stream, which sends [CANCEL](https://www.rfc-editor.org/rfc/rfc9113.html#section-7)
for an incomplete response. A reply already in flight for the canceled
request is validated and discarded once. An unknown or duplicate number
closes the connection. A stream error leaves sibling requests running.
A failed cancel or other channel failure retires the worker. A failed
HTTP/2 driver reports whether the connection ended normally or failed
with a protocol or transport error. Neither error allows automatic replay.

The browser closes idle connections after 20 seconds when it services
tabs, or when their document closes. HTTP/1.1 workers exit after one
reply. DevTools reports the browser connection ID and whether the request
reused it.

If a reused stream cannot start because the HTTP/2 connection closed or
the peer sent GOAWAY, retry the GET once on a new connection under the
original deadline. Never retry a partial response this way. See
[request reliability](https://www.rfc-editor.org/rfc/rfc9113.html#section-8.7).

The worker cannot open another socket, connect,
start a process or map executable memory. The browser checks the sealed
response, including status, headers, chain lengths and body limits. Each
navigation allows 16 redirects in 15 seconds. HTML is limited to 1 MiB
and each resource to 16 MiB. Closing the browser stops an outstanding
transfer and reaps the process.

The worker advertises gzip and deflate, plus Brotli and Zstandard
for HTTPS and localhost. It undoes up to four content codings in
reverse order. The same size limit applies on the wire, after each
layer and on delivery. The browser rejects unsupported encodings.
`Network.getResponseBody` returns decoded bytes.
`Network.loadingFinished` counts encoded body bytes, excluding framing
and headers. Use an unencoded body with `Fetch.fulfillRequest`.

The browser rejects credentials in URLs, secure-to-insecure redirects,
cross-origin subresources and unsupported policy headers, including
CSP and cross-origin isolation. Durable cookies, persistent cache storage,
SOCKS5 and security review remain open. Reproduce the loopback checks
with `make native-test` under the
same admission limits as above. The filtered TLS test worker trusts
a fixture root at a fixed time. Neither override is available to the
browser or its production workers.

### Page process

The browser starts another copy of itself with a private Unix sequenced
packet socket on descriptor zero. A fresh page receives one document.
It initializes the heap on a dedicated 32 MiB stack because musl
reports only the mapped portion of the initial stack. Resource limits
and the syscall filter cover both page threads before the first
packet. The page agent exits the process after dropping its context.
Linux also kills it if the browser thread that launched it dies.
Vanadium's `web-protocol` encodes each message. During a commit the
browser checks the document ID, sequence number and resource destination
for each blocking request. HTML, DOM, RGBA, resource bytes, UTF-8
cookie strings and UTF-16 script sources and results travel separately
in non-executable [sealed memory](https://man7.org/linux/man-pages/man2/F_ADD_SEALS.2const.html).
The receiver checks packet boundaries, descriptor count, seals and
length before reading. The browser checks each reply against the
pending request and stops the page on a protocol error. The tests
exercise both the [kernel filter](https://man7.org/linux/man-pages/man2/seccomp.2.html)
and the two-process path. Independent security review remains open.

## Checks

`make check` verifies that the frozen tree, evidence, requirements and appliance contract are byte-identical to their manifests with no unlisted files, that the artifact lock is well formed, and that every relative documentation link resolves. It also checks that the frozen verifier runs on this host's Python, and that the oracle builder's pinned base image pulls and runs under Docker. The equivalence probe's self-test (`oracle/probes/equivalence/selftest.py`) must pass. Finally, a probe program built through kache for `x86_64-unknown-linux-musl` must link as a musl-dynamic PIE and run both directly and through `/lib/ld-musl-x86_64.so.1`. `make lint` runs shellcheck on the scripts.

GitHub Actions runs `make lint` and `make test-ci` on pull requests and pushes to `main`. `make test-ci` runs the Rust tests of `cert-verify` and `tls-client`, the consumers of the owned webpki and rustls forks, so a fork refresh has a downstream canary. The full `make check` needs the Alpine campaign host and stays local.

### Document-service launch configuration

The `document_service` example takes an explicit fixture DER trust anchor and an optional adblock seed directory. Its browser role accepts `--user-data-dir`, `--disk-cache-dir`, `--remote-debugging-port`, and `--proxy-server` in `--name=value` form. The defaults are `/profile`, `/tmp/cache`, `9221`, and `socks5://127.0.0.1:1080`. DevTools binds to IPv4 loopback. The SOCKS relay must be a numeric loopback address, and all destinations go through it. The launcher accepts `--proxy-bypass-list=<-loopback>` to express that policy and the [startup trace switches](oracle.md#browser-diagnostics), takes the start URL as a positional argument, and [ignores switches it does not know](oracle.md#launch-and-shutdown). The fixture controls `--restore-last-session` and `--cookie-cross-site-witness` are explicit switches.

`MANGANESE_NETWORK_TRACE` accepts `0` or `1`. `MANGANESE_HSTS_PRELOAD` optionally names a local Hydrogen preload snapshot. The browser embeds the DevTools schema and reads one startup Preferences snapshot for cookie controls, persisted HTTP allowances and adblock settings. The network role receives the launcher-selected SOCKS address and brokered trust via its private bootstrap. It starts with an empty environment. The launcher rejects unsupported switches, including variations endpoints, trial overrides and obsolete product switches. This example exercises the headless document service on musl.

On Threadripper, set `MANGANESE_FROZEN_BROWSER` to the verified Hydrogen executable and run the launch witness from the repository root. The short alias keeps Hydrogen's Unix socket within the path limit.

```sh
export TMPDIR="$PWD/.work/tmp" CARGO_TARGET_DIR="$PWD/.work/tmp/target"
mkdir -p "$TMPDIR" "$HOME/.s"
flock /tmp/stuff-build-slot-2.lock cargo build --locked --offline \
  --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --no-default-features --example document_service
(
  set -eu
  short="$HOME/.s/mn-process-$$"
  ln -s "$TMPDIR" "$short"
  trap 'unlink "$short"' EXIT
  TMPDIR="$short" python3 -B oracle/harness/devtools-endpoint/process_config.py \
    "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug/examples/document_service"
)
```

The witness checks effective Hydrogen switches in NetLog, default network headers, HTTPS upgrading and its persisted HTTP exception. It unlinks the candidate executable before the browser launches the network role, then checks the worker's environment, the browser's embedded protocol and clean shutdown. The [Blink witness recipe](../oracle/harness/blink-embed/README.md) embeds pinned ICU, V8 and font data and runs with the musl loader as its only dynamic dependency.

### Network transport dependencies

`make check` rejects the upstream package names `hyper`, `h2`, `hyper-util`, `reqwest`, `tungstenite`, `tower` and `axum` anywhere in the workspace lockfile. The live fetch paths use Smolith's reactor and dialer interfaces through `socks-egress` and its Hyper and H2 forks through `http1` and `h2-client`. The WebSocket client uses the same SOCKS egress with Smolith's h12tiny-web handshake and fastwebsockets fork. HTTPS and WSS use the owned Rustls configuration and trust policy in `tls-client`. The `http2` and `tls-handshake` boxes qualify wire profiles against the live engines. Cookies, HTTP cache, Fetch and network policy stay in Manganese.

The browser resource pool is scoped to its network-service instance and keys HTTPS state by SOCKS relay, destination host and port, schemeful top-frame site, Fetch credentials mode and effective cookie privacy setting. HTTP/2 connections and TLS session tickets can be reused within a key. Streamed uploads use the same key for TLS tickets and own their connection for the lifetime of the upload. Top-level document sessions use their own destination-scoped partition. Plain HTTP and HTTP/1.1 connections are opened per request. Requests without a resource partition have private TLS session state. Each live transport dials the relay, including for loopback origins and when CONNECT is refused.

Run the frozen-browser socket-group witness with `MANGANESE_FROZEN_BROWSER` set to the extracted Hydrogen executable and a short `TMPDIR` path pointing to lane scratch space:

```sh
python3 -B oracle/harness/devtools-endpoint/network_pool_frozen.py
```

The witness checks a repeated request on one socket and separate socket groups when the top-frame site or privacy mode changes. The `asm-headless-fetch` tests check live HTTP/2 reuse and TLS ticket isolation, including a changed credentials mode or origin, independent relays and an explicitly refused CONNECT. The appliance transport uses SOCKS for every origin, so the loopback control checks for an attempted direct dial.

## Artifacts

`scripts/artifact fetch NAME` downloads a frozen artifact listed in `oracle/frozen/artifacts.lock` by digest into `$MANGANESE_STORE` (default `~/.local/share/manganese/store`) and verifies it, then prints its store path. `make artifact-selftest` exercises fetch against a `file://` blob base: a good blob is stored, a corrupted or truncated blob and a name missing from the lock are rejected, and a corrupted store entry is replaced. Publishing (`scripts/artifact publish REPOSITORY:TAG FILE...`) needs `oras`, the `stuff` CLI and its credentials, and access to the registry's private endpoint; a host without them keeps new artifacts in the local store.

Several crates depend on Git revisions of graviola, kbvm, rustls, tiny-skia and
webpki. Run `cargo fetch --locked` once when preparing a fresh host for
offline builds.

## Optional access

- Read access to the private `joshuarli/shadowdriver` repository, with both client revisions available in the local Git checkout at `~/repos/shadowdriver`.
- `stuff` credentials, for publishing corpora and goldens.
