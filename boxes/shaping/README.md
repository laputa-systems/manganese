# Shaping

The crate shapes an already segmented run in one SFNT face. Use
`FontFace::try_new(bytes, index)` to open a standalone TrueType or CFF face or a
face in a TTC. `units_per_em()`, `font()` and `axes()` expose face data through
Fontations. `instance(variations)` reuses the face's shaping data at a
user-space variation location. Pass a `TextRun` to `FontInstance::shape` to get
ordered glyph IDs, UTF-8 byte clusters, x and y advances and offsets, and
unsafe-to-break flags. Positions are in design units with positive y up.
`FontInstance::glyph_metrics` exposes Skrifa's unscaled metrics at the same
variation location. `FontFace::bitmap_strikes` exposes the embedded strikes and
their metrics. A missing code point produces glyph zero.

The face constructor validates the core font tables needed for shaping. The
shaper reads optional layout tables as it uses them. Font sanitization,
fallback, segmentation, bidi reordering across runs, and Blink and raster
integration belong to downstream consumers. Chromium's existing 20-page
HarfBuzz/HarfRust pixel baseline remains separate from this run-level box.

## Reproduce on Threadripper

After [host setup](../../docs/development.md), prepare the Chromium 156 x86-64
source volume with `flock /tmp/stuff-build-slot-1.lock sh oracle/source-oracle image ensure-source build`
if the built volume is absent. The harness links the same HarfRust,
read-fonts and Skrifa rlibs and dependency search paths as Chromium's
`harfbuzz_rust` target. It uses its own calls into those libraries and shares
the MGB1 request decoder and reply encoding with the candidate. Skia and HarfBuzz test fonts come from the
same read-only Chromium source volume. The candidate uses the Chromium
HarfRust revision through the Laputa fork and the matching versioned
Fontations crates.

```sh
export TMPDIR="$PWD/.work/tmp"
flock /tmp/stuff-build-slot-1.lock make shaping-harness
make shaping-record
make box BOX=shaping
make box BOX=shaping LANE=holdout
make box BOX=shaping LANE=ratchet
```

On a clean implementation commit, `make accept BOX=shaping` reruns the seen
and holdout corpus, differential fuzzing and a frozen Hydrogen r2 browser
anchor. The anchor requires byte-identical glyph records from the candidate
and live source harness for all 20 cases. The browser loads each exact font
as a webfont. The anchor compares inline text widths to the matching
advances scaled to CSS pixels, using the
embedded strike's advance for the single-strike bitmap emoji face.
The bound is one Blink layout unit (1/64 CSS px), with controls for ligatures,
kerning and variation-dependent advances. The browser anchor covers widths.
Glyph order, clusters, offsets, flags and glyph metrics are compared against
the source harness. The receipt records both proof levels.

## MGB1 records

A request contains the face index (u32), direction (one byte, LTR, RTL, TTB
or BTT as 0 through 3), four script-tag bytes (all zero to infer), locale and
UTF-8 text as length-prefixed fields, a byte feature count followed by
(tag, value, start, end) records, a byte variation count followed by
(tag, IEEE-754 f32 coordinate) records, and length-prefixed font bytes.
Integers are big-endian, field lengths and feature values and bounds are u32,
and feature ranges are half-open byte offsets.

The reply starts with status 0 for success, 1 for malformed requests or
non-finite variation coordinates, 2 for unreadable fonts or face indices, or
3 for a shaping input that exceeds buffer capacity. A success includes u16
units per em and u32 glyph count, followed by ten 32-bit fields per glyph:
glyph ID, cluster, signed x and y advances, signed x and y offsets,
unsafe-to-break (0 or 1), then the f32 advance width, left side bearing and the
first bitmap strike's advance in em as bit patterns. A missing metric is
encoded as all-one bits.
