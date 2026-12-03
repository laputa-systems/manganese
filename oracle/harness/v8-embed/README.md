# Run the V8 embedding smoke

Run the reference smoke from the repository root:

```sh
oracle/harness/v8-embed/reference.sh
```

The wrapper requires native x86-64 Linux, Docker or ctrs, and the Rust toolchain pinned by
`rust-toolchain.toml`. `scripts/setup-dev` prepares the static unwind input at
`/usr/local/lib/manganese/static-unwind`. The wrapper checks the Rust compiler commit and requires
builder image `sha256:6ac9e067d7038d17acc4b5f876e0793ad39a334bb9c1d5666ed2f6b7c17c2c02`.

The source-oracle work volume `manganese-oracle-work-amd64` must contain the completed pinned
`chromium-wayland-release` production output. `oracle/source-oracle image gate-d build-target:chrome`
prepares the image and builds that output. The reference driver checks the recorded SHA-256 values
for the GN arguments, V8 embedder flags, Chrome link edge and `snapshot_blob.bin` before use. A
recreated image or production output must match those inputs for this exact replay.

The wrapper mounts the work volume, checkout, Rust toolchain and static unwind directory read-only.
It disables networking and uses a 4 GiB executable tmpfs for the link, ThinLTO cache and binary.
The output disappears when the container exits. Successful output ends with:

```text
V8 bridge smoke: value, exception, microtask, recovery and teardown passed
production-object reference passed: /tmp/v8-production-reference/v8-reference-smoke
```

This reference uses production Chromium objects and an external V8 snapshot. It does not qualify the
separately configured monolith or its native dependency closure. `build.py` compiles against a
monolith GN output and can link the smoke when supplied the monolith archive and a verified clang++
link response. Its `--compile-only` mode checks the bridge without claiming a runtime result.
