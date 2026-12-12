# Font subset

`font_subset::subset(data, face_index, glyphs, characters, numbering)` returns
a standalone TrueType SFNT and a glyph map sorted by source ID. A PDF caller
can pass the glyph IDs from a shaped run with `GlyphNumbering::Preserve` and
keep its original CIDs. A font loader can pass Unicode scalars with
`GlyphNumbering::Compact` and use the returned mapping. Composite components
are retained in both modes. A request for glyph zero retains its outline.
Missing Unicode scalars are ignored. A subset with no Unicode mappings may
omit the cmap. Input from the web must go through font sanitization first.

The crate uses Fontations' skera 0.10.0 and its write-fonts 0.56.0 serializer
through Cargo's pinned registry checksums. The native reference is the
in-tree HarfBuzz static archive compiled for the x86-64 source oracle.
The reference build disables layout subsetting. This box covers horizontal,
nominal TrueType glyphs and metrics in static faces, variable faces and
collections. Shaping tables are dropped and shaping must precede glyph
selection when the caller needs ligatures, kerning or complex scripts.
CFF/CFF2, color and bitmap fonts, and PDF embedding policy and integration
remain outside this box.

The source lane compares the actual output glyph map, Unicode map,
horizontal metrics and glyph data, ignoring trailing zero padding and
SFNT container layout. Both subsets and the original font are loaded
in the frozen browser with `FontFace`. At the selected sizes and two
variation coordinates, Canvas advance and face metrics agree with the
original, and the two subsets match on all TextMetrics fields tested and
RGBA pixels. The Ahem and DejaVu compact controls also preserve original
pixels. For some other cases both subsetters change the raster or ink
bounds relative to the original, despite unchanged source glyph bytes for
the inspected retained outlines. The exact browser comparison follows the
HarfBuzz subset. The anchor also checks SFNT checksums and that removed
characters fall back. These checks do not exercise PDF output. The pinned
Chromium build uses the disabled Skia PDF implementation.

Run the following commands on Threadripper with the prepared source oracle
and Cargo dependencies.

```sh
export TMPDIR="$PWD/.work/tmp"
flock /tmp/stuff-build-slot-2.lock make font-subset-harness
make font-subset-record
make box BOX=font-subset
make accept BOX=font-subset
```

The record target reconstructs both corpus lanes from the source fixture
fonts and stores inputs and HarfBuzz replies by digest. The two adapters
speak MGB1 on stdin/stdout. The anchor passes `--sfnt` to request the actual
serialized font for each input. Acceptance requires a committed tree and
writes its receipt next to the box spec.
