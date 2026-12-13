# Blink document reference

Run this witness against the retained Chromium engines. It uses Blink's
public view, frame, widget and navigation interfaces. A Rust entry point reads
the parsed DOM text with JavaScript disabled. A second invocation enables
JavaScript, changes the same element in the frame's main world and observes
the mutation from Rust. It does not use
`content_shell`, Blink test helpers, or a replacement parser.

The reference needs the pinned source-oracle volume, the campaign Rust
toolchain, and the static Expat archive built from Chromium's vendored source.
Place the Expat archive at `.work/tmp/blink-libexpat.a`; its SHA-256 must be
`974dbf03a9239ad4e92372cbc34629fd6abaafd7e95b725f7d1798384b1b1c4b`.
Choose a new output directory for each run. Run from the repository root:

```sh
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR/expat"
python3 -B oracle/harness/font-match/assets.py
flock /tmp/stuff-build-slot-3.lock docker run --rm --network none --user "$(id -u):$(id -g)" \
  -v manganese-oracle-work-amd64:/work:ro -v "$PWD/oracle/harness/blink-embed:/recipe:ro" \
  -v "$TMPDIR/expat:/output" --entrypoint sh \
  sha256:6ac9e067d7038d17acc4b5f876e0793ad39a334bb9c1d5666ed2f6b7c17c2c02 /recipe/static-expat.sh
cp "$TMPDIR/expat/libexpat.a" "$TMPDIR/blink-libexpat.a"
flock /tmp/stuff-build-slot-1.lock timeout -k 30 2700 docker run --rm --network=none --memory 20g --memory-swap 20g --cpus 8 \
  --user "$(id -u):$(id -g)" \
  -v manganese-oracle-work-amd64:/source:ro -v "$PWD:/lane" \
  -v "$HOME/.rustup/toolchains/nightly-2026-11-09-x86_64-unknown-linux-musl:/rust-toolchain:ro" \
  -v /usr/local/lib/manganese/static-unwind:/static-unwind:ro \
  -e TMPDIR=/lane/.work/tmp -e KACHE_DISABLED=1 \
  --entrypoint sh sha256:6ac9e067d7038d17acc4b5f876e0793ad39a334bb9c1d5666ed2f6b7c17c2c02 -ec '
    recipe=/lane/oracle/harness/blink-embed
    python3 -B "$recipe/prepare-noglib.py" --source /source --output "$TMPDIR/blink-gn"
    python3 -B "$recipe/reference.py" --cargo-host --quick-link \
      --gn-output "$TMPDIR/blink-gn/out/blink-noglib" --output "$TMPDIR/blink-cargo" \
      --rustc /rust-toolchain/bin/rustc --cxx /opt/chromium-llvm/bin/clang++ \
      --readelf /opt/chromium-llvm/bin/llvm-readelf --static-unwind /static-unwind \
      --static-expat "$TMPDIR/blink-libexpat.a" --font-assets "$TMPDIR/font-match/assets"
  '
export BLINK_OUTPUT="$TMPDIR/blink-cargo"
```

The preparation step turns off `use_glib` and `use_gio` in the pinned GN
configuration. It rebuilds the message-pump selection, the GIO proxy config
and the affected UI objects using that graph. It uses Chromium's epoll pump
and Wayland fd watcher, and rearchives base and net from the new member lists.
The remaining objects and generated inputs come from the pinned source-oracle
build. This recipe qualifies the exploratory renderer's lazy link closure.

The diagnostic `--quick-link` uses eight ThinLTO workers and sets both LTO
optimization and code generation to level zero. Omit the flag for the
original two-worker optimized link. Both use the same GN object inputs.

