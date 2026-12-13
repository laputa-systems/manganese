# Software compositor box

`compositor::SoftwareSurface` retains the opaque software backing between submissions.
A `Frame` contains output-space damage and dependency-ordered `RenderPass` values.
Each pass supplies a layer tree in paint order. Parent links propagate rotation,
scale, translation, clipping and opacity. Scroll moves descendants inside the
stationary ancestor clip. A picture layers opaque rectangle fills into independent
raster tiles using `raster-2d`. A render-pass quad samples a transparent offscreen
backing and can apply a zero-brightness filter. `SoftwareSurface::pixels` exposes
row-major premultiplied RGBA8 before encoding or display transport.

The accepted geometry is integer-aligned and orthogonal. Render-pass sampling
supports translations at native size. The viewport and offscreen backings are
1–256 pixels in each dimension. A pass supports 64 layers and 4,096 picture tiles.
The caller supplies damage covering changed and uncovered pixels. First
submissions draw the entire viewport. An empty damage rectangle preserves all
output pixels. An invalid submission preserves the last successful frame.

The C++ peer uses pinned Chromium cc transform and effect trees, cc
`DisplayItemList` tile playback, Viz aggregated render passes and
`SoftwareRenderer::DrawFrame`. It reads the actual `SoftwareOutputDevice`
backing after each submission. Its picture quads exercise Viz's on-demand
raster path. The frozen-browser anchor uses CDP screenshots of a page with an
integer rotation and scale, scroll clipping, a color filter and opacity. It
requests a composited effect with `will-change` and specifies its opacity as
`calc(128 / 255)` to match the byte-valued layer input. It changes a patch
and then scrolls the clipped content while comparing successive screenshots.
The anchor checks the resulting pixels. The damage rectangles come from the
fixture and do not measure Hydrogen's internal invalidation regions.

## Replay on Threadripper

With the pinned builder image and the prepared
`manganese-oracle-work-amd64` volume, run:

```sh
make compositor-harness
make compositor-record
make box BOX=compositor
make box BOX=compositor LANE=holdout
make check lint
make accept BOX=compositor
```

`compositor-record` imports the independently returned source records into the
content-addressed store. It can recreate missing blobs from the checked-in
generator. Acceptance requires a clean committed tree. The anchor verifies the
frozen Hydrogen archive through the standard launch harness.

## MGB1 payload

Whitespace separates ASCII tokens. Integers are decimal. Each request has this
structure:

```text
viewport_width viewport_height frame_count
  damage_x damage_y damage_width damage_height pass_count
    pass_width pass_height layer_count
      parent tx ty sx sy turns scroll_x scroll_y clip opacity content
```

The frame, pass and layer sections repeat according to their counts. A parent
of zero refers to the pass root. Other parent indices are one-based and name a
preceding layer. Scale is 1–4 per axis. Rotation is 0–3 clockwise quarter turns,
applied after scale and before translation. The corner coordinates and
transformed edges must stay within ±16,384. Clip is either `0` or
`1 x y width height`. Opacity and color channels range from 0 to 255.

Content is one of:

- `empty`
- `solid x y width height red green blue alpha`
- `picture x y width height tile_side r0 g0 b0 255 r1 g1 b1 255`
- `pass index x y none` or `pass index x y black`

The picture wire record creates alternating opaque tile fills and allows the
two implementations to compare tile placement, clipping and replay. The Rust
API also accepts overlapping opaque fills and holes in the display list.
A pass index is zero-based and names a preceding offscreen pass in the same
frame. The final pass must match the viewport. The response begins with 0 on
rejection. On success it begins with 1 and includes one complete RGBA8 backing
per frame, including pixels outside damage.

The synchronous seam leaves frame sinks, cross-surface aggregation, begin-frame
scheduling, shared image transfer, Aura and headed presentation to the
consuming assembly.
