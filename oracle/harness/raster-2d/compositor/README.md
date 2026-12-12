# Software frame replay

Hydrogen 156.0.8078.79 in appliance headless mode rasterizes page content in
the renderer and sends solid quads and tile resources through CompositorFrame.
The probe observes the renderer's ordinary DisplayItemList playback and the
Viz software renderer after frame aggregation. It records draws before Skia
executes them. It never requests a layer snapshot or serializes a display list.
The files are a projection of those operations, not Mojo message bytes.

The reference run uses the frozen archive. The second run replaces only the
executable with the instrumented production link and requires identical
Page.captureScreenshot PNGs. At the 16×16 device override the screenshot pass
uses a 64×64 backing. The capture takes the last complete such pass, ending
before any browser-window draws. The tests compare its top-left 16×16 pixels
with the independently captured RGB screenshot, including opaque alpha.

## Records

Each line uses space-separated ASCII fields. Rectangles use left, top, right,
bottom edges. Colors are unpremultiplied sRGB floats. Blend 1 replaces and 3
draws source over destination.

- `quad` carries backing width and height, visible rectangle, effective device
  clip, row-major 3×3 matrix, opacity and blend. Draws are in execution order.
- `solid` carries RGBA. Replay supports integer translations and solid opacity.
- `tile` carries source x, y, width, height and hexadecimal RGBA8 sampled from
  the locked software resource. Each page uses at most one distinct full-page
  tile. The capture groups renderer playback by canvas within the navigation
  and requires a unique sequence beginning with the full-page fill for a tile.
  It discards the canvas addresses. Each `rect` carries the local rectangle,
  device clip, RGBA, blend and integer translation. `finish` ends the tile.
  Rust replays the draws and checks every byte against the locked resource
  before using its own pixels. Only opaque, origin-aligned, unscaled tiles
  with unit opacity are supported.
- `end` terminates the pass.

These probes cover the four text-free pages in the parent harness. General
resource association across passes, arbitrary transforms, other paint types,
partial damage and browser UI composition remain outside this capture.

## Reproduce on Threadripper

Use the populated production GN volume, builder image
`6ac9e067d7038d17acc4b5f876e0793ad39a334bb9c1d5666ed2f6b7c17c2c02`
and launch probe `manganese-launch-probe:1` from the source and launch oracles.
Run from the repository root with fresh scratch space. The browser archive
digest is recorded in [provenance](../fixtures/provenance.json).

```sh
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR/browser"
archive=$(scripts/artifact fetch chromium-156.0.8078.79-r2-linux-x86_64-musl.tar.xz)
tar -xJf "$archive" -C "$TMPDIR/browser"
flock /tmp/stuff-build-slot-1.lock docker run --rm --network none \
  -v manganese-oracle-work-amd64:/work:ro \
  -v "$PWD/oracle/harness/raster-2d/compositor:/input:ro" \
  -v "$TMPDIR:/output" -e TMPDIR=/output 6ac9e067d703 python3 -B /input/build.py
oracle/harness/raster-2d/compositor/check
RUSTC_WRAPPER=kache CARGO_TARGET_DIR="$TMPDIR/target" cargo test --offline --locked --target x86_64-unknown-linux-musl -p raster-2d
```

The check compares fresh captures under `.work/tmp/proof` with all eight
checked-in files. The Rust tests need only the checked-in files and Cargo
inputs. Changing the red foreground quad to blue must change exactly the
35 visible pixels inside the clipped overlay. Changing a paint edge without
changing its tile must fail verification.
