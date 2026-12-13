# Upstream pin

This directory is the published `ruopus` 0.1.2 crate (MIT) from https://static.crates.io/crates/ruopus/ruopus-0.1.2.crate.

Archive SHA-256: `fcfcd963c83fc1ada2180ccdac7f1568d87fb0f2ad7236b266fdc9fb9122fbfd`.
Upstream revision: `b7aab670bce04eaa10731b152e9834b89a21cde3` (recorded in the archive's `.cargo_vcs_info.json`), https://github.com/jmg049/ruopus.

Source: the revision comes from the archive's own metadata; the vendoring commit is `9526b047` (2026-11-03) and does not name a revision.

Modified, so not pristine:

- `Cargo.toml`: the `python` feature, its `pyo3` and `numpy` dependencies, the `cdylib` crate type, the `opus` dev-dependency and `[profile.release]` are removed; `src/lib.rs` drops `mod python`. The Python bindings, docs, tests and `Cargo.lock` are not vendored.
- `src/celt/mdct.rs`: a mixed-radix FFT replaces the O(n^2) direct DFT used when the `spectrograms` feature is off (`f2a64e73`).

## Manganese snapshot

Copied from [joshuarli/play](https://github.com/joshuarli/play/tree/86098254bd35aeea1da0a54ce5927cc041a902be/vendor/ruopus)
at 86098254bd35aeea1da0a54ce5927cc041a902be, path `vendor/ruopus`. Every file except this one matches that
revision. The only difference is the empty `[workspace]` table in
`Cargo.toml`, which keeps the vendored crate out of Manganese's workspace. The
standalone workspace uses the std feature without spectrograms.

play carries these decoder changes:

- Short payloads are concealed per frame after the TOC at the signalled
  duration, and the forward MDCT uses exact one-eighth-bin rotations
  ([play #62](https://github.com/joshuarli/play/pull/62)).
- The CELT recovery overlap keeps both halves of the concealed overlap
  ([play #59](https://github.com/joshuarli/play/pull/59)).
- CELT and hybrid decoding follow Chromium 156's float libopus order
  ([play #60](https://github.com/joshuarli/play/pull/60)). The standard
  inverse MDCT uses the rotations from `celt/static_modes_float.h` and the
  single-precision butterfly order from `celt/kiss_fft.c`, so the crate is
  `MIT AND BSD-3-Clause` (see `LICENSE.opus`).
