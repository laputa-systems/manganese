# WebGL2 instanced draws

This box compares a 16×16 RGBA8 drawing buffer with frozen x86_64 Hydrogen
r2 on ANGLE SwiftShader. Both sides disable antialiasing and dithering. The
browser verifies the frozen browser and graphics library hashes, compiles two
fixed ESSL 3.00 programs and uses a fresh VAO and buffers for each draw.
The Rust adapter binds equivalent fixed programs on the WebGL CPU rasterizer.
It supplies the instance number as a private attribute and splits indexed
draws at each fixed restart index before dispatching primitives.

Both programs set point size to one and use clip position
`vec4(position + shift, 0, 1)`. Program 1 forwards the color attribute.
Program 2 adds `float(gl_InstanceID) / 8` to red. The fragment shader
writes the interpolated color to its sole output. Attribute layouts and
draw order are observable through exact RGBA bytes. Shader translation,
arbitrary programs, persistent state across requests and other WebGL2
facilities are outside this box.

## MGB1 request

Records are at most 4096 bytes. The first 26 bytes are unsigned bytes.

| Offset | Meaning |
| --- | --- |
| 0 | Program 1 or 2 |
| 1 | Instances 1 through 5 |
| 2 | Points, lines, line strip, line loop, triangles, triangle strip or triangle fan, numbered from 0 |
| 3 | Vertex count for a non-indexed draw, ignored for indexed draws |
| 4 | Index count, zero selects drawArraysInstanced |
| 5 | Index width, zero for arrays, one or two for drawElementsInstanced |
| 6 | Read x, y, width and height, a nonempty in-bounds rectangle |
| 10 | Clear red, green, blue and alpha |
| 14 | Location 0, position, two components and divisor zero |
| 18 | Location 1, shift, two components and positive divisor |
| 22 | Location 2, color, one through four components and positive divisor |

Each four-byte layout gives component count, byte stride, byte offset and
divisor. Offsets and strides must be multiples of four. Stride zero packs
elements tightly. Nonzero stride is at most 64. Missing color components
take their values from (0, 0, 0, 1). Positive divisors select attribute
row `floor(instance / divisor)`, starting at instance zero.

The remaining payload starts with a nonempty buffer of little-endian float32
values on the 1/16 grid from −1 to 1. The last index-count times index-width
bytes are unsigned little-endian indices. The maximum representable value
of each index type restarts the primitive. Every referenced position and
each instance's shift and color must fit the buffer, including for empty
draws where only the instance rows are checked.

A malformed record returns one zero byte. A draw returns one byte with
value 1 followed by RGBA8 pixels from the lowest selected row upwards,
left to right. A browser setup, shader or GL error fails the harness.

## Qualification

Each lane has 420 draws and 42 malformed records from separate seeds. The
driver varies the layouts, topology, draw parameters and data, then also
mutates individual bits. The anchor checks both peers against independently
computed expectations for tiled and overlapping rectangles, partial reads,
channel defaults, divisor reuse, restart boundaries and refusals.

On Threadripper set `BLINK_HYDROGEN` to the extracted frozen r2 browser
directory and use the shared build lock and a network namespace with
loopback up. Run the following from the root. Regenerate with
`make webgl2-record` and `make box BOX=webgl2 LANE=ratchet` only when
changing the corpus. Acceptance requires a clean, committed tree.

```sh
make webgl2-harness
make box BOX=webgl2
make box BOX=webgl2 LANE=holdout
make box-fuzz BOX=webgl2 SEED=7011 CASES=10000
make box-fuzz BOX=webgl2 SEED=7012 CASES=10000
make webgl2-anchor
make accept BOX=webgl2
```
