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
