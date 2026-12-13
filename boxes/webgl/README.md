# WebGL1 shader and primitive readback

Hydrogen and the Rust interpreter compile the same five ESSL 1.00 programs in
`crates/webgl/src`. The original pair passes through position and UV and
samples a texture. The second rotates positions by a mat4, interpolates two
varyings and combines a swizzled texture sample with a tint and a gradient.
Its alpha tests whether dot products contract. In Chromium 156 SwiftShader,
`Pipeline/SpirvShaderArithmetic.cpp` accumulates dot and matrix products in
component order using Reactor MulAdd. LLVM lowers this through fmuladd.
With d = 2^-13 the browser returns zero for -1 + (1+d)(1-d), so products
round before addition here. The mix expression follows
`Pipeline/SpirvShaderGLSLstd450.cpp` and evaluates a*(y-x)+x.

`Program::link` accepts source strings with main functions,
float vectors, square matrices, sampler2D, declarations, assignments,
constructors, swizzles, arithmetic and selected built-ins. Upload float
uniforms with `Program::uniform`, bind with `Context::use_program` and
pass three sets of named attributes to `Context::draw_arrays`. The parser
limits ASCII source to 16 KiB per stage and expression depth to 48.
The fourth program uses if/else, discard, an input-only function with
a final return and a local array indexed by an integer loop variable.
Loops unroll at compile time with literal bounds and postfix increments,
decrements or compound steps. Limits are 256 iterations or array entries,
32 levels of statements, 32 functions and an expansion budget of 8192
statements, expressions and array elements per stage. Discard suppresses
both depth and color writes. General preprocessing, precision emulation,
other Appendix A expressions, overloads and full validation remain open.

A leading 255 selects ASCII vertex and fragment sources separated by one
NUL. The response contains success and nonempty log flags for vertex
compilation, fragment compilation and linking in order. The checked
diagnostics cover errors and clean successes. Warnings on successful
compilation and exact diagnostic text are outside this subset.

Prefix 254 selects perspective projection with the basic fragment shader.
For input position p and reflected UV, clip xy is 2p, z is 1.5 times
the sum of p components and w is 1+u. The browser anchor inverts that
projection analytically for a full quad and checks both Z boundaries.
SwiftShader's Device, Pipeline and Vulkan BUILD.gn set
`SWIFTSHADER_LEGACY_PRECISION=true`. VkConfig.hpp therefore selects four
subpixel bits. Clipper.cpp clips coverage in homogeneous space. SetupRoutine
uses the original vertices for planes, rotating again by maximum W after
minimum clip Y. Varyings use the reciprocal W gradient and depth is affine
in window coordinates. SamplerCore uses unsigned 16-bit coordinates and
the high product for NEAREST, including non-power-of-two dimensions.

The unprefixed MGB1 draw payload starts with ten bytes giving texture width and height, read
rectangle x, y, width and height, and the four clear components. Bit 7 of
width selects the rotated program with tint equal to clear bytes / 256.
Bit 6 enables per-draw state. Bit 5 selects the dual sampler program
alone. Together bits 5 and 7 select the control program. Unit zero supplies RG. Unit one supplies BA from a
4 by 4 level filled by cycling the reversed upload bytes. It samples
2*uv-0.5 with REPEAT on S and MIRRORED_REPEAT on T. Chromium enables
`SWIFTSHADER_HIGH_PRECISION_FILTERING`. As in SwiftShader's
`Pipeline/SamplerCore.cpp`, LINEAR interpolates first horizontally and
then vertically in float before normalizing the result. The texture follows in RGBA order, first row
at v=0, with one through eight texels per axis.
With width bit 4 clear, each remaining seven-byte group is one drawArrays call. Its first byte reflects
u (bit 0) and v (bit 1) independently. The six remaining bytes are three
integer window positions (x,y) in [0,16]. Each position p produces clip xy
`p/8 - 1`, z=0, w=1 and texture coordinates `p/16` before reflection.

Width bit 4 instead selects 16-byte drawElements groups. A group carries
the same mask, a mode byte, four xy pairs and six indices into those four
vertices. Modes 0, 1 and 2 select TRIANGLES, TRIANGLE_STRIP and TRIANGLE_FAN
with UNSIGNED_BYTE. Modes 3 through 5 select the same topologies with
indices widened to UNSIGNED_SHORT. The box uses offset zero. The Rust
`Context::draw_elements` API borrows the typed index slice and checks
all indices before writing any pixels. Modes 6 through 9 select POINTS, LINES, LINE_STRIP and LINE_LOOP with
byte indices. Modes 10 through 13 repeat these with short indices.
`Context::draw_primitives` assembles the same modes without indices.
The vertex shaders set gl_PointSize to 1+4u. SwiftShader clamps point
sizes to [1,1023] and clips a square around each center. Its unit-width
Bresenham path clips a parallelogram offset along the minor axis. Line
planes start at the provoking endpoint and extend the second vertex
perpendicularly with its varying values unchanged.

The Rust rasterizer tests pixel centers against half-open polygon spans
and interpolates varyings with f32 planes. SwiftShader's `setBatchIndices`
rotates the last provoking vertex first. SetupRoutine then rotates by
minimum Y, including both conditional rotations for ties. QuadRasterizer
adds the Y term before X and multiplies by the reciprocal W plane. The selected
unit zero texture level uses NEAREST and CLAMP_TO_EDGE. With state enabled, bit 2 of
each mask enables SRC_ALPHA / ONE_MINUS_SRC_ALPHA blending for all channels,
bit 3 enables LESS testing and depth writes, and bit 4 enables scissor.
The scissor origin is clear RG modulo 16 and extent is BA modulo 17.
Bits 5 and 6 give both depth range endpoints in quarters. The harness
clears depth to one and resets state before every request. Only constant
depth at these four values is qualified. The response starts with 1 followed by the nonempty in-bounds
rectangle in increasing y order. Malformed payloads return a single zero.
The transport rejects frames over 512 bytes.

## Separate blending and depth state

Prefix 253 precedes the draw header or the projection prefix. Each draw
then ends with two three-byte operations (RGB then alpha) and a mask.
Each operation gives the equation (0 add, 1 subtract, 2 reverse subtract),
source factor and destination factor. Factors 0 and 1 mean zero and one.
Even codes 2 through 12 select source color, destination color, source
alpha, destination alpha, constant color and constant alpha in that order.
The next odd code selects the complement. Code 14 selects source alpha
saturate for source factors only. The constant is clear RGBA divided by
256. Mixing constant color and constant alpha in an operation is rejected.

Mask bits 0 through 3 enable RGBA writes independently. Bit 4 enables
depth writes. The upper three bits select NEVER, LESS, EQUAL, LEQUAL,
GREATER, NOTEQUAL, GEQUAL or ALWAYS. Blend and depth enablement still
come from the draw flags. Both masks apply to clears in the Rust API.
The harness restores masks and comparison state before the next request.
The anchor combines subtract and reverse subtract, masked writes and a
rejected GREATER draw. The core equations exclude extension MIN and MAX.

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
half and full viewport coverage, plus a rotated full viewport with a
magenta texture and analytically computed tint, gradient and alpha, and
overlapping quads with scissored blending and depth rejection. A fourth pattern checks both units against independent
piecewise linear gradients across wrap seams. Six indexed quads check
both index widths and all three triangle topologies. An overlapping pair
of quads checks that discarded fragments leave depth untouched.