The script checks the hashes of GN configuration, link and Blink core build
edges, V8 snapshot, ICU data and the supplied Expat archive. It uses the
production Chrome link edge as a lazy object closure. It records the ELF,
link map, extraction reasons, dynamic undefined symbols and loader-resolved
startup libraries under the output directory, including when the document
witness fails. The link drops Chrome's unused shared link flags and checks
for unexpected libraries before publishing the output. See the
[native support inventory](../../../docs/oracle.md#native-support-libraries).
The link map also gates the allocator providers. Each launch checks
BackupRefPtr pool membership for a `malloc` allocation and a Blink buffer
allocation. See the [allocation domains](../../../docs/oracle.md#renderer-allocation-domains).
The Cargo host also reports whether a 64-byte Rust `Box` lies in the
BackupRefPtr pool before argument parsing and again with a live frame.
The first sample is outside the pool and the second is inside it. Pool
membership measures allocator configuration. A negative result alone
cannot identify musl as the provider.

To check the binding independently, locate the campaign `host-std.rlib`
entry for `__rustc::__rdl_alloc` in `blink-host.map`. Disassemble that
address range with `objdump -d` and look up the indirect jump and call
slots in `readelf -rW blink-host`. Their relative relocation addends
match the executable's own `malloc` and `posix_memalign` addresses in
`llvm-nm -D blink-host`. The link map attributes both to Chromium.
Re-executing this ELF with a different role preserves those bindings,
including for code that never starts Blink.

The retained ThinLTO cache is
under `.work/tmp/blink-thinlto-cache`.

The build embeds the pinned ICU data and V8 snapshot in the witness ELF. The
host creates anonymous files for the two Chromium descriptor APIs. With
JavaScript disabled, direct and explicit musl-loader execution
both returned `Blink document`. With JavaScript enabled, both returned
`JS mutation λ`. Rust checked the immediate value and the observer payload;
Blink read the mutated node after the exception and recovery check.
The V8 snapshot SHA-256 was
`29b7cc93dff5d6a695fac6fd97cc4e412dbb225bc338618b1beb7d9b9774e69e`.
The ICU data SHA-256 was
`e1ed8f674bb8449731b79cae956042da59f9ecbd37c8d3f86586a22b4836e5b2`.

The renderer also embeds the 25 frozen Noto faces and the frozen Fontconfig
matching rules. It registers each face through a sealed descriptor and creates
its Fontconfig instance in the renderer before starting threads. The embedded
configuration omits the package's directory, cache and optional user and local
includes. The renderer sets ICU's default to UTC before Chromium initializes
ICU. Both frozen persona captures report UTC and a zero offset. The scripted
document checks those values through JavaScript.

On Threadripper, run the linked witness in a private filesystem with
`bwrap` and trace all file calls with `strace`.

```sh
python3 -B oracle/harness/blink-embed/isolation.py "$BLINK_OUTPUT"
```

The private root exposes the witness, the musl loader, the environment
launcher, `/proc` and `/dev`. All four launches must render the expected DOM
text and show a successful empty-environment exec in the trace. The trace
rejects attempts to read host font directories, Fontconfig caches or timezone
files.

This is a process-exit-only exploratory witness. It does not establish safe
shutdown of the global ThreadPool, Mojo, or Blink state, and must not be reused
as a long-lived engine boundary. Chromium documents that ThreadPool shutdown
can leave CONTINUE_ON_SHUTDOWN tasks running.

The Cargo witness uses the pinned campaign nightly in an isolated workspace.
Both standard libraries define `rust_eh_personality`. The linker wrapper checks
the campaign rlib digest, makes that one symbol local in a private copy with
the builder's llvm-objcopy and checks the resulting digest. Chromium's bitcode
and the installed toolchain stay unchanged. This avoids the need for opt and
llc in the builder. Remove the transformation once the two runtimes can link
without competing definitions. Omit `--cargo-host` to reproduce the no-std
reference with the same production graph. Neither route proves cross-runtime
unwinding or allocation interoperability. The host uses panic=abort.

The reference embeds ICU data and the V8 snapshot and needs no system GLib. Its
Chrome link edge supplies V8 together with Blink. The separate
[`v8_monolith` probe](../../probes/engine/linux/README.md) generates a
different graph without the external snapshot. Static Expat
removes the direct Expat dependency. The approved per-object inventory,
shipping binary and offline product integration remain open. The standalone child memory
coordinator still needs a browser-owned memory policy service.

To compare the document-service handoff with Hydrogen, first build the reference
above and capture Hydrogen's two ordinary navigations.
Run from the repository root:

```sh
archive=$(scripts/artifact fetch chromium-156.0.8078.79-r2-linux-x86_64-musl.tar.xz)
mkdir -p "$TMPDIR/browser" "$HOME/.s"
tar -xJf "$archive" -C "$TMPDIR/browser"
export HYDROGEN_CHROME="$TMPDIR/browser/chromium-156.0.8078.79-r2-linux-x86_64-musl/chrome"
(
  set -eu
  short="$HOME/.s/mn-blink-$$"
  ln -s "$TMPDIR" "$short"
  trap 'unlink "$short"' EXIT
  TMPDIR="$short" python3 -B oracle/harness/blink-embed/hydrogen.py \
    --browser "$HYDROGEN_CHROME" --scratch "$TMPDIR" --output "$TMPDIR/dom" --lifecycle-output "$TMPDIR/events"
  TMPDIR="$short" python3 -B oracle/harness/blink-embed/hydrogen.py --page-script \
    --browser "$HYDROGEN_CHROME" --scratch "$TMPDIR" --output "$TMPDIR/script-dom" --lifecycle-output "$TMPDIR/script-events"
)
export MANGANESE_BLINK_HOST="$BLINK_OUTPUT/blink-host"
export MANGANESE_BLINK_ORACLE="$TMPDIR/dom" MANGANESE_BLINK_LIFECYCLE="$TMPDIR/events"
blink_test() {
  flock /tmp/stuff-build-slot-1.lock cargo test --locked --offline --target x86_64-unknown-linux-musl \
    -p asm-headless-fetch --test initial_document "$1" -- --exact --ignored
}
blink_test blink_session_reaps_after_partial_document
blink_test completed_navigation_reaches_blink
blink_test consecutive_navigations_reach_one_blink_frame
export MANGANESE_BLINK_ORACLE="$TMPDIR/script-dom" MANGANESE_BLINK_LIFECYCLE="$TMPDIR/script-events"
blink_test page_exception_and_microtasks_reach_one_blink_frame
```

Hydrogen needs a short Unix socket path. In deep worktrees, bind the scratch
directory as `/tmp` in a private mount namespace and use that mount for both
`TMPDIR` and `--scratch`. Hydrogen resolves the temporary socket directory
before binding. Set `FONTCONFIG_PATH` to the bundled `fontconfig` directory
and `FONTCONFIG_FILE` to its `fonts.conf` for the appliance font policy.
The capture filters CDP lifecycle events by frame and loader. The Rust host
checks each callback URL during the commit and reports the observed order. Scripted pages record an
error thrown by the DOMContentLoaded listener, microtasks at parse, dispatch
and load, and a separate call to the page's `afterLoad()`. Hydrogen supplies
the exception description through Runtime.evaluate. The bridge returns the
V8 exception text to Rust and requires the queued DOM change to occur across
the explicit checkpoint. The scripted capture adds the exception as a fifth
line per page.

For the negative control, run the following in the same shell. The comparison
must exit 101 showing `DOMContentLoaded,load` against `load,DOMContentLoaded`
for the first response.

```sh
printf '%s\n' 'load,DOMContentLoaded' 'DOMContentLoaded,load' > "$TMPDIR/wrong"
export MANGANESE_BLINK_ORACLE="$TMPDIR/dom" MANGANESE_BLINK_LIFECYCLE="$TMPDIR/wrong"
blink_test consecutive_navigations_reach_one_blink_frame
```

The test triggers navigation through the existing document service, then passes
its completed response URL, content type and bytes to the Rust reference host.
The first navigation redirects. Blink's document URL, base URL, text and element
bounds are compared with the Hydrogen capture. The first test starts a fresh
Blink process for each response. The session test sends both completions to the
same frame, waiting for each result before starting the next navigation. It checks
that both completions name the same frame and have different loader IDs. The
reference accepts UTF-8 HTML bodies shorter than 64 KiB. This harness handoff is
not connected to the ordinary product launcher.

## Experimental private allocator link

The executable ThinLTO replay supplies the launcher's native archive.
It needs the libc buffer transfers described below during startup.
The filtered relocatable link
alone leaves unresolved references because it retains callers that the
executable link dropped. For example, the executable discards
`cookie_access_result.o` and the relocatable route still requires
`net::CookieAccessResult::~CookieAccessResult()`.

After the Cargo witness above, run the following in the same builder with
the same mounts and environment. Use a fresh output directory. LLD's
`extracted.tsv` records selected members before garbage collection.
The Cargo linker records discarded sections and Wayland symbol traces in
`sections.log`. Replay the selection without Chromium's unwinder or members
that appear in the discarded sections but have no contributions in
`blink-host.map`. The script checks the complete pinned shim archive and
rebuilds a thin archive from its surviving members. Use the partial map to
verify the allocator shim, then rename
symbols in the individual native objects. Linking the merged partial
object would keep unrelated sections with identical local names alive.
ThinLTO cache hits leave empty files at `--lto-obj-path`, so this step
runs without the cache.

The executable retains ANGLE's Vulkan backend. Check the post-LTO
`DisplayVkWayland.o: reference to wl_display_` rows in `sections.log`
against the calls in `objdump -Cd blink-host`. The display probe, startup,
shutdown and window check use Wayland even though the executable drops
`wl_closure_invoke`. Both `wayland-client.o` and `connection.o` supply
live functions, so removing either entire object would break this graph.

```sh
python3 -B /lane/oracle/harness/blink-embed/private-engine.py \
  --gn-output "$TMPDIR/blink-gn/out/blink-noglib" \
  --witness "$TMPDIR/blink-cargo" --output "$TMPDIR/filtered" \
  --llvm /opt/chromium-llvm/bin
```

To reproduce the linked ELF, save the following wrapper as
`$TMPDIR/exe-cxx` in the builder. It keeps the 32 allocator entry points
available for renaming and saves the executable link's native objects.

```sh
#!/bin/sh
set -eu
case " $* " in
    *bridge.cc*) set -- "$@" -DINSIDE_BLINK -DMANGANESE_RENDERER ;;
    *production-link.rsp*)
        for arg do
            shift
            case "$arg" in
                @*production-link.rsp)
                    awk '!/^-Wl,--thinlto-cache-/' "${arg#@}" > "$TMPDIR/exe-lto/link.rsp"
                    arg="@$TMPDIR/exe-lto/link.rsp" ;;
            esac
            set -- "$@" "$arg"
        done
        while read -r name private; do
            set -- "$@" "-Wl,-u,$name"
        done < "$TMPDIR/filtered/allocator.symbols"
        set -- "$@" -Wl,-u,manganese_blink_dispatch -Wl,-u,manganese_blink_resources \
            -Wl,-u,manganese_blink_add_script \
            -Wl,-u,manganese_blink_wait -Wl,-u,manganese_blink_detach \
            -Wl,-u,manganese_blink_paint "-Wl,--lto-obj-path=$TMPDIR/exe-lto/lto.o" ;;
esac
exec /opt/chromium-llvm/bin/clang++ "$@"
```

In the builder, reuse the prepared GN output and run the Cargo witness
again. The linker script expects llvm-objcopy beside the compiler.
The native manifest uses the pinned builder paths without whitespace.
Keep the assembly and other native members from the filtered link and
replace its ThinLTO output with the executable's objects.

```sh
export PATH=/opt/chromium-llvm/bin:$PATH
mkdir "$TMPDIR/exe-lto"
chmod +x "$TMPDIR/exe-cxx"
ln -s /opt/chromium-llvm/bin/llvm-objcopy "$TMPDIR/llvm-objcopy"
python3 -B /lane/oracle/harness/blink-embed/reference.py --cargo-host --gn-output "$TMPDIR/blink-gn/out/blink-noglib" --output "$TMPDIR/exe-witness" --rustc /rust-toolchain/bin/rustc --cxx "$TMPDIR/exe-cxx" --readelf /opt/chromium-llvm/bin/llvm-readelf --static-unwind /static-unwind --static-expat "$TMPDIR/blink-libexpat.a" --font-assets "$TMPDIR/font-match/assets"
set -eu
cd "$TMPDIR/exe-lto"
cp "$TMPDIR/filtered/allocator.symbols" .
cp "$TMPDIR/exe-witness/host-std.rlib" .
cp "$TMPDIR/filtered/icudtl.dat" "$TMPDIR/filtered/snapshot_blob.bin" .
printf '%s\n' lto.o* > native.rsp
tr ' ' '\n' < "$TMPDIR/filtered/native.rsp" > old.rsp
awk '!/\/objects\/lto/ {sub("/tmp[^/]+/engine/members/", "/filtered/members/");print}' old.rsp >> native.rsp
llvm-ar rcS native.a @native.rsp
cat allocator.symbols /lane/oracle/harness/blink-embed/libc.symbols > combined.symbols
llvm-objcopy --redefine-syms=combined.symbols native.a engine.a
```

Back on Threadripper, run the diagnostic Cargo link from the repository
root. Use one writer per engine directory for the link trace and map.
The linker checks the pinned std archives, traces references and
definitions on both sides of the allocator boundary and checks the
campaign unwinder. Native preparation remains outside Cargo.
The four libc functions in `libc.symbols` can return musl allocations
that the engine releases with PartitionAlloc. The linker builds
`private-libc.c` separately so only this object can transfer those
buffers. Caller-provided path buffers stay with their caller. The bridge
writes into Rust-provided storage and borrows callback bytes synchronously.

```sh
export TMPDIR="$PWD/.work/tmp"
export BLINK_ENGINE="$TMPDIR/exe-lto"
export BLINK_ICU_DATA="$BLINK_ENGINE/icudtl.dat"
export BLINK_V8_SNAPSHOT="$BLINK_ENGINE/snapshot_blob.bin"
flock /tmp/stuff-build-slot-1.lock cargo rustc --locked --offline \
  --manifest-path oracle/harness/blink-embed/Cargo.toml \
  --target-dir "$TMPDIR/host-test" --target x86_64-unknown-linux-musl \
  -- -Cpanic=abort -Clinker-flavor=gcc \
  -Clinker="$PWD/oracle/harness/blink-embed/private-link.sh"
python3 -B oracle/harness/blink-embed/bindings.py "$BLINK_ENGINE"
binary="$TMPDIR/host-test/x86_64-unknown-linux-musl/debug/blink-host"
readelf -d "$binary"
readelf -rW "$binary" | rg ' (malloc|calloc|free|posix_memalign|realloc) '
timeout 30 "$binary" --script
```

## Document service with a renderer

The optional `blink-renderer` build of the Linux x86-64 launcher uses the
executable ThinLTO archive above. GN preparation, the witness link, archive
selection and symbol rewriting still run outside Cargo. Rebuild the archive
after changing the C++ bridge and force a relink after replacing native inputs.
Cargo does not track files read by the private linker.

```sh
export CARGO_TARGET_DIR="$TMPDIR/target" RUSTC_WRAPPER=kache
flock /tmp/stuff-build-slot-1.lock cargo rustc --locked --offline \
  --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --example document_service --features blink-renderer -- \
  -Cpanic=abort -Clinker-flavor=gcc \
  -Clinker="$PWD/oracle/harness/blink-embed/private-link.sh" \
  -Clink-arg=-Wl,--strip-debug
export MANGANESE_LAUNCHER="$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug/examples/document_service"
python3 -B oracle/harness/blink-embed/bindings.py "$BLINK_ENGINE"
readelf -d "$MANGANESE_LAUNCHER"
flock /tmp/stuff-build-slot-1.lock cargo test --locked --offline \
  --target x86_64-unknown-linux-musl -p asm-headless-fetch --lib \
  network_role::lifecycle_tests::renderer_releases_frame_and_process -- --exact --ignored
```

Run the comparison in the builder with networking disabled, the checkout
mounted at `/lane`, the worktree scratch directory mounted at `/scratch`
and both `HOME` and `TMPDIR` set to `/scratch`. Set the Hydrogen font variables
as in the standalone capture.

```sh
cd /lane
python3 -B oracle/harness/blink-embed/renderer.py --hydrogen "$browser/chrome" \
  --launcher /scratch/target/x86_64-unknown-linux-musl/debug/examples/document_service \
  --scratch /scratch
```

The comparison checks seven observations per document. It compares lifecycle
order and the initial text, reads the same DOM node before and after a V8
mutation, and checks the mutation result, an awaited promise and a thrown
exception. The isolated resource test closes one frame without an inspector
and another after inspecting the title set by an inline script. Each child
must exit successfully within two seconds and the parent's descriptors,
role threads and child PIDs must return to baseline.

The browser prepares one renderer before opening DevTools and uses it for
the first completed top-level response. Subsequent documents get fresh
renderers. The browser sends the final URL, HTTP status, MIME type
and body through a private socket. Blink's frame callbacks establish
DOMContentLoaded and load order. The browser accepts the events and
attaches the command queue only for the current loader. Each attached
CDP client gets a fully trusted inspector session on its first renderer
command. The bridge forwards inspector notifications to that session,
including while waiting for the next command. The bridge implements
Blink's DevToolsAgent client and registers the main-thread V8 inspector
and the DOM, Page, Accessibility, Emulation, Log and Memory agents. Blink's
full WebDevToolsAgentImpl also constructs InspectorOverlayAgent, which
dereferences the layer-tree debug state even though a non-composited
widget returns null. Detaching the CDP client retires its inspector.
Replacing the loader or closing the target retires the document and
disposes its remaining inspectors before closing the view.

For a comparison with shared read-only inputs, set `BLINK_ENGINE` to the
prepared engine directory and `BLINK_HYDROGEN` to the verified browser
directory. When rebuilding the bridge locally, set `BLINK_ENGINE_ARCHIVE`
to the rebuilt archive. `compare.sh renderer` writes its link outputs
under the lane's scratch directory.

Run the CDP comparisons under the same launcher:

```sh
flock /tmp/stuff-build-slot-1.lock sh oracle/harness/blink-embed/compare.sh cdp_inventory --probe dom
flock /tmp/stuff-build-slot-1.lock sh oracle/harness/blink-embed/compare.sh cdp_inventory --probe scripts
flock /tmp/stuff-build-slot-1.lock sh oracle/harness/blink-embed/compare.sh cdp_inventory --probe history
flock /tmp/stuff-build-slot-1.lock sh oracle/harness/blink-embed/compare.sh cdp_inventory --probe errors
flock /tmp/stuff-build-slot-1.lock sh oracle/harness/blink-embed/compare.sh cdp_inventory --probe inspector
flock /tmp/stuff-build-slot-1.lock sh oracle/harness/blink-embed/compare.sh cdp_inventory --probe input
flock /tmp/stuff-build-slot-1.lock sh oracle/harness/blink-embed/compare.sh cdp_inventory --probe emulation
```

The DOM probe uses one HTTP origin for both browsers. The candidate reaches
it through the fixture's SOCKS5 relay. The comparison maps frame and loader
tokens, session-local DOM node IDs, document-local backend node IDs, AX node
IDs, V8 object IDs and V8 context IDs to first-use ordinals within each
identifier kind. This preserves references across replies and events.
It compares payload fields and array order exactly. The history comparison
maps opaque navigation-entry IDs the same way. The script witness checks
that registration IDs are distinct and that the scripts run in order
before document load, survive a loader replacement and run immediately
when requested in a live document.

The input comparison checks activation from a widget click, trusted keyboard
and wheel events, wheel scrolling and cancellation, and IME text insertion. The emulation comparison checks
the viewport at document start and after a live resize, media queries, focus,
Intl locale, Date timezone, and the user-agent string in JavaScript and the
navigation request. The non-composited widget supports the CSS viewport and
device pixel ratio. Screen geometry and compositor transforms need a
composited widget.

## Renderer confinement on Linux x86-64

Untrusted document and script input must not give the renderer access
to browser files, credentials or network sockets.
The same executable starts a launcher with an empty environment and
only the IPC socket on stdin and the standard output streams. The launcher
sets no-new-privileges, unshares user, network and PID namespaces, maps
only the invoking uid and gid, and starts the renderer as namespace PID 1.
The second exec as a non-root user drops namespace capabilities. The
renderer gives Blink embedded ICU and snapshot data through memfds.
Skia reopens Fontconfig's `/proc/self/fd/N` names during layout. Before
installing the filter, the renderer retains read-only handles to the embedded
font memfds and replaces the bridge's writers with read-only handles.
The bridge seals size and further seal changes. The process-host witness
checks these seals and the access mode of every renderer font descriptor.
Until the private archive is rebuilt, the x86-64 link adapter translates the
old seal request only for the named font memfds. Remove the fcntl adapter
when the prepared archive contains the updated bridge.

The private link also turns Blink's one-shot input rearm into a delete
and add with the original event data. It uses read for nonempty zero-flag
receives and uses the x86-64 kernel SIGPIPE default disposition in the
fork child. Remove those adapters when the retained pump and Rust spawn
path issue those operations directly. The link wraps read-only `fopen` and `access(R_OK)` for those exact names.
It duplicates existing handles and leaves all other calls to libc.
Only the renderer populates this table. Remove the wrappers when the
engine accepts font streams directly.

After Blink initializes and before reading the first document byte, the
renderer installs the pinned filter across all threads with seccomp TSYNC
and sends the one-byte ready greeting. The renderer can then wait for any
target's first commit. It reads that document's frame token before creating
the Blink frame and passes the loader token to Blink at navigation commit.
No path grants are needed.

Use the comparison commands below with the appliance container settings.
Both browsers install their own filters. The comparison calls the appliance
probe at DevTools readiness and after navigation, checks the process group
and requires the candidate renderer to disappear on Browser.close.
It checks each candidate thread's filter and capabilities, compares the
three namespaces with the browser and checks descriptors and environment.
The script comparison also checks German decimal formatting with Intl.

To compare decisions on Threadripper, prepare the pinned Chromium build
volume as described in docs/oracle.md, then run from the repository root:

```sh
export TMPDIR="$PWD/.work/tmp" CARGO_TARGET_DIR="$PWD/.work/tmp/target" RUSTC_WRAPPER=kache
mkdir -p "$TMPDIR"
flock /tmp/stuff-build-slot-1.lock make sandbox-harness
flock /tmp/stuff-build-slot-1.lock cargo build --locked --offline --target x86_64-unknown-linux-musl -p sandbox
python3 -B oracle/harness/sandbox/control.py check
flock /tmp/stuff-build-slot-1.lock cargo test --locked --offline --target x86_64-unknown-linux-musl -p sandbox
```

The harness evaluates the pinned Chromium policies with Chromium's BPF
verifier. The control compares the Rust decision table against those
answers for 1,028 syscall numbers and eight argument patterns per role,
including invalid ABI numbers and high words. It also injects a wrong
renderer answer. The compiler unit test interprets the generated BPF
against the Rust decisions. The kernel test installs the renderer filter
in disposable children on Alpine and requires EPERM for opening a readable
file and executing root-setuid /bin/su, and SIGSYS for unshare and ptrace
of a live sibling.

## Static page screenshots

Prepare the verified browser root and private engine above in this checkout.
Rebuild the native inputs whenever the bridge or its headers change. Cargo
does not track the private archive, so remove the stale launcher with
`cargo clean --target-dir "$TMPDIR/target" -p asm-headless-fetch` after
replacing it. On Threadripper, run from the repository root with a free slot.

```sh
flock /tmp/stuff-build-slot-1.lock make assembly A=static-renderer
flock /tmp/stuff-build-slot-1.lock sh oracle/harness/blink-embed/compare.sh renderer
```

The page target accepts `DOM.getBoxModel` and full-viewport
`Page.captureScreenshot` with no options or `{"format":"png"}`.
The launcher reads `MANGANESE_JAVASCRIPT=0` to disable scripts in each
new renderer. The default is enabled. The browser handles same-origin
stylesheet and PNG GETs during commit through the current loader's
resource fetch path. Each response must be a nonempty 200 of the requested
media type within 1 MiB. Redirects and post-load requests are unsupported.

Blink updates the local frame through paint and lends the resulting cc
record to Rust synchronously. The bridge embeds the pinned HTML, quirks
and Linux user-agent styles and uses slight hinting at device scale one.
The renderer replays integer rectangles,
translations, clips, opacity groups, native-size RGB/RGBA PNGs and
black identity-transform TrueType masks. Unsupported paint fails the command.
The compositor blends the page raster over white before PNG encoding.
The comparison decodes both PNGs and requires every RGBA byte and each
selected element's entire box model to match at 640 by 480, device scale 1.
