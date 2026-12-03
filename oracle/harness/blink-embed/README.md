# Blink document reference

Run this witness against the retained production Chromium output. It uses Blink's
public view, frame, widget and navigation interfaces, disables JavaScript, and
reads the text of a parsed DOM node through a Rust entry point. It does not use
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

On the campaign host, the Rust host opened the pinned ICU data and snapshot
and passed their file descriptors to Chromium. Direct execution and explicit
musl-loader invocation both returned `Blink document` and exited 0.
The resulting ELF SHA-256 was
`a546370921beea0790b7e5a7f6b1bceaf85d57bc5b442454c8d21aeafcc9f995`.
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
