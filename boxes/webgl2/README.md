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
   offset and divisor (`0..255`).
5. little-endian `u16 buffer_len` and raw bytes of the vertex buffer.
6. little-endian `u16 uniform_len` and an ASCII uniform binding spec using the
   `f1`..`f4`, `i1`..`i4` and `m2` forms. Each nonempty `;` entry has one
   `kind:name=values` binding; entries with missing or extra `=` or `:`,
   unknown kinds, empty names or a malformed `m2` tuple are rejected with `[0]`
   by both the wrapper and candidate.
7. little-endian `u16` lengths and ASCII ESSL 3.00 vertex and fragment source.
8. when indexed, `index_count` indices in the selected width.

The reply is `[0]` for malformed, rejected or erroring input. A rendered
request replies `[1]` followed by the selected RGBA8 rectangle, lowest row
first.

`vertex_count` is the non-indexed draw count and is not an index bound:
`UNSIGNED_SHORT` indices above 254 and restart sentinels reach the draw.
Indexed draws use WebGL2 fixed-index primitive restart; `255` for UNSIGNED_BYTE
and `65535` for UNSIGNED_SHORT split the index stream into independent
topology segments (a line loop closes each segment, a triangle list drops a
partial primitive at the sentinel). The wrapper zero-pads the vertex buffer to
the highest fetched row so an out-of-range vertex fetch reads deterministic
zeros instead of SwiftShader pool bytes; the candidate fetches the same
zero-filled components. A component whose fetch starts in range but ends past
the buffer keeps and zero-extends its available bytes, and denormal float
inputs are flushed as SwiftShader does. A draw `getError()` returns `[0]`.

## ESSL 3.00 subset

A source starts with `#version 300 es` on its first line, allowing spaces/tabs
and block or line comments around the directive, and contains no other
preprocessor directives; C and line comments are accepted and `#` lines inside
block comments are not directives. Vertex inputs use
`layout(location = N) in <float type> <name>;` with distinct locations 0 through
15. Vertex and fragment interfaces use `in` and `out`; a fragment shader
declares exactly one `out vec4` (optionally `layout(location = 0)`) with a
non-reserved name. The fragment language has no default float precision, so an
`out` declaration requires an explicit precision or a preceding
`precision <p> float;` statement, matching ANGLE. `gl_InstanceID` is available
in the vertex stage.

The supported operations and built-ins are the ESSL 1.00 float subset already
qualified by the `webgl` box plus:

- integer `%`, `~`, `&`, `|`, `^`, `<<`, `>>` and their compound assignments,
  including scalar/vector mixtures and constant expressions. Operands must be
  signed integer scalars or same-size `ivec` vectors; shifts take a scalar
  right operand. Runtime and constant edge cases follow Hydrogen/ANGLE:
  runtime `%` takes the divisor's sign (floor-mod) and yields `0` for a zero
  divisor, constant `%` yields `0` for negative operands and `0x7fffffff` for a
  zero divisor, runtime division by a zero-valued variable negates (with
  `INT_MIN / 0 = 1`) and `INT_MIN / -1 = 1` while a scalar known-zero divisor
  yields `0`, constant division by zero and `INT_MIN / -1` fold to `0x7fffffff`,
  and constant shifts with counts outside `0..31` yield `0`.
- square matrices including the `mat2x2`, `mat3x3` and `mat4x4` aliases.
- `texture(sampler, coord)` for `sampler2D` and `samplerCube`, including the
  optional bias form in the fragment stage; a matching user-defined `texture`
  function is accepted and takes precedence.
- ESSL 3.00 built-in constants with Hydrogen's values:
  `gl_MaxVertexAttribs = 16`, `gl_MaxVertexUniformVectors = 4096`,
  `gl_MaxVertexOutputVectors = 32`, `gl_MaxVertexTextureImageUnits = 32`,
  `gl_MaxCombinedTextureImageUnits = 64`, `gl_MaxTextureImageUnits = 32`,
  `gl_MaxFragmentUniformVectors = 4096`, `gl_MaxFragmentInputVectors = 32`,
  `gl_MaxDrawBuffers = 8`, `gl_MinProgramTexelOffset = -8` and
  `gl_MaxProgramTexelOffset = 7`.
- `__VERSION__` expands to `300` and `__LINE__` keeps the original source line
  numbers across translation.

The translator preserves original line structure, rejects the ESSL 3.00
specification's unsupported keywords and reserved words, removed ESSL 1.00
built-ins and `gl_*` output names, and maps the remaining syntax onto the
WebGL1 compiler with its ESSL 3.00 integer/texture mode. Uniforms are uploaded
after linking. Each VAO layout fetches `FLOAT` attributes from the raw
little-endian buffer at the declared stride and offset; divisor 0 selects the
row by vertex, and divisor `d > 0` selects row `instance / d`. Instanced draws
replay each instance in ascending ID order on the existing `Context`.

### Outside the seam

Valid ESSL 3.00 using these forms is refused by the candidate with reply `[0]`
and is excluded from the corpus, fuzz domain and anchor: unsigned integers and
uvec types, non-square matrices, `switch`/`case`/`default`, `centroid`, `flat`,
`smooth` and other interpolation qualifiers, interface blocks, array
constructors and first-class arrays, 3D/array/shadow/integer/unsigned/shadow
cube sampler types, the removed ESSL 1.00 keywords and built-ins (`attribute`,
`varying`, `gl_FragColor`, `gl_FragData`, `gl_MaxVaryingVectors`, `texture2D*`,
`textureCube*`), `textureProj`/`textureLod`/`textureGrad`/`textureOffset`/
`textureSize`/`textureQueryLod`, `gl_VertexID`, `gl_FragDepth`, and any
preprocessor directive after the version line. Invalid sources in those forms
are rejected as Hydrogen rejects them. The ESSL 3.00 reserved and keyword
lists are taken from the specification (revision 6).

## Corpus, fuzz and anchor

The seen and holdout corpora each contain 295 requests generated from disjoint
seeds and marked sources: ten program families covering the ESSL 3.00
operators, all 11 built-in constants, macros and texture call; eight-attribute,
five-instance, divisor 2..5, disabled-attribute and default-component layouts;
`m2` and `i2`..`i4` uniforms; UBYTE/USHORT restart cases; USHORT indices above
254; integer runtime and constant edge cases (negative modulo, zero divisors,
`INT_MIN`, out-of-range shifts); non-multiple-of-4 buffers with partial
out-of-range components; and malformed and translator-rejection cases. The fuzz
driver mixes valid generation, structured mutations of valid requests (including
indexed requests with restart/high indices, buffer lengths, uniform operands and
malformed uniform syntax) and shader text (including line/comment and number
changes, integer operators/operands, sampler types, translator rejection shapes
and malformed headers), and canned malformed requests.

The anchor checks independent analytic expectations for four tiled instances,
stride-offset interleaved UNSIGNED_SHORT elements, partial-readback
UNSIGNED_BYTE elements, per-instance divisor attributes, overlapping strip
instances, eight attributes over five instances, divisor 2 and 3 with default
components and `m2`/`i2`..`i4` uniforms, UBYTE/USHORT restart with a high
USHORT index, all 11 built-in constants, integer runtime and constant edges,
and partial out-of-range attribute zero-extension: 13 readbacks, 3152 RGBA
pixels.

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
