# WebGL2 slice 1: ESSL 3.00, VAOs and instancing

The frozen Hydrogen browser and the Rust candidate run the same MGB1 request
stream over a real WebGL2 context on ANGLE SwiftShader. The browser draws
through `canvas.getContext('webgl2', {antialias: false, depth: true,
preserveDrawingBuffer: true})`; the candidate translates the bounded ESSL 3.00
subset onto the qualified WebGL1 CPU backend in `crates/webgl`.

## Wire format

Every request begins with opcode 1. The fields are:

1. read rectangle: `x y width height` bytes, in-bounds and nonempty.
2. clear color: `r g b a` bytes.
3. draw: `instance_count`, topology (`0..6` for points, lines, line strip,
   line loop, triangles, triangle strip and triangle fan), `vertex_count`,
   `index_count`, index type (`0` UNSIGNED_BYTE or `1` UNSIGNED_SHORT), and
   `attribute_count`.
4. each attribute: `location`, component count (`1..4`), byte stride, byte
   offset and divisor (`0` or `1`).
5. little-endian `u16 buffer_len` and raw bytes of the vertex buffer.
6. little-endian `u16 uniform_len` and an ASCII uniform binding spec using the
   same `f1`..`f4`, `i1`..`i4` and `m2` forms as the WebGL1 box.
7. little-endian `u16` lengths and ASCII ESSL 3.00 vertex and fragment source.
8. when indexed, `index_count` indices in the selected width.

The reply is `[0]` for malformed, rejected or non-linking input. A rendered
request replies `[1]` followed by the selected RGBA8 rectangle, lowest row
first.

## ESSL 3.00 subset

A source starts with `#version 300 es` on its first line and contains no other
preprocessor directives; C comments are accepted. Vertex inputs use
`layout(location = N) in <float type> <name>;` with distinct locations 0 through
15. Vertex and fragment interfaces use `in` and `out`, and a fragment shader
declares exactly one `out vec4` (optionally `layout(location = 0)`), which may
be named freely. Fragment inputs use `in`; vertex outputs use `out`.
`gl_InstanceID` is available in the vertex stage. The remaining core ESSL 1.00
subset already qualified by the `webgl` box (floats, vectors, matrices,
uniforms, control flow, functions, local arrays and built-ins) is preserved.

The candidate translates declarations into the WebGL1 compiler's qualifiers,
maps the fragment out variable to `gl_FragColor`, and rewrites
`gl_InstanceID` to a per-instance float attribute converted with `int()`.
Uniforms are uploaded after linking. Each VAO layout fetches `FLOAT` attributes
from the raw little-endian buffer at the declared stride and offset; divisor 1
selects the row by instance and divisor 0 by vertex. Instanced draws replay
each instance in ascending ID order on the existing `Context`, expanding
element indices into the same primitive sequence and passing the instance
attribute alongside the VAO attributes. The WebGL1 crate, box, harness and
goldens are untouched.

## Reproduction on Threadripper

Use the host environment from the WebGL1 box README: set `BLINK_HYDROGEN` to
the extracted frozen r2 browser directory and run under the shared build lock
and eight-CPU limit.

```sh
make webgl2-harness
make webgl2-record
make box BOX=webgl2 LANE=ratchet
make box BOX=webgl2
make box BOX=webgl2 LANE=holdout
make box-fuzz BOX=webgl2 SEED=1201 CASES=10000
make webgl2-anchor
make check lint
```

The anchor checks independent analytic expectations for four tiled instances,
stride-offset interleaved UNSIGNED_SHORT elements, partial-readback
UNSIGNED_BYTE elements, per-instance divisor attributes and overlapping strip
instances.
