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
   `kind:name=values` binding with exactly the kind's component count (`m2`
   takes four); entries with missing or extra `=` or `:`, missing or extra
   components, unknown kinds, empty names or a malformed `m2` tuple are rejected
   with `[0]` by both the wrapper and candidate. An active uniform binding whose
   kind does not match the uniform's declared type (`f*` for float scalars and
   vectors, `i*` for int, bool or sampler scalars and vectors, `m2` for `mat2`)
   is rejected with `[0]` by both sides; the wrapper checks the linked active
   uniform types before uploading and never clears GL errors to hide a refused
   binding.
7. little-endian `u16` lengths and ASCII ESSL 3.00 vertex and fragment source.
8. when indexed, `index_count` indices in the selected width.

The reply is `[0]` for malformed, rejected, seam-refused or erroring input. A
rendered request replies `[1]` followed by the selected RGBA8 rectangle, lowest
row first.

`vertex_count` is the non-indexed draw count and is not an index bound:
`UNSIGNED_SHORT` indices above 254 and restart sentinels reach the draw.
Indexed draws use WebGL2 fixed-index primitive restart; `255` for UNSIGNED_BYTE
and `65535` for UNSIGNED_SHORT split the index stream into independent
topology segments (a line loop closes each segment, a triangle list drops a
partial primitive at the sentinel). The wrapper zero-pads the vertex buffer to
the highest fetched row so an out-of-range vertex fetch reads deterministic
zeros instead of SwiftShader pool bytes; the candidate fetches the same
zero-filled components. A component whose fetch starts in range but ends past
the buffer keeps and zero-extends its available bytes. A draw `getError()`
returns `[0]`.

Float non-finite handling follows the WebGL1 box contract: NaN and Infinity
uniform values are accepted where the uniform spec binds them, and a draw with
a non-finite vertex clip coordinate returns `[0]`.

### Float seam

The WebGL1 box's qualified inputs are the fixed interpreted programs and their
grid vertices, color bytes and fixed uniform values; that domain does not
exercise denormal inputs or subnormal arithmetic results. Its candidate does
not reproduce SwiftShader's denormal input flush or flush-to-zero on subnormal
arithmetic results, so those values are outside the WebGL1 seam. The same
contract applies to WebGL2: zero and finite normal float inputs and results are
in the seam, while denormal float inputs (attribute or uniform, either sign)
and subnormal float results are outside it. Any such value refuses the whole
draw with `[0]` and writes no pixel.

The candidate enforces the float seam structurally through a single checked
float result path, with every float-typed `Op::Set` replaced by
`Op::SetFloat`; there is no per-operation check-count parameter that a site can
omit. The checked values and their locations are:

- Compile-time float constants and constant-folded expressions, including
  literals, builtins, constructors, swizzles, index expressions, short-circuit
  operands, both ternary branches, dead code and unused functions, are checked
  for subnormal results by `compile_expr`; compile-time constant float loop
  iteration bounds, steps and advanced values are checked by
  `loop_iterations`.
- Every runtime float-typed operation result is checked when `Op::SetFloat`
  executes: arithmetic, constructors, builtins, swizzles, array and matrix
  component reads/writes, assignments including compound assignments, `++`/`--`
  and `+=`/`-=`, loop step updates and function in/out copies. Comparison
  operands are already checked float inputs/results. Non-float values use
  `Op::Set` and are never mistaken for subnormal float lanes.
- Float attribute inputs are checked when fetched at vertex entry (including
  partial zero-extended floats); float uniform and matrix inputs are checked
  when uploaded, including float bindings for inactive or undeclared uniforms;
  subnormal inputs are refused before the draw.
- At vertex exit the candidate checks linked float varying outputs,
  `gl_Position` and `gl_PointSize`.
- At fragment entry it checks `gl_FragCoord`, `gl_PointCoord` and every
  interpolated component of every linked float varying the fragment reads.
- The stage output is checked when a stage completes.

