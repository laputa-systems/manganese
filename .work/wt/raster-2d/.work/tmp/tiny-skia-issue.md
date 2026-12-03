## Summary

At [linebender/tiny-skia@5d4754777746eef0828be166896eaf482c49f8f2](https://github.com/linebender/tiny-skia/tree/5d4754777746eef0828be166896eaf482c49f8f2), the [`fill_rect` solid SrcOver path](https://github.com/linebender/tiny-skia/blob/5d4754777746eef0828be166896eaf482c49f8f2/src/painter.rs#L185) produces RGBA `[127, 64, 192, 255]` for white, half-red and half-blue fills. Chromium 156's pinned Skia (`aa789d9bd566b9865add4070dc6777b3266c64e9`) produces `[127, 63, 191, 255]` for the same fills; its [N32 solid-color row blitter](https://skia.googlesource.com/skia/+/aa789d9bd566b9865add4070dc6777b3266c64e9/src/opts/SkBlitRow_opts.h) truncates the destination contribution. The same difference occurs at the v0.11.4 consumer pin, `ce3fe9bab0659fb928d6c22c03b74e009a8a2b77`.

The [fork branch](https://github.com/laputa-systems/tiny-skia/commit/1675bdf5863c3276ad280dc51f5c82e769cdb73c) adds an opt-in `fill_rect_n32` path; it intentionally preserves the existing `fill_rect` result. The fixture below selects the existing path for upstream and the new path for the fork.

Environment: x86_64, Linux 7.2.9-2-stable, AMD Ryzen 9 9950X; `rust:1.96.0-alpine3.23` image pinned below.

## Reproduction

In an empty directory, save this as `Dockerfile`:

```dockerfile
FROM rust:1.96.0-alpine3.23@sha256:4ee08e7c49df686ca3fd0f83a9728b8addd6979f3239253a6f12eab191eae8ae
ARG REPO=linebender
ARG REV=5d4754777746eef0828be166896eaf482c49f8f2
ARG EXACT=0
ADD https://codeload.github.com/${REPO}/tiny-skia/tar.gz/${REV} /tmp/tiny-skia.tar.gz
RUN mkdir /src && tar -xzf /tmp/tiny-skia.tar.gz --strip-components=1 -C /src
WORKDIR /src
RUN printf '%s\n' \
 'use tiny_skia::{Color, Paint, Pixmap, Rect, Transform};' \
 '#[test] fn solid_source_over_matches_skia() {' \
 '    let mut dst = Pixmap::new(1, 1).unwrap();' \
 '    for color in [Color::WHITE, Color::from_rgba(1.0, 0.0, 0.0, 0.5).unwrap(), Color::from_rgba(0.0, 0.0, 1.0, 0.5).unwrap()] {' \
 '        #[cfg(not(skia_exact))] { let mut p = Paint::default(); p.set_color(color); dst.fill_rect(Rect::from_xywh(0.0, 0.0, 1.0, 1.0).unwrap(), &p, Transform::identity(), None); }' \
 '        #[cfg(skia_exact)] { dst.fill_rect_n32(tiny_skia::IntRect::from_xywh(0, 0, 1, 1).unwrap(), color, tiny_skia::N32Blend::SourceOver); }' \
 '    }' \
 '    assert_eq!(dst.data(), &[127, 63, 191, 255]);' \
 '}' > tests/compare_skia.rs
RUN if [ "$EXACT" = 1 ]; then export RUSTFLAGS='--cfg skia_exact'; fi; CARGO_BUILD_JOBS=2 cargo test --no-default-features --features std,simd --test compare_skia
```

Run these independently; each build uses an empty context and disables its cache:

```sh
docker build --no-cache --build-arg REPO=linebender --build-arg REV=5d4754777746eef0828be166896eaf482c49f8f2 --build-arg EXACT=0 .
docker build --no-cache --build-arg REPO=linebender --build-arg REV=ce3fe9bab0659fb928d6c22c03b74e009a8a2b77 --build-arg EXACT=0 .
docker build --no-cache --build-arg REPO=laputa-systems --build-arg REV=1675bdf5863c3276ad280dc51f5c82e769cdb73c --build-arg EXACT=1 .
```

Both upstream builds fail with:

```text
left: [127, 64, 192, 255]
right: [127, 63, 191, 255]
test result: FAILED. 0 passed; 1 failed
```

The fork build passes:

```text
test result: ok. 1 passed; 0 failed
```

## Tested

The three no-cache builds above ran in a private cgroup-v2 CTRS instance. On the fork commit, the upstream default and scalar suites each passed 61 library and 150 integration tests, and the `no-std-float` build passed on x86_64 musl. The reference value was also checked against a pinned Chromium `cc::PaintOpBuffer` raster and an independent frozen-browser page snapshot. An upstream issue or pull request is suggested for maintainer decision; no upstream post has been made.
