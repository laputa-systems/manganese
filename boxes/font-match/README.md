# Font matching

The box implements two Linux font-service operations for the frozen x86-64
Hydrogen configuration. Family selection takes one family at normal width with
a CSS weight and slant. It can report an unavailable family, so callers can
advance through a CSS stack. Single-character fallback takes a Unicode scalar
and a locale. It picks the first covering face in Fontconfig's locale-sensitive
order and reports a coverage gap when the shipped fonts have no glyph.

`font_match::match_family(family, style)` and
`font_match::fallback_for_char(character, locale)` return an optional
`FontFace`. The face provides the collection index, PostScript and family names,
file name, and SHA-256. `font_match::faces()` enumerates the 25 frozen faces.
Enable Cargo's `embedded-fonts` feature to pass `FontFace::bytes()` and
`FontFace::face_index()` directly to a font reader. `FONT_MATCH_ASSETS` points
at the staged frozen extraction at build time. The build verifies every font
digest before linking its original bytes. The API needs no installed font tree
or font configuration at runtime.

The frozen archive supplies 25 Noto TrueType files from Alpine
`font-noto`, `font-noto-common`, `font-noto-math` and `font-noto-symbols`
`2026.11.01-r0`. The fonts are under the SIL Open Font License 1.1. Their
copyright and license metadata remains in the original SFNTs. The package
revisions and archive manifest are the asset authority. Refresh font bytes and
configuration together when the approved frozen archive changes and regenerate
the tables and evidence. Several CJK characters and emoji have no glyph. The
Symbols faces still provide some monochrome symbols, including the family emoji.

The oracle links Chromium's Fontconfig 2.18.3 and its Fontations scanner from
the prepared source-oracle build. Its adapter embeds the frozen XML and fonts
and materializes them only under the runner's private scratch directory. It
executes the Linux Skia family acceptance and Chromium character-fallback
protocol over those assets. The Rust matcher uses the Laputa rust-fontconfig
coverage primitive with a compiled face inventory and family substitutions.
The generated tables contain font properties, coverage, and substitutions
before matching. Rust computes the selected face per request. No native
Fontconfig configuration parser, scanner, or C ABI is needed by the candidate.

The frozen-browser anchor compares platform PostScript names and glyph counts
from `CSS.getPlatformFontsForNode`. It verifies that representative CJK and
emoji coverage gaps produce the same Canvas pixels and width as a known
missing scalar, and that this control differs from a supported Latin glyph.
The box does not cover synthetic styling, widths other than normal, shaping,
multi-character fallback, renderer integration, or delivery of locale and ICU
assets.

On Threadripper with the prepared source-oracle output and Cargo dependencies:

```sh
export TMPDIR="$PWD/.work/tmp"
flock /tmp/stuff-build-slot-1.lock make font-match-harness
flock /tmp/stuff-build-slot-1.lock make font-match-embedded
flock /tmp/stuff-build-slot-1.lock make box BOX=font-match
flock /tmp/stuff-build-slot-1.lock make accept BOX=font-match
```

To regenerate the checked-in metadata and corpus after changing the frozen
inputs, run `python3 -B oracle/harness/font-match/metadata.py` and
`make font-match-record` after preparing the harness.
`make box BOX=font-match LANE=ratchet` updates the seen scoreboard.
Acceptance runs from a committed tree and writes the receipt beside
[the box spec](box.toml).
