# Glyph outlines

The Fontations bridge in Chromium 156 is the reference for this scaler. The
harness links its compiled Rust libraries and generated C++ bridge from the
x86-64 source-oracle output. Chromium's Linux web-font typeface factory creates a
Fontations typeface. The system font-data manager can select FreeType when it is
compiled in and chosen by the feature parameter. This box qualifies the web-font
route and direct Fontations calls. System font selection and its FreeType
parity have their own evidence requirement.

`Face::try_new` opens a borrowed SFNT face by collection index.
`Face::from_font` shares a parsed Skrifa `FontRef` with the caller.
`Face::scale` prepares a scaler for a pixel size, design coordinates and
hinting mode. The scaler exposes `outline`, `linear_advance` and `metrics`.
Paths use Skia's y-down coordinates and retain quadratic and cubic segments,
the overlap flag and any advance reported by the hinter. Face metrics use
Skrifa's y-up coordinates. The caller owns font selection, choice of hinting
mode, transforms and mask generation.

The exact byte comparison covers TrueType, variable TrueType and TrueType
collections. It compares paths, overlap flags, linear and adjusted advances,
ascent, descent and leading. CFF/CFF2, color and bitmap glyphs, and device
transforms have no corpus proof. The frozen-browser anchor checks exact
`measureText` widths, Blink's integer font bounds for the tested web fonts,
and exact RGBA canvas readback for Ahem glyphs drawn from the candidate path
and from `fillText`. It exercises the default variation coordinates and
integer pixel sizes. The source lane covers non-default variation coordinates,
fractional sizes and all six declared modes.

On Threadripper, with the prepared source-oracle build and Cargo dependencies:

```sh
export TMPDIR="$PWD/.work/tmp"
make glyph-outlines-harness
make glyph-outlines-record
make box BOX=glyph-outlines
make accept BOX=glyph-outlines
```

The record command reconstructs the pinned requests and stores their bytes and
oracle replies under the configured artifact store. The acceptance target
requires a clean committed tree and writes the receipt beside the box spec.
