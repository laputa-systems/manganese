# WebGL1 triangle readback

This box exercises a fixed ESSL 1.00 program and WebGL1 call sequence on a
16 by 16 RGBA8 drawing buffer. Hydrogen compiles and links the two shaders in
`crates/webgl/src`. The Rust context specializes their operations to a pass-through
position and texture coordinate and a single texture lookup. Naga 30.0.2
(MIT or Apache-2.0) validates the equivalent desktop GLSL at build time.
The build script maps the fixed interface to explicit locations and separates
the sampler from its texture. No shader compiler or graphics library links into
the candidate. Arbitrary shader compilation and GPU command buffer decoding
remain outside this slice.

The MGB1 payload starts with ten bytes giving texture width and height, read
rectangle x, y, width and height, and the four clear components. The texture
follows in RGBA order, first row at v=0, with one through eight texels per axis.
Each remaining seven-byte group is one drawArrays call. Its first byte reflects
u (bit 0) and v (bit 1) independently. The six remaining bytes are three
integer window positions (x,y) in [0,16]. Each position p produces clip xy
`p/8 - 1`, z=0, w=1 and texture coordinates `p/16` before reflection.
The Rust rasterizer uses doubled window coordinates for half-pixel centers,
normalizes winding, assigns shared edges once and interpolates UVs with
integer edge weights. Constant w makes affine interpolation exact. The selected
texture level uses NEAREST and CLAMP_TO_EDGE. Each draw overwrites previous
fragments. The response starts with 1 followed by the nonempty in-bounds
rectangle in increasing y order. Malformed payloads return a single zero.
The transport rejects frames over 512 bytes.

## Reproduction on Threadripper

Use the [host setup](../../docs/development.md) and set `BLINK_HYDROGEN` to
the extracted frozen r2 browser directory, or use the default digest path in
`.work/tmp/browser-roots`. Run the following under the shared build lock and
eight-CPU limit. Fetch the locked Cargo dependencies once before offline runs.

```sh
make webgl-harness
make webgl-record
make box BOX=webgl LANE=ratchet
make check lint
```

Recording regenerates both lanes in the local artifact store and replaces the
webgl rows in goldens.lock. From a clean committed tree run
`make accept BOX=webgl`. Replay differential tests with
`make box-fuzz BOX=webgl SEED=1201 CASES=1000`.

The live oracle is the frozen browser itself. The wrapper checks its launcher,
executable and graphics libraries against the frozen package manifest. It uses
the headless harness with the appliance's explicit ANGLE SwiftShader switches
in place of `--disable-gpu` and requires the unmasked SwiftShader renderer.
The default headless configuration produced no WebGL context on this host.
This evidence applies only to the explicit software configuration.

The receipt's oracle digest identifies the MGB1 adapter. A private Unix socket
lets the Landlock-confined adapter send bounded numeric requests to the browser
without granting it access to browser files or the corpus store. The wrapper
owns one browser per lane and creates a fresh WebGL context per adapter.
Fuzzing reuses the context across requests, replacing the entire texture and
clearing the drawing buffer each time. Seen uses power-of-two textures and
holdout uses disjoint non-power-of-two sizes. The anchor compares both peers
with an independent calculation for a 3 by 5 texture, four orientations and
half and full viewport coverage.
