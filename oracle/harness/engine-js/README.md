# LibJS against Vanadium's JavaScript corpus

The [adapted static shell](#dataview-bounds) passed all 93,004 admitted cases twice.
At [Ladybird 1f8ec02](../wpt/ladybird.rev), the original interpreter passed
92,983 of the 93,004 admitted cases. Keep this result separate from
the browser and Vanadium's protected pass ledger.

| Shell | Pass | Fail | Unsupported | Crash or timeout |
|---|---:|---:|---:|---:|
| Vanadium 38344ee | 28,349 | 0 | 64,655 | 0 |
| LibJS, 6 CPUs | 92,983 | 21 | 0 | 0 |
| LibJS, 4 CPUs | 92,983 | 21 | 0 | 0 |
| LibJS built without JS JIT, 4 CPUs | 92,983 | 21 | 0 | 0 |
| Static LibJS, 2 CPUs | 92,983 | 21 | 0 | 0 |
| Static LibJS without JS JIT, 4 CPUs | 92,983 | 21 | 0 | 0 |

All five donor runs had identical nonpassing IDs, including mode.
Every control pass survived. All 64,634 new passes came from cases
the control reported unsupported. Nothing was skipped. These counts
use the [pinned suite](https://github.com/laputa-systems/vanadium/blob/38344ee7a4f9f9d0e0f560370034852b2a95d6ea/conformance/suite.tsv)
of 48,427 files. They say nothing about excluded features or web tests.

* Seven DataView files each fail in sloppy and strict mode. For detached
  and out-of-bounds views, test262 `7ab7fafa` expects the length and
  offset getters to throw. LibJS returns zero as specified in the
  [current draft](https://tc39.es/ecma262/multipage/structured-data.html#sec-get-dataview.prototype.bytelength).
  Keep the 14 failures in this comparison.
* One dynamic import file in two modes and five static modules fail
  with text import attributes. The shell uses LibJS's module loader.
  Browser loading through the host remains a separate check.

Replaying the 13 distinct files with Ladybird's own `test262-runner`
gave 13 failures. It reports one outcome per file. It does not establish
our mode counts or distinguish all the same negative phases.

## What the adapter does

Vanadium's unmodified `climb` chooses the tests, modes, helpers,
negative expectations, async completion and deadline. [main.rs](main.rs)
implements the [shell arguments](https://github.com/laputa-systems/vanadium/blob/38344ee7a4f9f9d0e0f560370034852b2a95d6ea/docs/shell.md)
used by this suite. It runs one fresh LibJS VM and test realm per
case. It uses upstream scripts, modules, promise jobs, GC roots and
the test262 global. It reports uncaught exceptions by phase and
constructor. It has no test-specific exceptions, GC stress mode,
heap limit switch or application sandbox. Use only trusted pinned inputs.

The shell also exposes d8's
[`printErr`](https://github.com/v8/v8/blob/c9b3cfcab30ace06c21f9b48a0f0a34805e81e9d/src/d8/d8.cc#L3679-L3725)
for the [V8 scripts](https://github.com/laputa-systems/vanadium/blob/482fb08/docs/shell.md#v8-scripts).
It writes arguments to standard error in order, with a space between
them and a final newline. A symbol contributes its description. A
conversion exception reaches the caller after the line ends. The
[shell checks](check.sh) compare the exact bytes, including a blank
line and a partial line. This host function stays out of page globals.
Pass `mjsunit/print.js` to `climb mjsunit` to check the two output
functions with V8's own assertion helper.

The adapter links the Rust libraries compiled for LibWeb directly.
It needs none of the LibJSStandalone C++ wrapper objects. The direct
shared libraries are Lagom GC, Unicode and AK, libgcc_s and musl.
These include native C++ code and bring in further dependencies.
JIT support is compiled in and disabled at runtime. This establishes
a path to reuse the runtime and collector together. Static linkage,
a Rust-only build and confinement remain open.

The test realm setup follows Ladybird's [test262 runner](https://github.com/LadybirdBrowser/ladybird/blob/1f8ec02e2e85d75e49e53f60400306f667f28ce9/Libraries/LibJS/Rust/src/utilities/test262_runner.rs)
and [global object](https://github.com/LadybirdBrowser/ladybird/blob/1f8ec02e2e85d75e49e53f60400306f667f28ce9/Libraries/LibJS/Rust/src/contrib/test262/global_object.rs).
Copyright (c) 2026-present, the Ladybird developers.
See [BSD-2-Clause](LICENSE.ladybird). No binaries are checked in.

## Reproduce on Threadripper

Start with the [test-web build](../wpt/README.md#local-browser-contracts).
Keep the original checkout and absolute paths. From Manganese, set
`LADYBIRD_ROOT` to that checkout. Use a clean Vanadium worktree at
`38344ee7a4f9f9d0e0f560370034852b2a95d6ea` with its `make sources`
pins available and set `VANADIUM` to its absolute path.

```sh
export TMPDIR="$PWD/.work/tmp"
export LIBJS_JIT=off LIBWASM_JIT=off
agent-admit --memory-max 5G --wait 30m -- cpu-slot run --cpus 3 -- \
    sh oracle/harness/wpt/linux/ladybird.sh --javascript
agent-admit --memory-max 2G --wait 30m -- cpu-slot run --cpus 2 -- \
    sh oracle/harness/engine-js/build.sh
agent-admit --memory-max 1G --wait 30m -- cpu-slot run --cpus 1 -- \
    unshare -Urnp --mount-proc --kill-child prlimit --core=0:0 -- \
    sh oracle/harness/engine-js/check.sh
export DONOR="$TMPDIR/engine-js"
(
    cd "$VANADIUM" || exit 1
    export TMPDIR="$PWD/.work/tmp" CARGO_TARGET_DIR=target
    mkdir -p "$TMPDIR"
    agent-admit --memory-max 3G --wait 30m -- cpu-slot run --cpus 3 -- \
        cargo build --locked --offline -j 3 -p climb -p vsh || exit 1
    grade() {
        agent-admit --memory-max 2G --wait 30m -- cpu-slot run --cpus "$1" -- \
            unshare -Urnp --mount-proc --kill-child prlimit --core=0:0 -- sh -ec '
                exec target/debug/climb run --engine "$1" --jobs "$CPU_SLOT_COUNT" --failures 93004
            ' grade "$2" > "$TMPDIR/$3.log"
    }
    grade 6 target/debug/vsh control && grade 6 "$DONOR" donor && grade 4 "$DONOR" repeat
)
out="$VANADIUM/.work/tmp"
agent-admit --memory-max 256M --wait 30m -- cpu-slot run --cpus 1 -- \
    sh oracle/harness/engine-js/compare.sh "$out/control.log" "$out/donor.log" "$out/repeat.log"
```

For the third result, use the [source reduction](../engine-closure/README.md#source-reduction)
in a separate checkout in place of the Ladybird build above. Run
`build.sh` and `check.sh`, then grade its shell as the repeat. The
bridge uses the exact LibJS and AK inputs of `test-web` from Ninja.
Cached archives for other feature sets can coexist in the same directory.

[compare.sh](compare.sh) checks the pin-specific counts, rejects
duplicate and missing nonpasses, compares both lists and checks for
lost control passes. It prints the remaining IDs. For the independent
file check, supply the corresponding absolute test file paths, one
per line without mode suffixes, to `Build/release/bin/test262-runner`
with `--disable-core-dump --timeout 10 --harness-location` followed by
the pinned test262 harness directory. Keep both JITs off, the same
namespaces and the Threadripper admission and CPU wrappers.

## Static interpreter

Two experimental x86-64 musl PIEs passed the same shell controls and
the same Test262 cases as the dynamic interpreter. The 21 failure
lines matched byte for byte, including the phase and mode. The
comparison used the same grader binary for the control and both
static shells. No browser, DOM bindings or Wasm execution was graded.

| Build | File bytes before stripping | LibJS runtime text | JS JIT text |
|---|---:|---:|---:|
| JIT linked and disabled | 53,821,136 | 5,512,020 | 1,617,317 |
| JS JIT excluded | 50,386,360 | 4,918,450 | 0 |

The [build](build.sh) takes the exact Rust inputs of `test-web`
from Ninja. Both links use the system allocator build's native objects
and collector. The second takes the Rust inputs from the separate
[no-JIT build](../engine-closure/README.md#source-reduction) at the
same pin. Only the two translation units that use optional cpptrace
are recompiled from the recorded Clang commands. Dropping stack
symbolization removes cpptrace, libdwarf, zlib and Zstandard from
the native link. The shell still reports JavaScript exceptions.
LLD selects objects on demand with `--start-lib` and emits
`link.map` next to each shell. Neither executable needs an ELF loader
or shared library. Both have non-executable stacks. The same ELF
check rejected the dynamic page worker.

### What the linker kept

The 87 Ladybird C++ objects contributing machine code accounted for
962,363 bytes in both builds. Count unique `.cpp.o` inputs to nonempty
`.text` and `.text.*` sections in the map. Sum the hexadecimal size
column for those sections, excluding alignment padding. Attribute the
two rebuilt objects to AK (`Assertions`) and LibGC (`Heap`). The
LibJS columns above use the same section rule on `liblibjs_rust` and
`liblibjs_jit` Rust archives. The count of objects alone would hide
the largest dependency.

| C++ inputs | Objects | Text bytes |
|---|---:|---:|
| AK | 35 | 391,092 |
| LibCore | 17 | 87,689 |
| LibGC | 10 | 146,259 |
| LibUnicode | 25 | 337,323 |

The ICU data object alone contributes 27,687,488 read-only bytes,
over half of the smaller file. Keep the full data for comparison.
A smaller replacement needs checks of the actual locales, case
mapping, normalization, time zones and calendars used by the engine.
The static page still has to account for generated web bindings,
painting and fonts.

Three direct ports come from the donor's pinned vcpkg baseline and
overrides. The manifests and installed `share/<port>/copyright`
files identify ICU 78.3 (Unicode License v3 with additional data
notices), simdutf 9.5.0 (Apache-2.0 or MIT with additional BSD
terms) and zmij 1.2 (MIT notice). The maps also include the C++ standard library,
musl, compiler builtins, unwind support and the Rust runtime and
crates. Keep those inventories and Ladybird's notices with the
experiment. No binary redistribution or new product dependency
is approved. The [shipping rule](../../../docs/roadmap.md#shipping-form)
requires replacements for C++ and the other native dependencies
outside its explicit exceptions.

### Reproduce the static comparison

Keep the same `VANADIUM`, `TMPDIR`, JIT settings and grader as above.
Set `LADYBIRD_ROOT` to the [system allocator checkout](../engine-page/README.md#separate-charge-limit-experiment)
and `REDUCED` to the separate no-JIT checkout. Preserve the build
paths of both. Run from Manganese after completing those builds.

```sh
(
    set -eu
    build_shell() {
        agent-admit --memory-max 2G --wait 30m -- cpu-slot run --cpus 2 -- \
            sh oracle/harness/engine-js/build.sh "$@"
    }
    build_shell --static
    build_shell --static-no-js-jit "$REDUCED"
    for name in js no-js-jit; do
        dir="$TMPDIR/engine-static/$name"
        TMPDIR="$dir" agent-admit --memory-max 1G --wait 30m -- cpu-slot run --cpus 1 -- \
            unshare -Urnp --mount-proc --kill-child prlimit --core=0:0 -- \
            sh oracle/harness/engine-js/check.sh
    done
)
```

In the grader subshell above, set `static="$TMPDIR/engine-static"`
before changing directories. After grading the control, run
`grade 2 "$static/js/engine-js" static` and
`grade 4 "$static/no-js-jit/engine-js" reduced`. Pass the control,
`static.log` and `reduced.log` to [compare.sh](compare.sh).
Compare the lines beginning with `test262/` in both static logs
and the dynamic donor log using `cmp` for the exact diagnostics.

## Crabc on x86-64

The interpreter linked from the static page inputs passed the same
93,004 admitted test262 cases with both C libraries. At Manganese
`8128f8d1` with the
[Vanadium facade](https://github.com/laputa-systems/vanadium/tree/0899bf4a/tools/libweb-probe)
and both JITs excluded, the musl shell was 50,357,936 bytes and
the Crabc shell was 50,824,888 bytes. This measures the change of
link, including LLD versus mold. It does not test the browser,
the sandbox or the performance of either C library.

Use the [static page setup](../engine-page/README.md#static-browser).
Set `XSH_SOURCE` to an absolute path to an XSH checkout with
[the pinned linker](https://github.com/laputa-systems/xsh/blob/9fd9ac281543b19bac8185f9e06364c143705d50/dev/crabc-linker.sh).
On Threadripper, start with an empty destination for the download.

```sh
export TMPDIR="$PWD/.work/tmp" PROBE="$VANADIUM/tools/libweb-probe"
export LADYBIRD_ROOT XSH_SOURCE
pin=d783a6435c41f0878d7556039c93f2fdb12867ba
file=crabc-static-x86_64-unknown-linux-musl.tar.xz
export CRABC_STATIC="$TMPDIR/$file"
gh release download "release-$pin" -R joshuarli/crabc -p "$file" -D "$TMPDIR"
agent-admit --memory-max 8G --wait 2h -- cpu-slot run --cpus 3 -- \
    sh oracle/harness/engine-page/replay.sh --static-crabc
```

The [link step](../engine-page/crabc_linux.sh) verifies both inputs and
reuses the interpreter's Rust flags and native objects. It puts
the C++ object group in a thin archive for lazy extraction. Crabc
supplies builtins ahead of Rust static libraries that can also
supply them. Keep duplicate symbols fatal. Check both ELF files,
the Crabc link trace and the same shell controls.

For grading, set `page=$TMPDIR/engine-static/page` and export
`MANGANESE_PAGE_TABLES=1 LIBGC_MARKER_THREADS=1 LIBGC_PRIMITIVE_STORAGE_CAGE_GIB=16`.
With the [grader above](#reproduce-on-threadripper), keep the control
and use `grade 2 "$page/engine-js" musl` and
`grade 2 "$page/engine-js-crabc" crabc` inside its Vanadium subshell.
Run [compare.sh](compare.sh) with `--complete`, passing the control,
musl and Crabc reports in that order. Keep standard error separate
from the grader's output. Only use the Crabc file after a successful
`--static-crabc` replay. Ordinary static builds use musl throughout.

## Text modules

The [static page build at 07588e6f](https://github.com/laputa-systems/manganese/tree/07588e6f/oracle/harness/engine-page)
introduced text modules. The [current VM patch](text-imports.patch)
decodes the requested type once at the loader boundary. The same
enum drives extension lookup, cache identity and module creation.
The shell's file loader constructs a synthetic text module from
the source. Its cache distinguishes the requested type as well as
the resolved filename. An entry script may import its own source as
text. A repeated import of the same type returns the same namespace.
The browser supplies its own loading hooks. This gives pages no
access to the shell's file loader.

[Controls](check.sh) load one path as JavaScript and text, another
as JSON and text, and a throwing script only as text. They also check
invalid JSON, unknown types and an explicit empty type after a
successful import. Only an absent type selects JavaScript. The
original loader failed
the mixed import. The new loader passed these controls and all seven
previously failing text imports. Two runs passed 92,990 of 93,004.
The remaining 14 failures matched the previous DataView IDs and
modes. Every control pass survived.

To reproduce the intermediate 14-failure result use the build at
`07588e6f`. Follow the static browser instructions to check its shell.
In the [grader subshell](#reproduce-on-threadripper) use the
[page environment](../engine-page/README.md#collector-and-page-lifetime)
and run `grade 2 "$DONOR" text` then `grade 4 "$DONOR" repeat-text`.
Use the original static `reduced.log` as the baseline.

```sh
out="$VANADIUM/.work/tmp"
agent-admit --memory-max 256M --wait 30m -- cpu-slot run --cpus 1 -- \
    sh oracle/harness/engine-js/compare.sh --text-modules \
    "$out/control.log" "$out/reduced.log" "$out/text.log" "$out/repeat-text.log"
```

## DataView bounds

The [static browser](../engine-page/README.md#static-browser)
and its shell now share the [getter implementation](view-extents.patch)
for this target. [ECMAScript 2026 §§25.3.4.2 and 25.3.4.3](https://262.ecma-international.org/17.0/index.html#sec-get-dataview.prototype.bytelength)
and [the pinned V8 builtins](https://github.com/v8/v8/blob/c9b3cfcab30ace06c21f9b48a0f0a34805e81e9d/src/builtins/data-view.tq#L97-L140)
throw a TypeError for both getters when the view is out of bounds.
The [later draft](https://tc39.es/ecma262/multipage/structured-data.html#sec-get-dataview.prototype.bytelength)
returns zero. Keep the original donor control on that behavior.
Revisit this choice when updating the product and suite pins.

The native lookup helper declines an invalid view. The ordinary
getter turns that result into the same exception used by DataView
accesses. No empty sentinel reaches JavaScript. Both JITs remain
absent. The shell and the browser's `runtime` journey run the
[same source](view-extents.js) against fixed and tracking views.
It checks a valid zero-length view at a nonzero offset, shrink,
regrowth, transfer, buffer identity and typed array behavior. The
previous shell and page both failed this check.

At `97e92db3` two shell runs passed all 93,004 admitted cases with the pinned
grader, without changing any case, helper, mode or expectation.
This result excludes mjsunit, the rest of test262 and web tests.
It does not update Vanadium's protected control ledger.

Follow the [page-linked shell instructions](../engine-page/README.md#collector-and-page-lifetime)
in the grader subshell. Use `grade 4 "$DONOR" views-a` and
`grade 4 "$DONOR" views-b`, then compare both complete reports.

```sh
out="$VANADIUM/.work/tmp"
agent-admit --memory-max 384M --wait 30m -- cpu-slot run --cpus 1 -- \
    sh oracle/harness/engine-js/compare.sh --complete \
    "$out/control.log" "$out/views-a.log" "$out/views-b.log"
```

## Compare every admitted Test262 ID

Use Vanadium [`f93d5d1b`](https://github.com/laputa-systems/vanadium/commit/f93d5d1bd4f2ff2018391b1b3ceb4d4ef8eaace5)
for `climb run --passes`. In the page-linked shell environment run
the control interpreter and each candidate through the same grader.
Keep the original ten-second deadline and save each complete report
without filtering diagnostics.

```sh
agent-admit --memory-max 2G --wait 45m -- cpu-slot run --cpus 2 -- \
    unshare -Urnp --mount-proc --kill-child prlimit --core=0:0 -- \
    target/debug/climb run --passes --engine "$SHELL_UNDER_TEST" \
    --jobs 2 --failures 93004 >"$REPORT" 2>&1
```

From Manganese, run the following with checkout `TMPDIR` set.

```sh
agent-admit --memory-max 512M --wait 10m -- cpu-slot run --cpus 1 -- \
    sh oracle/harness/engine-js/check.sh --passes "$CONTROL" "$MUSL" "$CRABC"
```

The expected SHA-256 covers every line, including the final summary.
A timeout followed by a successful retry still changes the report.
Reconstruct the expected bytes independently from Vanadium's
`.work/cache/cases-*.txt` for this suite. Check the header against
`conformance/suite.tsv`. The Git blob ID of the remaining list after
the blank line must match the suite digest. Expand the comma-separated
modes of each path, including raw mode, and require 93,004 distinct IDs.

```sh
set -eu
export LC_ALL=C
head -10 "$CACHE" >"$TMPDIR/summary.tsv"
cmp conformance/suite.tsv "$TMPDIR/summary.tsv"
tail -n +12 "$CACHE" >"$TMPDIR/suite.tsv"
digest=$(git hash-object --no-filters "$TMPDIR/suite.tsv")
test "$digest" = 533c9ab6d560baa65dc67b5ec4f9072306fd5a6c
jaq --from tsv -r '.[0] as $path | .[1] | split(",")[] | $path + "#" + . + ": pass"' \
    "$TMPDIR/suite.tsv" >"$TMPDIR/modes"
sort -u "$TMPDIR/modes" >"$TMPDIR/expected"
for list in "$TMPDIR/modes" "$TMPDIR/expected"; do
    count=$(wc -l <"$list")
    test "$count" -eq 93004
done
printf '93004 cases: 93004 pass\n' >>"$TMPDIR/expected"
sha256sum "$TMPDIR/expected"
```

## Sparse arrays and JSON length

The [large-array diagnostic](large-arrays.js) runs under the existing
ten-second shell deadline in `check.sh --static-page`. Run
`journey.py --case runtime` with the same page build and check for
`large arrays checked`. For the independent V8 cases use
[the pinned grader](https://github.com/laputa-systems/vanadium/blob/1a8b35f9/docs/shell.md#v8-scripts)
with `climb mjsunit mjsunit/array-concat.js mjsunit/array-join.js mjsunit/es6/proxies-json.js`
and the page-linked shell environment above. Keep these outcomes separate
from the language corpus.

The [interpreter overlay](large-arrays.patch) skips absent indices during
concatenation only for a fresh output array and a source chain where neither
lookup nor copying can run script. It collects at most 16,384 keys, including
inherited indices. Reading each distinct key through the receiver preserves
shadowing. Getters, proxy prototypes and custom result objects take the
ordinary path. An empty separator can join an array of holes immediately
after separator conversion if the prototype chain still has no indexed values.

A JSON array of length *n* needs at least *2n + 1* code units. If that
minimum exceeds the LibJS string limit, serialization throws `RangeError`
before reading any index. This implementation limit is observable with a
proxy. The probe checks both the ordinary access order and the early error
against Hydrogen.

## Multi-argument Math.hypot

The [page overlay](hypot.patch) keeps the two-argument implementation.
For longer inputs it divides by the largest magnitude before squaring
and uses compensated summation. This avoids rounding the running length
after every term. The existing conversion, infinity and NaN checks still
run before this calculation.

Run [the diagnostic](hypot.js) with `check.sh --static-page` and in the
`runtime` journey. The 32 small squares contribute exactly 2⁻⁴⁹ to
the squared norm. Its square root rounds to four steps above 1 in
either input order. The same check exercises subnormal and large inputs.
Run `climb mjsunit mjsunit/es6/math-hypot.js` in the page-linked shell
environment above for the independent fractal test.
