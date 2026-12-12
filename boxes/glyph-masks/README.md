# Glyph masks

The box exercises the Fontations path in the frozen Chromium revision's Skia
scaler context. The reference harness links the production Skia objects in the
pinned builder output and asks the scaler for the native glyph bounds and image.
It covers monochrome and grayscale masks with paint preblend disabled. The
frozen-browser anchor draws web fonts with Canvas geometric precision and
compares complete alpha images after applying the Linux Skia preblend for black
text. It fixes Distortable's weight at its design default.

`glyph_masks::rasterize(&Scaler, GlyphId, MaskFormat, SubpixelOffset)` consumes
a scaler from `glyph_outlines::Face::scale`. Configure the scaler with the
resolved Skia hinting for the mask being requested. The result exposes signed
device bounds relative to the integer glyph origin, the mask format, row bytes
and tightly packed pixels. A valid blank glyph returns an empty mask. The
caller supplies the quarter-pixel phase within the origin pixel.

The pinned Laputa tiny-skia fork provides the analytic A8 scan converter
through `raster-2d`. It subdivides TrueType quadratics into fixed-point
edges, walks nonzero winding spans and accumulates partial-row coverage.
Convex contours and small rectangles follow Skia's separate rounding paths.
Monochrome uses the aliased scanner and packs each row most significant bit
first. Cubic outlines retain supersampling and are outside the qualified
range. LCD masks, color and bitmap glyphs, FreeType, non-identity transforms
and consumer integration remain open.

On Threadripper, with the prepared source-oracle output and Cargo dependencies:

```sh
export TMPDIR="$PWD/.work/tmp"
flock /tmp/stuff-build-slot-3.lock make glyph-masks-harness
make glyph-masks-record
flock /tmp/stuff-build-slot-3.lock make box BOX=glyph-masks
flock /tmp/stuff-build-slot-3.lock make box BOX=glyph-masks LANE=holdout
make glyph-masks-anchor
flock /tmp/stuff-build-slot-3.lock make accept BOX=glyph-masks
```

Recording rebuilds the pinned inputs and oracle replies in the artifact store.
The acceptance command requires a clean committed tree and records a receipt
after the exact corpus, differential fuzz and frozen-browser checks pass.

To replay the slanted collection glyph that distinguishes the analytic
scanner from supersampling, run the first 14 requests from this seed.

```sh
flock /tmp/stuff-build-slot-3.lock make box-fuzz BOX=glyph-masks SEED=1797105704930636844 CASES=14
```
