# LibJS against Vanadium's JavaScript corpus

At [Ladybird 1f8ec02](../wpt/ladybird.rev), the interpreter passed
92,983 of the 93,004 admitted cases. Keep this result separate from
the browser and Vanadium's protected pass ledger.

| Shell | Pass | Fail | Unsupported | Crash or timeout |
|---|---:|---:|---:|---:|
| Vanadium 38344ee | 28,349 | 0 | 64,655 | 0 |
| LibJS, 6 CPUs | 92,983 | 21 | 0 | 0 |
| LibJS, 4 CPUs | 92,983 | 21 | 0 | 0 |
| LibJS built without JS JIT, 4 CPUs | 92,983 | 21 | 0 | 0 |

All three donor runs had identical nonpassing IDs, including mode.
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
