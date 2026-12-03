# Blink document reference

Run this witness against the retained production Chromium output. It uses Blink's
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
timeout -k 30 2700 docker run --rm --network=none --memory 10g --memory-swap 10g --cpus 2 \
  -v manganese-oracle-work-amd64:/source:ro -v "$PWD:/lane" \
  -v "$HOME/.rustup/toolchains/nightly-2026-11-09-x86_64-unknown-linux-musl:/rust-toolchain:ro" \
  -v /usr/local/lib/manganese/static-unwind:/static-unwind:ro \
  manganese-oracle-builder:156.0.8078.79-amd64-935e477ccc67 \
  python3 -B /lane/oracle/harness/blink-embed/reference.py \
  --gn-output /source/out/chromium-wayland-release --output /lane/.work/tmp/blink-reference-new \
  --rustc /rust-toolchain/bin/rustc --cxx /opt/chromium-llvm/bin/clang++ \
  --readelf /opt/chromium-llvm/bin/llvm-readelf --static-unwind /static-unwind \
  --static-expat /lane/.work/tmp/blink-libexpat.a
```

The script checks the hashes of GN configuration, link and Blink core build
edges, V8 snapshot, ICU data and the supplied Expat archive. It uses the
production Chrome link edge as a lazy object closure. It records the ELF,
link map, extraction reasons and dynamic undefined symbols under the output
directory, including when the runtime fails. The retained ThinLTO cache is
under `.work/tmp/blink-thinlto-cache`.

The host opens the pinned ICU data and V8 snapshot and passes their descriptors
to Chromium. With JavaScript disabled, direct and explicit musl-loader execution
both returned `Blink document`. With JavaScript enabled, both returned
`JS mutation λ`. Rust checked the immediate value and the observer payload;
Blink read the mutated node after the exception and recovery check.
The tested ELF SHA-256 was
`9d600864eac5953e45c0c3698bf8bdeca675d04068dc89b1e0858248d3ecfb92`.
The V8 snapshot SHA-256 was
`29b7cc93dff5d6a695fac6fd97cc4e412dbb225bc338618b1beb7d9b9774e69e`.
The ICU data SHA-256 was
`e1ed8f674bb8449731b79cae956042da59f9ecbd37c8d3f86586a22b4836e5b2`.

This is a process-exit-only exploratory witness. It does not establish safe
shutdown of the global ThreadPool, Mojo, or Blink state, and must not be reused
as a long-lived engine boundary. Chromium documents that ThreadPool shutdown
can leave CONTINUE_ON_SHUTDOWN tasks running.

This is not a release build. Its ELF directly needs `libglib-2.0.so.0` and
musl; the verified static Expat removes the direct Expat dependency. Chromium's
Rust standard library conflicts with the campaign toolchain's standard library,
so the reference uses a no-std Rust entry object and Chromium's runtime. The
approved per-object inventory and offline Cargo integration remain open. The standalone child memory
coordinator still needs a browser-owned memory policy service.

To compare the document-service handoff with Hydrogen, first build the reference
above and capture Hydrogen's two ordinary navigations. Set `HYDROGEN_CHROME` to
the verified Hydrogen executable and `BLINK_OUTPUT` to the reference output.
Run from the repository root:

```sh
export TMPDIR="$PWD/.work/tmp"
python3 -B oracle/harness/blink-embed/hydrogen.py \
  --browser "$HYDROGEN_CHROME" --scratch "$TMPDIR" --output "$TMPDIR/blink-hydrogen.txt"
export MANGANESE_BLINK_HOST="$BLINK_OUTPUT/blink-host"
export MANGANESE_BLINK_ICU="$BLINK_OUTPUT/icudtl.dat"
export MANGANESE_BLINK_SNAPSHOT="$BLINK_OUTPUT/snapshot_blob.bin"
export MANGANESE_BLINK_ORACLE="$TMPDIR/blink-hydrogen.txt"
cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test initial_document completed_navigation_reaches_blink -- --exact --ignored
cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test initial_document consecutive_navigations_reach_one_blink_frame -- --exact --ignored
```

The test triggers navigation through the existing document service, then passes
its completed response URL, content type and bytes to the Rust reference host.
The first navigation redirects. Blink's document URL, base URL, text and element
bounds are compared with the Hydrogen capture. The first test starts a fresh
Blink process for each response. The session test sends both completions to the
same frame, waiting for each result before starting the next navigation. It checks
that both completions name the same frame and have different loader IDs. The
reference accepts UTF-8 HTML bodies shorter than 64 KiB. This harness handoff is
not connected to the ordinary product launcher and does not resolve the Cargo
runtime or GLib closure described above.
