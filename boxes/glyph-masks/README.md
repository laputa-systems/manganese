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

The candidate uses the pinned Laputa tiny-skia A8 mask API through `raster-2d`
and implements Skia's two axis-aligned rectangle coverage paths. General BW
and A8 masks still diverge. The primary A8 difference is in the scan converter:
the pinned tiny-skia revision supersamples, while Chromium's Skia uses the
analytic edge walker in `SkScan_AAAPath.cpp`. The exact tests retain curved
TrueType outlines, a variable font and a collection. LCD masks, color and bitmap
glyphs, FreeType, non-identity transforms and consumer integration are open.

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

The coverage divergence can be replayed independently of the browser:

```sh
flock /tmp/stuff-build-slot-3.lock make box-fuzz BOX=glyph-masks SEED=1797105704930636844 CASES=14
```

The divergent request is a grayscale mask for glyph 11 from face 1 of the
fixture collection at 103.375 ppem with offsets of 1/4 and 3/4 pixels. The
oracle and candidate agree on its origin and dimensions. The source returns
64 for the first interior pixel on the first row, and the candidate returns
63. The scan converter must also account for the larger differences along the
glyph's slanted edges in the same mask.
