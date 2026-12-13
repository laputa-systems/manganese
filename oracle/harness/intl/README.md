# Headless Intl comparison

This assembly witness compares the Cargo document service with frozen
x86-64 Hydrogen 156.0.8078.79-r2. Both browsers load an HTTP document
before the harness calls `Runtime.evaluate` on the page target. The
launcher uses the same-ELF Blink renderer and its retained V8 and ICU.
The comparison covers JS Intl in the main world. It does not qualify
Rust-side text consumers, headed mode or the rest of the persona.

The source oracle's `src/third_party/icu/source/common/unicode/uvernum.h`
defines ICU 78.2. Its `source/data/misc/supplementalData.txt` records
CLDR 48. The production GN output, embedded renderer input and frozen
archive use the same `icudtl.dat` with SHA-256
`e1ed8f674bb8449731b79cae956042da59f9ecbd37c8d3f86586a22b4836e5b2`.

Each browser must reproduce the [nine-locale inventory](../../frozen/persona/headless-intl.json)
and [default date options](../../frozen/persona/headless-identity.json)
(en-US, UTC). The second observation includes default formatting and
all six supported-value lists in order. Eleven probe families exercise
negotiation, date and number formatting including parts and ranges,
collation, segmentation, plurals, relative times, lists, display names,
locale metadata and prototype methods. Dates and text inputs are fixed.

The seen and holdout sets use disjoint locales, eight option seeds per
family and locale, for 792 and 1,056 cases respectively. Python's
`Random(0xF1607)` picks a family, locale and nonzero 32-bit seed for
each of 20,000 additional cases. Each page uses xorshift32 to select
options from that seed. The harness compares the complete JS JSON
strings in order, preserving whitespace, Unicode sequences and key
order. Exceptions and incomplete batches fail the run. The printed
SHA-256 values summarize newline-delimited results for each split.
A mismatch identifies the split, family, locale and seed.

## Replay on Threadripper

Follow the [Blink build and launcher recipe](../blink-embed/README.md#document-service-with-a-renderer)
through the Cargo link, using the executable ThinLTO inputs in
`.work/tmp/exe-lto`. From the repository root with a fresh browser directory run

```sh
set -eu
export TMPDIR="$PWD/.work/tmp"
archive=$(scripts/artifact fetch chromium-156.0.8078.79-r2-linux-x86_64-musl.tar.xz)
mkdir -p "$TMPDIR/browser"
tar -xJf "$archive" -C "$TMPDIR/browser"
cmp "$TMPDIR"/browser/*/icudtl.dat "$TMPDIR/exe-lto/icudtl.dat"
docker run --rm --network none --user "$(id -u):$(id -g)" \
  -v "$PWD:/lane:ro" -v "$TMPDIR:/scratch" -w /lane \
  -e HOME=/scratch -e TMPDIR=/scratch --entrypoint sh \
  sha256:6ac9e067d7038d17acc4b5f876e0793ad39a334bb9c1d5666ed2f6b7c17c2c02 -ec '
    browser=/scratch/browser/chromium-156.0.8078.79-r2-linux-x86_64-musl
    export FONTCONFIG_PATH="$browser/fontconfig" FONTCONFIG_FILE="$browser/fontconfig/fonts.conf"
    python3 -B oracle/harness/intl/compare.py --hydrogen "$browser/chrome" \
      --launcher /scratch/target/x86_64-unknown-linux-musl/debug/examples/document_service \
      --scratch /scratch
  '
```

Success prints `21850 renderer observations matched Hydrogen`.