The oracle wrapper routes every request through the Python seam guard before
the frozen browser draw path. The guard has no risk flags or literal/input
heuristics: it parses and statically checks every vertex and fragment program,
then runs an independent IEEE-single interpreter over every drawn vertex and
covered fragment and every input. It models the declared refusal forms at
compile time and runtime: raw backslash-newline continuations anywhere in
either source (including comments and CRLF), malformed wire or uniform specs,
translator/parser/precision/static/link refusal forms, subnormal attribute or
float uniform inputs, integer seam operands, subnormal float results across
literals, constant folding, arithmetic, builtins, constructors, struct and
array members, swizzles, assignments, compound assignments, loop steps,
function copies and in/out parameters, subnormal vertex outputs and
interpolated varyings, non-finite vertex clip coordinates and active uniform
type mismatch. Its builtin semantics include IEEE domain and overflow behavior
for `sqrt`/`inversesqrt`, `asin`/`acos`, `log`/`log2`, `pow`, `exp`/`exp2` and
the other supported builtins. If the guard reaches a construct it cannot
evaluate, the wrapper reports an error for that request and fails the session;
it never treats an unevaluated request as not refused. The guard is independent
of the candidate and never calls candidate code.

## ESSL 3.00 subset

A source starts with `#version 300 es` on its first line, allowing spaces,
tabs, form-feed or vertical-tab whitespace and block or line comments around
the directive, with `300` accepted in decimal or hexadecimal `0x12c` form. It
contains no other preprocessor directives; C and line comments are accepted,
`#` lines inside block comments are not directives, and backslash-newline line
continuations are rejected as Hydrogen's preprocessor rejects them. Vertex
inputs use `layout(location = N) in <float type> <name>;` with distinct
locations 0 through 15. Vertex and fragment interfaces use `in` and `out`; a
fragment shader declares exactly one `out vec4` (optionally
`layout(location = 0)`) with a non-reserved name. The fragment language has no
default float precision, so an `out` declaration requires an explicit precision
or a preceding `precision <p> float;` statement, matching ANGLE.
`gl_InstanceID` is available in the vertex stage.

The supported operations and built-ins are the ESSL 1.00 float subset already
qualified by the `webgl` box plus:

- integer `/`, `%`, `~`, `&`, `|`, `^`, `<<`, `>>` and their compound
  assignments, including scalar/vector mixtures, vectors and constant
  expressions. Operands must be signed integer scalars or same-size `ivec`
  vectors; shifts take a scalar right operand. The seam for `/`, `%`, `<<` and
  `>>` covers only defined operands: nonzero divisors, no `INT_MIN / -1` or
  `INT_MIN % -1`, non-negative `%` operands, and shift counts in `0..31`.
  Defined operands use exact two's-complement results. Any out-of-seam operand
  encountered in a constant or folded expression at compile time or at run time
  refuses the whole draw with `[0]`, including compound, vector, local, copy,
  assignment, loop and function forms.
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

Declared that out-of-seam integer operands, denormal float inputs, subnormal
float results (including loop steps, constant-folded results and interpolated
varyings) and non-finite vertex clip coordinates return `[0]` and never a
pixel; they are excluded from pixel comparisons in the corpus, fuzz domain and
anchor, which assert refusal separately. Active uniform kind/type mismatches
and backslash-newline continuations in comments also return `[0]`. The oracle
adapter and seam guard apply the same declared seam so no golden or fuzz
comparison uses Hydrogen's undefined edge result. Valid ESSL
3.00 using these forms is also refused by the candidate with reply `[0]` and is
excluded from the corpus, fuzz domain and anchor: unsigned integers and uvec
types, non-square matrices, `switch`/`case`/`default`, `centroid`, `flat`,
`smooth` and other interpolation qualifiers, interface blocks, array
constructors and first-class arrays, `while`/`do` loops,
`dFdx`/`dFdy`/`fwidth` derivatives, `atanh`, 3D/array/shadow/integer/unsigned/
shadow cube sampler types, the removed ESSL 1.00 keywords and built-ins
(`attribute`, `varying`, `gl_FragColor`, `gl_FragData`, `gl_MaxVaryingVectors`,
`texture2D*`, `textureCube*`), `textureProj`/`textureLod`/`textureGrad`/
`textureOffset`/`textureSize`/`textureQueryLod`, `gl_VertexID`, `gl_FragDepth`,
backslash-newline line continuations, and any preprocessor directive after the
version line.
Invalid sources in those forms are rejected as Hydrogen rejects them. The ESSL
3.00 reserved and keyword lists are taken from the specification (revision 6).

## Corpus, fuzz and anchor

