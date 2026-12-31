# E1 Wasm module boundary

Can a host read and validate a WebAssembly binary with Ladybird's Rust
module crate alone? This experiment uses [the comparison pin](../wpt/ladybird.rev)
and stops before instantiation. It never executes a Wasm instruction.

## Run on Threadripper

From the Manganese checkout root, point `LADYBIRD_ROOT` at the existing
local Git checkout. The command uses the repository's Rust toolchain
and linker settings, kache, and a private offline Cargo workspace.
It reads the pinned Git objects even if there are local build products.

```sh
export TMPDIR="$PWD/.work/tmp"
export LADYBIRD_ROOT="$TMPDIR/ladybird-1f8ec02"
agent-admit --memory-max 1G --wait 10m -- cpu-slot run --cpus 2 -- \
  sh oracle/harness/engine-wasm/run.sh
```

The script reads the upstream BSD-2-Clause LICENSE, workspace
manifest, intact `Libraries/LibWasm/Module` and every `.wasm` under
`Libraries/LibWasm` and `Tests/LibWasm` directly from pinned Git blobs.
The donor is a partial clone. The other 13 binaries under `Tests/LibWeb`
were absent and are outside this run. A temporary workspace supplies the original
workspace lint tables, the unchanged crate and one test target.
Cargo prints its dependency tree before testing both packages. The
scratch tree including binaries is discarded. No donor files ship here.

## Result at 1f8ec02e

With Manganese's nightly-2026-11-09 (rustc 1.102.0-nightly 5b7b37aef),
both upstream unit tests and all six local tests passed. The upstream
tests cover LEB128 and the 1 GiB module size limit. The local run used
the debug test profile with two build slots and serial tests.

| Input | Parse | Validate |
| --- | --- | --- |
| 48 upstream binaries, 194 defined functions | Accepted | Accepted |
| Upstream atomics-misaligned.wasm | Accepted | Invalid |
| Truncated header, wrong version, duplicate section or truncated size | Malformed | Unreached |
| 100 memories | Accepted | Accepted |
| 101 memories | Invalid | Unreached |
| Memory64 alongside bounded shared memory | Accepted | Accepted |
| Unknown function-body opcode | Accepted | Malformed |
| Absent i32 result or shared memory without maximum | Accepted | Invalid |

The 49 binaries include 20 Engine fixtures, 26 LibWasm test binaries
and three Tests/LibWasm fixtures. The negative expectation comes from
`Libraries/LibWasm/Tests/Executor/test-atomics.js`. Execution-only trap
cases such as memory-guard-trap.wasm pass validation as expected.
The tests check the combined API against the individual phases.

## API and ownership

* `libwasm_module::parser::parse(&[u8]) -> Result<Module>` copies the
  binary into owned storage. It checks magic, framing, section order
  and implementation limits, and records byte ranges for deferred code.
* `validator::validate(&mut Module) -> Result<()>` decodes instructions,
  checks types, populates canonical type identities and per-function
  interpreter data, and rewrites some opcodes in the private copy.
  For example, validation changes an i32.const 128 encoded as
  `41 80 01` to the internal fixed-width `e0 80 00`. Offsets stay
  stable. A host needing the original wire bytes must keep them.
* `libwasm_module::compile(&[u8]) -> Result<Module>` runs both phases.
  Its result contains no generated machine code. Use the typed
  `Error::Malformed` and `Error::Invalid` variants for classification.
  Either phase can produce either class.

The crate has no Cargo dependencies, build script, feature switches or
host callbacks. Proposal coverage follows the pinned decoder, opcode
tables, validator and limits. This API has no caller-supplied feature
policy. A host that intends to admit a smaller language needs a separate
decision on feature enforcement. A successful validation does not prove
that the host can implement a module's imports or runtime semantics.

## Beyond the experiment

The pin's `Libraries/LibWasm/Engine/src/lib.rs` reexports the module
API. Depending on Engine would also bring AK, libc, getrandom,
rustc-demangle and the JIT crate, plus build dependencies including
Flap for the interpreter. The reverse dependency does not exist.
`Libraries/LibWeb/Bindings/Rust/src/web_assembly/mod.rs` handles stable
input bytes, realm and CSP checks, shared module ownership and translation
into JS exceptions. Its bindings depend on Engine with libgc enabled.
None of those layers participate here.

The optional generated WebAssembly spec suite was absent. This run
does not cover that suite, JS parser or executor tests, linking, traps,
Web API policy, production resource budgets or cancellation. Keep the
upstream notices and license if porting this crate.

## Interpreter without the Wasm compiler

The static [page experiment](../engine-page/README.md#static-browser)
uses [the same pin](../wpt/ladybird.rev). The [patch](interpreter.patch)
makes `libwasm_jit` optional in Engine and selects its existing
interpreter fallback on x86-64. It omits the compiled-entry hooks,
native stack image storage and the compiler-specific suspension test.
The donor module parser, validator, interpreter and Flap stay in use.

On Threadripper set `LADYBIRD_ROOT` to the system allocator build as
for the static page. From the Manganese checkout run

```sh
export TMPDIR="$PWD/.work/tmp"
agent-admit --memory-max 3G --wait 30m -- cpu-slot run --cpus 3 -- \
    sh oracle/harness/engine-wasm/interpreter.sh
```

The test extracts just the needed sources into scratch, uses the
donor cache offline and requires every package version, source and
checksum to occur in the pinned lock. It rejects a dependency tree
containing the Wasm compiler or its assembler. With `LIBWASM_JIT=forced`
both debug and release passed 61 library, 18 execution, one fixture,
nine side table and two validation tests on 2026-12-27. The fixture
test counts once. These are upstream Engine tests in isolation.
The static page separately checks Cargo artifacts, retained text
and execution in the confined browser.

The interpreter script appends [one local test](recovery.rs) to the
scratch copy of the upstream execution suite to reuse its fixture
loader and call helper. In one store, trap on unreachable code, an
out-of-bounds access and stack exhaustion. Reject a truncated module,
then instantiate a different module and read back a value from its
second memory. Pass that value to the first instance and check the sum.
This tests recovery without changing memory limits or enabling the JIT.
Browser bindings and document replacement need separate page checks.
