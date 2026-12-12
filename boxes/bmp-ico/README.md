# BMP and ICO/CUR

The `bmp_ico` library accepts a caller-selected format and explicit limits
through `Decoder::new(Format, Limits)`. Call `feed(bytes, Reception::More)` for
successive chunks and `feed(bytes, Reception::Complete)` for the final chunk.
Each result borrows the complete frames and reports the natural size, available
frame count, default CUR hotspot, and decode failure. Frames use top-down,
tightly packed premultiplied BGRA8. `icon_entries()` gives directory dimensions
and per-entry CUR hotspots. `bmp_icc_profile()` returns the embedded profile
bytes from a standalone BMP header. Color conversion belongs to the caller.

The source oracle links the pinned Chromium image decoders and uses a live Blink
decoder per stream. Standalone BMP follows Skia's resumable Rust decoder.
ICO/CUR follows the default legacy Blink path, with DIB and embedded PNG
frames. Manganese vendors the pinned img snapshot for BMP, icon directories
and DIB pixels, and uses the already pinned png 0.18.1 for embedded PNG. The
frozen-browser anchor observes natural size, decode rejection and the first
image's canvas pixels for color-neutral inputs with binary alpha.

On Threadripper with the production source-oracle volume available:

```sh
flock /tmp/stuff-build-slot-2.lock make bmp-ico-harness
make box BOX=bmp-ico
make accept BOX=bmp-ico
```

The 600 distinct corpus and result blobs are published under
`manganese/goldens:2026-12-12-bmp-ico-v1`, OCI manifest
`sha256:7ac65b3ca0b34c6e74f89b4687ccb5f606440c34c8cb6021d4bdc0ae60fcc3d9`.
The `bmp-ico` rows in [goldens.lock](../../goldens.lock) identify the exact
blobs and lengths. The runner reads them from the standard Manganese artifact
store. `make bmp-ico-record` can regenerate these rows from the pinned harness
and its copied fixtures in a checkout that has no `bmp-ico` rows yet.

This evidence covers the box seam. Color-managed pixels, partial-frame pixels,
selection among large equal-rank icon sets, animated PNG payloads and browser
favicon or cursor use remain unqualified.
