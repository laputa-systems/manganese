# Ladybird with its own browser host

This headless build is the integration control for the embedded engine. It runs the pinned
Ladybird Hub, renderers, network service, cookie jar, storage, compositor
and process manager. Shadowdriver connects to a separate CDP adapter.
The [embedded browser](../engine-page/README.md#static-browser) instead
runs the engine inside a Manganese page process. Neither experiment
changes the product pin.

## Host choice

CDP works on either host. Keep the embedded one for the fleet build.
It already runs as one static executable with browser-owned requests,
bounded page processes and a narrower set of services. Keep this
direct build as the comparison for integrations where replacing those
services costs the most. Only Manganese targets deployment.
Neither host qualifies for accounts.

## How to isolate a missing capability

Start with one local consumer fixture, such as an image, a frame
or a worker. Run the same input and assertions through both hosts
at the same donor revision. Inspect the direct path through LibWeb
and its services before designing replacement behavior. If it works,
preserve that implementation where possible and test the smaller
interface it needs from Manganese. Keep the browser in charge of
system access. If both hosts fail, check the adapter and the test
itself before assuming an engine defect.

Use standards for semantics and the pinned Hydrogen behavior for
consumer compatibility. A deliberate refusal, a missing command
and a browser failure have different meanings. Preserve the result
on each host. Rebuild the control at donor updates or when a service
boundary changes. There is no second release package.

The first fork trial [repackaged test-web](../engine-closure/README.md).
Here the driver starts the [real browser services](https://github.com/LadybirdBrowser/ladybird/blob/1f8ec02e2e85d75e49e53f60400306f667f28ce9/Documentation/ProcessArchitecture.md).
It uses the headless path. No desktop or extension result follows from
this trial. The comparison uses Ladybird `1f8ec02e`, Shadowdriver
`401a3c99`, Manganese `e94e389e` and Vanadium `3c996b0d`.
The embedded executable has SHA-256
`553111219585fdcee95a533b474973f6c0e5c67738d59c37dba25a909adf5f4e`.

| Local check | Embedded | Direct |
|---|---|---|
| Passive and instrumented ten-tab orders with restart | Both passed | Both passed |
| Ten loopback origins with separate stored values | Passed | Passed |
| Original host-specific crawler | Both modes passed | Stopped at the process count in the first mode |
| TodoMVC with trusted input | 4/4 | 4/4 |
| Existing browser cases | 19/19 | 12/19 |
| HTTP PNG and scripted same-origin child frame | Neither painted | Both painted |
| Scripted web sample | 127/134 | 134/134 |
| CSS reference sample | 8/12 | 8/12 |
| All required DOM traversal checks | 1599/1607 | 1607/1607 |
| All required CSS box checks | 13/16 | 0/16 |
| Protected web cases | 178/178 | 172/178 |

The input, image and child probes are separate from the original
nineteen cases. The image and child checks compare the captured
800 by 600 PNG with a CSS reference painted by the same browser.
Removing the resource must change the capture. Both checks also passed
on frozen Hydrogen. The embedded build returned an incomplete image
and rejected the frame navigation. The direct browser passed the
three additional traversal documents. It missed five protected
margin-trim pairs and `deprecated-sameas-002.html` (ActiveCaption).
The embedded build carries CSS fixes that this fork does not.
A difference can come from the patch set as well as the host.

The direct browser missed `runtime` (resized DataView), `margins`,
`geometry` (capture dimensions), `keyboard` (split phases), `socket`
and two scope checks. It exposes media APIs the product excludes
and accepted a navigation the embedded build explicitly rejects.
The original crawler found two page processes where it expects one.
It stopped before making its later checks. The separate `insert`
case also failed on both initial builds. Hydrogen ignores empty
insertion at a caret and clears a selection. The embedded build
emitted extra trusted events at the caret. The Hub delivered
`insertCompositionText` through the input method and applied text
despite cancellation. Neither the common order nor TodoMVC exercises
that distinction.

### What the local memory samples mean

Both runs used the same client executable, two CPUs, 128 tasks and
384 MiB with no swap. These are single observations. The table shows
process counts and summed anonymous RSS in KiB. Ports separate the
ten origins. They use the same loopback address.

| Point in the run | Embedded | Direct |
|---|---:|---:|
| Before the first passive tab | 2 / 11952 | 10 / 47404 |
| One passive tab | 3 / 21524 | 11 / 60580 |
| Ten passive tabs on one origin | 12 / 102512 | 11 / 81500 |
| Ten instrumented tabs on one origin | 12 / 105244 | 11 / 83868 |
| Ten passive tabs on ten origins | 12 / 100960 | 20 / 209416 |

Peak charges across the three tests were 149655552 bytes for the
embedded run and 237162496 for the direct run. With the staged root
the direct run peaked at 231890944. These results do not establish
total system cost, site isolation, or how many real tabs fit. Only
the embedded run had the per-page and aggregate renderer budgets.

### What had to ship with the direct host

Tracing an earlier passive run gave 629620078 regular file bytes
including a Vulkan driver and LLVM. Hiding the driver manifests
reduced a subsequent trace to 418885869. Suppressing the optional
second FFmpeg load as well gave 342834172. Each staged root passed
both order modes. To repeat the controls, omit both discovery
overrides in `launch.py`, then restore the Vulkan mask alone.
File loads vary with the page and build.

With text input added the passive-only root was 342834876 bytes.
It passed all three shared crawler checks and the child probe but
could not decode the PNG. Including the resource probes brought
in `ladybird-image` and six AVIF, WebP and YUV libraries. The result
had 262 regular files and 353635950 bytes. The eight programs were
the driver, Hub, GPU, image, network, probe, renderer and video
executables. All three crawler checks, both paint probes and four
applications passed in this root. The embedded executable was
163877848 bytes with fonts. It has a smaller feature set.

The launcher adopts any driver descendants orphaned at shutdown.
It waits for them after the bridge exits, including on a client timeout
or an interrupt. If any remain after three seconds, the launcher kills
and reaps its remaining children and reports the timeout. A deliberately
stuck child exercised this path in a private PID namespace.
In a fresh PID namespace, interrupting the launcher
after the DevTools announcement or leaving it without a client until
the accept timeout left no children of the launching process.

All three Ladybird patches applied with zero fuzz at the pin and
at `495196aa4ade6d55b10223dcad6c07cdad18138d`. Check with
`patch --dry-run --batch --forward -F0 -p1` from each clean donor
tree, redirecting each patch separately. The later revision was
not built. Patch application does not check the adapter header's
calls into the donor. The [embedded rehearsal](../engine-page/README.md#rehearsing-an-upstream-update)
covers many additional changes including rendering and dependency
removal. A fork retaining those changes would inherit their upkeep.

Before choosing the direct host, demonstrate the same confinement,
network and storage authority, process budgets, single-file deployment
and retained client behavior. Preserve origin isolation. Measure the
cost of qualifying or replacing complete services. Counting C++
objects or successful subtests alone cannot decide between the hosts.

## What crosses the boundary

* [The adapter](main.rs) builds as a private example of Manganese's
  DevTools endpoint. It uses the existing WebSocket upgrade, CDP
  envelope parser, version handler, random IDs and wire library.
  The [build](bridge.sh) overlays the example and its test dependency
  using the versions in the workspace lock. No shipping crate changes.
* [The launcher](launch.py) opens a fresh local WebDriver session.
  It runs the Hub under the name the driver expects. Ladybird's
  [headless entry](https://github.com/LadybirdBrowser/ladybird/blob/1f8ec02e2e85d75e49e53f60400306f667f28ce9/UI/Qt/main.cpp)
  also enters the Hub without a Qt window. Driver and adapter listen
  on loopback inside a fresh network namespace. A client must connect
  or reconnect within 30 seconds. On exit, the [session owner](driver.py)
  deletes the driver session, including when startup has returned a
  session ID with unusable capabilities. Use only local test pages
  and private scratch profiles.
* [WebDriver BiDi](https://www.w3.org/TR/webdriver-bidi/) carries tab,
  navigation, script, preload, input, viewport and screenshot commands.
  The client sees real Ladybird and LibJS identities. A requested
  execution context must match the session's live default realm.
  The adapter uses script evaluation for layout metrics and indirect
  eval in preload functions. This leaves page overrides and CSP as
  compatibility risks. Capturing an inactive document requires
  activation. It can change visibility, focus and timer scheduling.
* At the pin, BiDi accepted a data collector but returned no body
  for a completed local response. Cookie lookup was unavailable
  over BiDi even when the classic driver returned the HttpOnly
  cookie. The [driver](driver.patch) and [Hub](webview.patch)
  patches expose a small set of private operations. The adapter
  uses the [existing inspector and cookie jar](HostInspection.h)
  and sends whole text insertions through the platform input
  method. [The fetch patch](fetch.patch) reports a stopped
  transport to the inspector when it loses its delivery callbacks.
  A transferred transport remains distinct from a canceled request.
* [Response capture](network.rs) keeps at most 32 transfers and
  4 MiB of payload per attached tab. Independent tabs can reuse the
  same donor request number. A body is available only after a successful
  finish with the expected length. These checks cover local, plain
  responses. Redirect chains, compression, interception and arbitrary
  remote objects remain open.

Use the donor [license](../engine-js/LICENSE.ladybird) and the notices
on the patches. The local adapter and header live outside the checkout.
The patches only enter temporary build trees. The driver and Hub
builds publish the required files in fresh `.ready` directories after
linking. Each build holds the donor lock. Run them in sequence.
Ctrl-C stops the active compiler group and cleans its stage. Run that
step again to resume. Use the last line of each successful build's
output to find its files. The driver build drops
the WebSocket target's unused DNS link input and requires all its
symbols to resolve. The library build uses the pinned Ninja graph and
compiler flags. The runtime binds the two modified libraries at
their canonical paths. Changing the search path in just the Hub
left the renderers using the original LibFetch.

## Reproduce

Use Threadripper with the [local Ladybird prerequisites](../wpt/README.md#local-browser-contracts)
and the clean `--no-js-jit` build at the [pin](../wpt/ladybird.rev).
Set `LADYBIRD_ROOT` to that checkout at its original physical path.
The graph includes absolute paths. Set `SHADOWDRIVER_SOURCE` to
the Git checkout used by the [pinned client](../native-shadowdriver/linux/run.sh)
and `VANADIUM` to the checkout with the frozen web sample and TinySpeedo
applications. To compare both hosts, also build the static embedded
browser in this checkout. Run from the Manganese root.

```sh
set -eu
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR"
trial=oracle/harness/engine-host
driver=oracle/harness/native-shadowdriver/linux/run.sh
agent-admit --memory-max 2G --wait 30m -- cpu-slot run --cpus 2 -- \
    sh "$trial/driver.sh" >"$TMPDIR/host-driver.log"
HOST_DRIVER=$(tail -1 "$TMPDIR/host-driver.log")
agent-admit --memory-max 5G --wait 30m -- cpu-slot run --cpus 4 -- \
    sh "$trial/webview.sh" >"$TMPDIR/host-libs.log"
HOST_LIBS=$(tail -1 "$TMPDIR/host-libs.log")
export HOST_DRIVER HOST_LIBS
agent-admit --memory-max 3G --wait 30m -- cpu-slot run --cpus 3 -- sh "$trial/bridge.sh"
test_bin=$(agent-admit --memory-max 3G --wait 30m -- cpu-slot run --cpus 3 -- \
    env CARGO_BUILD_TARGET=x86_64-unknown-linux-musl \
    RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=pie -C link-arg=-fuse-ld=mold -L native=/usr/local/lib/manganese/static-unwind" \
    sh "$driver" --build-only)
compare_hosts() {
    cpu-slot run --cpus 2 --timeout 2100s -- \
        agent-admit --memory-max 384M --pids-max 128 --wait 30m -- \
        unshare -Urn python3 -B "$trial/compare.py" "$test_bin" "$@"
}
direct_check() {
    program=$1
    shift
    agent-admit --memory-max 768M --wait 30m -- cpu-slot run --cpus 2 -- \
        timeout -k 5 950 unshare -Urnp --mount-proc --kill-child \
        python3 -B "oracle/harness/engine-page/$program" \
        --browser "$PWD/$trial/launch.py" "$@"
}
compare_hosts --host embedded
compare_hosts --host direct
```

After a [paired build](../engine-page/README.md#full-browser-on-crabc),
also run `compare_hosts --host crabc`. This uses the same crawler,
fixtures, profile checks and memory limits as the musl build.

The [comparison](hosts.rs) uses the original crawler's session,
server, readiness function, page opener and PNG checks. It runs
passive and instrumented ten-tab orders and a separate check on
ten loopback ports. The pinned server starts 64 workers per listener.
The [test-only patch](../native-shadowdriver/linux/listener.patch) exposes
its configurable constructor in the private source archive. Each of the
ten listeners uses two workers. The order tests keep the original
server defaults. A successful order requires document and XHR
bytes, a trusted click, an HttpOnly cookie, pending-request counts,
a viewport change in a sibling, three distinct order states, matching
fresh tabs and a browser restart with persisted storage. The client
records anonymous RSS across the browser's process tree. This includes
the external adapter on the direct run and excludes the client itself.
Counts can change as helpers start or exit. Group peaks include the
client, kernel memory and any page cache charged to this group.

Keep running the original [Manganese crawler](../engine-page/README.md#shadowdriver-check)
separately. It also requires a specific process tree, engine identity,
inspector counters, DOM operations, additional cancellation cases and
reconnection. The common journey cannot satisfy that gate.

## Stage the actual browser

Trace both browser launches in a successful order and collect the
files the driver, Hub and its processes used. The trace is a starting
list. It can include files opened during discovery or miss late loads.
The second run checks the result in a read-only root without mounting
the donor checkout or system libraries into the browser.

```sh
HOST_OBSERVE=$(mktemp -d "$TMPDIR/host-inputs.XXXXXXXX")
export HOST_OBSERVE
compare_hosts --host direct --case passive
direct_check journey.py --case image
direct_check journey.py --case child
agent-admit --memory-max 1G --wait 30m -- cpu-slot run --cpus 1 -- \
    python3 -B "$trial/package.py" "$HOST_OBSERVE" >"$TMPDIR/host-root.log"
unset HOST_OBSERVE
HOST_RUNTIME=$(tail -1 "$TMPDIR/host-root.log")
export HOST_RUNTIME
compare_hosts --host direct
direct_check journey.py --case image
direct_check journey.py --case child
direct_check journey.py --case extension-labels
direct_check journey.py --todos "$VANADIUM/.work/src/js-benchmarks/TinySpeedo"
```

The last extension check uses the staged runtime and one unpacked
MV3 directory under the trial's temporary root. WebDriver cannot
forward this browser switch. [The launcher](launch.py) mounts the
directory read-only and uses [a launch wrapper](extension_linux.sh)
to pass it to the original browser. This check covers the content
script and the isolated world. The deployed browser uses neither the
wrapper nor the adapter.

The full-root discovery run hides Vulkan driver manifests and limits
Ladybird's optional system FFmpeg lookup to an unpopulated path under
`/driver`. The staged run uses neither override. It must succeed
with the packaged files alone. See `files.tsv` beside the staged root
for each regular file, byte count and digest. The root contains the
WebDriver service. The external launcher, CDP adapter, test client,
kernel interfaces and writable profile sit outside that count.
It is a local experiment with absolute paths and a partial resource
set. Do not redistribute the tree.

## Compare web behavior

Install the [paired sample](../engine-page/README.md#paired-web-sample)
first. Run both profiles. Keep unsupported cases and observations
separate. A protected comparison exits nonzero on a lost pass.

```sh
unset HOST_RUNTIME
direct_check journey.py --todos "$VANADIUM/.work/src/js-benchmarks/TinySpeedo"
direct_check sample.py --engine "$VANADIUM"
direct_check sample.py --engine "$VANADIUM" --area dom/traversal
direct_check sample.py --engine "$VANADIUM" --area css/css-box
direct_check sample.py --engine "$VANADIUM" --contracts
```

For an individual browser case use `direct_check journey.py --case orders`.
See `journey.py --help` for the other cases. A staged run may need
more files for other pages. Repeat with `HOST_RUNTIME` unset to
separate staging errors from browser behavior.

To isolate scripted failures on the [full canary](../engine-page/README.md#embedded-web-canary),
use the staged root above and repeat with the embedded binary under
its normal delegated limits. The direct run identifies the launcher
by hash. Record the runtime's `files.tsv` and adapter revision too.

```sh
direct_check sample.py --canary --engine "$VANADIUM" --area dom/ranges
direct_check sample.py --canary --engine "$VANADIUM" --area shadow-dom
```

At `57f0eaaa` with donor `1f8ec02e`, both staged profiles passed
44,492/44,651 required cases in DOM Range. Shadow DOM gave
8,610/8,661 after using the Hydrogen report window. One report
(`reference-target/tentative/event-path.html`) remained incomplete
and earned none of its twelve cases. Neither figure covers the
whole web platform.

Both direct profiles returned 1,840/1,840 on each of
`Range-insertNode.html` and `Range-surroundContents.html`, and
6,908/6,908 on `shadow-dom/declarative/gethtml.html`. The embedded
control at `b0ba7e9b` did not support the two iframe navigations
and lost the Shadow DOM renderer. The first two use two independent
children loaded from `Range-test-iframe.html`. Test parent access
to both documents, script execution in each one and load order
separately from painting.
