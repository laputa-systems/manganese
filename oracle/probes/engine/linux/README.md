# Pinned V8 monolith build probe

`v8-monolith.sh` prepares the actual `//v8:v8_monolith` GN target from the
prepared Chromium 156.0.8078.79 source volume. Its `--plan` mode generates GN
and verifies the Ninja dry-run edge count without compiling. `--build DIR`
adds a one-worker Ninja build and writes `v8_monolith.a` and
`v8_monolith.json` to a new output directory. Both modes require the pinned
builder image and source volume named in the script.

The runner checks the immutable builder image ID, checked-in `inputs.lock`
digest, source-volume fetch and Gate C records, and rehashes the pinned 1.98 GB
Chromium source package and PGO profile. It records those pins, the source and
production GN-args hashes, and the effective target args hash in its JSON
report. The source volume is mounted read-only; the private source view is
symlinked under an 8 GiB executable `/tmp` tmpfs, with GN output in the sibling
`/tmp/work/out` directory. This matches the pinned builder's source/output
geometry and keeps generated paths outside Chromium's source rustfmt config
root. The PGO profile is copied
into that view because Chromium's profile helper updates its timestamp. GN
output, generated sources, compiler intermediates and logs stay in tmpfs. The
Docker container has no network, compiler-cache mount, or shared output mount.
Its memory/swap limit is 10 GiB, CPU limit is 2, PID limit is 512; Ninja uses
one worker. The completed archive and report are published together by one
directory rename, and an existing output directory is refused.

Run `--help` for flags, output shape, and exit meanings. Example:

```sh
oracle/probes/engine/linux/v8-monolith.sh --plan
oracle/probes/engine/linux/v8-monolith.sh --build /dev/shm/manganese-v8
oracle/probes/engine/linux/v8-monolith.sh --bindgen-commands /dev/shm/v8-bindgen-commands
oracle/probes/engine/linux/v8-monolith.sh --bindgen-repro /dev/shm/v8-bindgen-repro
```

The bindgen modes inspect and reproduce the generated
`alloc_error_handler_impl_ffi` file target. Its command-only dry run was four
Ninja actions even though that action happened at edge 449 of the V8 target's
3,477-step full build. The repro mode overlays a private copy of Chromium's
`run_bindgen.py` solely to save the generated Rust input immediately before
and after rustfmt; it keeps the pinned source volume unchanged. A reproduced compiler
panic returns exit 1 and atomically publishes `report.json`, the Ninja command
and dry-run, header, generated bindings, GN args, full log, and any rustc ICE
file. Read `report.json` to distinguish the expected failure from a runner
error.

The record identifies the source capture-series digest, Chromium package
SHA-512, immutable builder image ID, PGO digest, source and GN-args hashes,
target, and dry-run line count. A build record adds the archive byte count and
SHA-256. This is source and build provenance for one archive. It does not
establish independent reproducibility, PGO qualification, full engine input
closure, renderer embedding, or appliance parity.

## Native Rust std collision probe

`localize-native-rust-std.py` reproduces the narrow archive transformation
used to test campaign Rust std against the retained production Chromium
closure. It reads the production graph's native `libstd_std.rlib`, extracts its
single LLVM bitcode CGU, and requires LLVM 23.1.5 tools to
internalize and remove only `rust_eh_personality`. It preserves the other 848
global definitions, repacks the original Rust metadata with the transformed
CGU, and verifies the candidate SHA-256
`fc6264640d4e08ec13b74a8697a56b82f6c30932a7fa88759ede2c5326a9d6dc`.

The pinned input is
`/source/out/chromium-wayland-release/local_rustc_sysroot/lib/rustlib/x86_64-unknown-linux-musl/lib/libstd_std.rlib`
in the `manganese-oracle-work-amd64` source volume. The builder image
`6ac9e067d703` reports LLVM 24.0.0git and lacks `opt` and `llc`. For the
[Cargo renderer witness](../../../harness/blink-embed/README.md), localize
the campaign ELF symbol instead. The historical probe below needs the
original tools under `/opt/chromium-llvm/bin` with that volume mounted read-only and a new writable
output directory mounted at `/artifact`:

```sh
python3 /runner/localize-native-rust-std.py \
  /source/out/chromium-wayland-release/local_rustc_sysroot/lib/rustlib/x86_64-unknown-linux-musl/lib/libstd_std.rlib \
  /artifact/libstd_std.localized.rlib
```

The helper checks the input digest, archive member list and exact CGU name,
then verifies that the result has no `rust_eh_personality` definition while
retaining all other original global definitions. It does not edit the source
volume. A synthetic normal Cargo std plus retained C ABI link passed with this
candidate. The full Rust std plus production Blink/V8 link was not run; this
probe does not establish that link, independent reproducibility, allocator
interoperability, or renderer/appliance acceptance.
