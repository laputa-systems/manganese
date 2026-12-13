# Upstream pin

This directory is the published `ruopus` 0.1.2 crate (MIT) from https://static.crates.io/crates/ruopus/ruopus-0.1.2.crate.

Archive SHA-256: `fcfcd963c83fc1ada2180ccdac7f1568d87fb0f2ad7236b266fdc9fb9122fbfd`.
Upstream revision: `b7aab670bce04eaa10731b152e9834b89a21cde3` (recorded in the archive's `.cargo_vcs_info.json`), https://github.com/jmg049/ruopus.

Source: the revision comes from the archive's own metadata; the vendoring commit is `9526b047` (2026-11-03) and does not name a revision.

Modified, so not pristine:

- `Cargo.toml`: the `python` feature, its `pyo3` and `numpy` dependencies, the `cdylib` crate type, the `opus` dev-dependency and `[profile.release]` are removed; `src/lib.rs` drops `mod python`. The Python bindings, docs, tests and `Cargo.lock` are not vendored.
- `src/celt/mdct.rs`: a mixed-radix FFT replaces the O(n^2) direct DFT used when the `spectrograms` feature is off (`f2a64e73`).

## Manganese snapshot

Copied from [joshuarli/play](https://github.com/joshuarli/play/tree/25c3c8e72c8ce9f2cc2c313c849671f7b81af9c2/vendor/ruopus)
at 25c3c8e72c8ce9f2cc2c313c849671f7b81af9c2, path `vendor/ruopus`.
The standalone workspace uses the std feature without spectrograms.
RFC rule identifiers in packet documentation are plain text for rustdoc.

## Local changes for play

- In decoder.rs parse the TOC before applying the zero or one byte
  concealment threshold per frame. Preserve the signalled duration and frame
  count. The fix and its regression test are carried only here; the
  laputa-systems/ruopus fork that first held them (commit
  ebe090af98378af90cc24d91f9188ef9d7971ff4) was deleted on 2026-12-12.
- In celt/mdct.rs use the one-eighth-bin offset in the rotation table at
  each block size. The linear small-angle correction changed the gain twice
  per inverse transform. The standard inverse now uses the static table below.
- The CELT recovery overlap fix and its regression fixture come from
  [play e9012fe8](https://github.com/joshuarli/play/commit/e9012fe85c38107ad3afbb2f18fe21fca9dc042a).
  Preserve both halves of the concealed overlap when decoding the next packet.

## CELT and hybrid decode

The decoder changes come from [play PR #60](https://github.com/joshuarli/play/pull/60)
at `8e8111365ecb10478e887ae7ee7cd5c8c22f7ace`, stacked on #59.
Each repository keeps its existing forward MDCT.

- CELT decoding follows Chromium 156's float libopus order for spreading,
  pulse normalization, stereo mixing, folded bands and anti-collapse. The
  standard inverse MDCT uses the rotations from `celt/static_modes_float.h`
  and the single-precision butterfly order from `celt/kiss_fft.c` (see
  `LICENSE.opus`). The generic FFT imports `alloc::vec` without `std`.
- Match libopus's postfilter partial sums, de-emphasis, transient noise
  floor and loss recovery slope. Pitch concealment reproduces the x86
  reductions in portable Rust, using fused operations only for the
  explicit AVX2 eight-lag correlation batches.