The seen and holdout corpora each contain 536 requests generated from disjoint
seeds and marked sources: ten program families covering the ESSL 3.00
operators, all 11 built-in constants, macros and texture call; eight-attribute,
five-instance, divisor 2..5, disabled-attribute and default-component layouts;
`m2` and `i2`..`i4` uniforms; UBYTE/USHORT restart cases; USHORT indices above
254; in-seam scalar, local, copied-local, vector, compound and constant integer
forms plus in-seam boundary cases for shifts 0 and 31, divisors +1 and -1,
`INT_MIN / 1`, `INT_MAX % n`, zero-dividend modulo and scalar/vector/local/
uniform forms; near-FLT_MIN float loops and same-sign varying interpolation
controls; one refusal case per out-of-seam integer edge kind (zero divisors,
`INT_MIN / -1`, `INT_MIN % -1`, negative modulo, high and negative shifts,
vector forms, runtime uniform operands, compound forms and function/ternary
constant edges); non-multiple-of-4 buffers with partial out-of-range finite
components; negative and positive denormal input, subnormal constant result,
subnormal literal, float loop-step, varying-interpolation and vertex-output
refusals; non-finite uniform/attribute clip refusals; normal-range subnormal
chains in fragment and vertex-to-varying programs (uniform products, constant
and compound chains, loops, functions, vectors, arrays, out parameters and
attribute chains); struct constructor, field-read/write, nested, out-parameter,
return, array-field and swizzle forms with subnormal results; non-finite clip
refusals from `sqrt`, `asin`, `acos`, `log`, `log2`, `pow`, `inversesqrt`,
`exp`/`exp2`, constant and uniform overflow, and overflow loops; exact-component,
malformed, missing and extra component, and active kind/type mismatch uniform
specs plus a non-finite fragment uniform control; `mat2x2`, `mat3x3` and
`mat4x4` alias cases; user `texture` redefinitions; accepted version-line
whitespace and comment, form-feed, vertical-tab, hexadecimal and block-comment
hash forms; line-continuation rejection including block and consecutive line
comments; malformed and translator-rejection cases; domain-edge builtin
constant folding with partial constant/runtime bounds, local-constant
propagation, constant-alpha `mix` edges and subnormal `mod` intermediate
refusals; static refusal sites across loop bounds and steps, array, vector
and matrix indices, constructors, assignments, expression typing,
declarations, output liveness and vertex texture bias; prefix and postfix
increment and decrement in loops in both directions; reciprocal lowering for
division by literal, folded, `const`, compound and vector constants;
single-rounded polynomial discriminators; JavaScript-number uniform spellings;
and deep parenthesis nesting to 320 levels. Seen records 179 declared refusals
and 357 rendered requests; holdout records 178 and 358. The fuzz driver mixes
valid generation and structured mutations restricted to the declared in-seam
numeric domain (indexed requests with restart/high indices, buffer lengths and
partial bytes, uniform operands, malformed uniform syntax, line/comment and
number changes, safe integer literal changes, sampler types, translator
rejection shapes and malformed headers), in-seam integer boundary generation
across scalar/vector/local/uniform forms, near-FLT_MIN loop and varying
generation, canned malformed requests, and explicit out-of-seam integer, float,
uniform-mismatch, non-finite-clip, continuation, normal-range subnormal-chain
(fragment and vertex-to-varying), struct-form and builtin/overflow/loop
non-finite-clip edge generators whose requests must return `[0]` on both
oracle wrapper and candidate. It also generates decrement/increment loops in
both directions, division by literal/folded/const/compound/vector constants,
every builtin at and around domain edges as constants and uniforms, deep
nesting, static refusal forms and JavaScript-number uniform edge spellings.
Every corpus and fuzz request is evaluated by the seam guard and checked
three ways: guard refusal must equal candidate refusal (`[0]`), and when
neither refuses, candidate bytes must equal raw Hydrogen bytes; the box's
seen and holdout lanes run `threeway.py` over all corpus requests before the
golden comparison, and the fuzz driver fails on any disagreement.

The anchor checks independent analytic expectations for four tiled instances,
stride-offset interleaved UNSIGNED_SHORT elements, partial-readback
UNSIGNED_BYTE elements, per-instance divisor attributes, overlapping strip
instances, eight attributes over five instances, divisor 2 and 3 with default
components and `m2`/`i2`..`i4` uniforms, UBYTE/USHORT restart with a high
USHORT index, all 11 built-in constants, in-seam scalar/vector/compound integer
forms, declared integer, subnormal-result, float-loop-step, varying-
interpolation, uniform-type-mismatch, non-finite-clip, normal-range subnormal
fragment and vertex-chain, struct-constructor-subnormal, builtin/overflow/loop
non-finite clip and comment-continuation refusals, partial out-of-range
attribute zero-extension, denormal-input refusal and vertex uniform-array index
clamping: 27 readbacks, 3152 RGBA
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
make accept BOX=webgl2
```
