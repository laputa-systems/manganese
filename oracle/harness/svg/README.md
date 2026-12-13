# Static SVG image box

On the campaign x86_64 Linux musl host, run from the repository root with
the pinned builder image, source-oracle volume and frozen Hydrogen archive
available. The harness stages the verified font inventory. The source build
uses the Blink core compile flags, Blink embedding bridge and Chromium
production link edge. It embeds the ICU data, V8 snapshot and font assets.
The build adds a resource lookup to a scratch copy of the bridge for the
HTML, quirks and SVG user-agent styles from the pinned resources.pak.
Without the SVG sheet, transforms use the wrong origin. Readback requests
uncached pixels because the embedding has no discardable bitmap allocator.
The harness sends each generated document to Blink's SVGImage and reads
its current PaintImage through Skia. Use this peer only for controlled inputs.

```sh
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR"
make svg-harness
make svg-record
make box BOX=svg
make box BOX=svg LANE=holdout
make accept BOX=svg
```

Acceptance needs a clean commit. The MGB1 payload is a complete UTF-8 SVG
document. The response is zero on rejection or one followed by top-to-bottom,
left-to-right premultiplied sRGB RGBA8 pixels at intrinsic size.

## Rust consumer

Call `svg::render(worker, xml)` with the path to the trusted `svg` executable
and a byte slice. It returns an `io::Result<svg::Image>` with width, height
and premultiplied_rgba. The command runs one disposable worker per image.
This contains allocations for intermediate layers, filter regions and
pattern tiles even when the output is tiny. Linux limits each worker to
256 MiB of address space and two CPU seconds. CPU time excludes scheduling
and I/O delays. Documents are capped at 128 KiB, 4096 XML nodes and 64
element levels. Each output axis is at most 2048 pixels. Local use targets
may not themselves contain use elements. Both image resolvers are disabled.
The worker rejects external hrefs, image elements, DTDs, scripts and foreign
objects. A rejected image produces InvalidData. No live document state or
animation clock survives a request.

The MIT/Apache-2.0 resvg and usvg 0.45.1 pair uses the existing Laputa
tiny-skia 0.11.4 pin. usvg supplies SVG interpretation and kurbo geometry,
resvg supplies software painting and filters. Their default system font,
memory mapping and raster image features are disabled. Text requires a
worker built with `embedded-fonts`. The feature loads font-match's verified
Noto faces and generic family mappings. Shaping and outline painting use
usvg's text engine. The focused text test checks visible ink only.

```sh
export FONT_MATCH_ASSETS="$TMPDIR/font-match/assets"
RUSTC_WRAPPER=kache CARGO_TARGET_DIR="$TMPDIR/target" cargo test --locked --offline \
  --target x86_64-unknown-linux-musl -p svg --features embedded-fonts
```

## Comparison scope

The source corpus and structured differential fuzzing require byte equality
for integer-aligned paths, strokes, transforms, local references, clips,
alpha masks, repeating patterns, group opacity, viewBox fitting, hard-stop
gradients and offsets. The frozen anchor decodes SVG images in Hydrogen and
draws them into a 16 by 16 canvas. It premultiplies getImageData channels
with nearest-integer rounding. The source must match every anchor exactly.
Ten generated images must also match the Rust peer exactly.

Seven additional candidate comparisons enforce maximum absolute differences
per channel over every pixel. Skia and tiny-skia use different edge coverage
algorithms. The measured limits for the circle, ellipse, quadratic path and
rotated rectangle are respectively 40, 38, 32 and 34 out of 255. Gradient
interpolation rounds differently by one for linear and radial ramps.
The software Gaussian blur uses a different kernel approximation, with a
limit of 30 on the blurred square. These are fixture-specific regression
bounds. They do not establish arbitrary SVG fidelity or byte equality for
canvas fingerprints. Text parity, CSS sizing against a containing viewport,
consumer integration and the interactive Blink DOM remain outside this proof.
