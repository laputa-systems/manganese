from collections.abc import Iterator
from pathlib import Path
import random
import struct

SCRATCH = Path('.work/tmp/webgl2')
CANDIDATE = Path('.work/tmp/target/x86_64-unknown-linux-musl/debug/webgl2')

POS_GRID = [i / 8.0 - 1.0 for i in range(17)]
QCOL = [i / 16.0 for i in range(17)]
TOPOLOGIES = range(7)


def comment(holdout: bool) -> str:
    return '\n/* holdout */' if holdout else ''


def fmt(value: float) -> str:
    return f'{value:.4f}'


def program(template: int, rng: random.Random, holdout: bool):
    out = rng.choice(['fragColor', 'colorOut', 'f_color', 'result'])
    if template == 0:
        l0, l1 = rng.sample(range(8), 2)
        shift = rng.choice(['0.0625', '-0.125', '0.125', '0.0', '0.25'])
        vs = f'''#version 300 es
precision highp float;
layout(location = {l0}) in vec2 a_pos;
layout(location = {l1}) in vec4 a_color;
out vec4 v_color;
void main() {{
  v_color = a_color;
  vec2 shift = vec2(float(gl_InstanceID) * {shift}, 0.0);
  gl_Position = vec4(a_pos + shift, 0.0, 1.0);
}}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 {out};
void main() {{
  {out} = vec4(v_color.rgb, 1.0);
}}''' + comment(holdout)
        attrs = [
            {'location': l0, 'size': 2, 'divisor': 0, 'kind': 'pos'},
            {'location': l1, 'size': 4, 'divisor': 0, 'kind': 'color'},
        ]
        return vs, fs, attrs, ''
    if template == 1:
        l0, l1 = rng.sample(range(8), 2)
        scale = rng.choice([0.25, 0.5, 0.75, 1.0])
        tint = [rng.choice(QCOL) for _ in range(4)]
        bias = [rng.choice(QCOL) for _ in range(4)]
        spec = (f'f1:u_scale={fmt(scale)};f4:u_tint={",".join(fmt(v) for v in tint)};'
                f'f4:u_bias={",".join(fmt(v) for v in bias)}')
        vs = f'''#version 300 es
precision highp float;
layout(location = {l0}) in vec2 a_pos;
layout(location = {l1}) in vec4 a_color;
uniform float u_scale;
uniform vec4 u_tint;
out vec2 v_pos;
out vec4 v_color;
void main() {{
  v_pos = a_pos;
  v_color = a_color * u_tint;
  gl_Position = vec4(a_pos * u_scale + vec2(float(gl_InstanceID) * 0.125, 0.0), 0.0, 1.0);
}}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
in vec2 v_pos;
in vec4 v_color;
uniform vec4 u_bias;
out vec4 {out};
void main() {{
  float k = 0.5 + 0.5 * v_pos.x;
  {out} = vec4(mix(v_color.rgb, u_bias.rgb, u_bias.a * k), 1.0);
}}''' + comment(holdout)
        attrs = [
            {'location': l0, 'size': 2, 'divisor': 0, 'kind': 'pos'},
            {'location': l1, 'size': 4, 'divisor': 0, 'kind': 'color'},
        ]
        return vs, fs, attrs, spec
    if template == 2:
        l0, l1 = rng.sample(range(8), 2)
        gain = rng.choice([0.25, 0.5, 0.75])
        mode = rng.choice([0, 1, 2])
        spec = f'i1:u_mode={mode};f1:u_gain={fmt(gain)}'
        vs = f'''#version 300 es
precision highp float;
layout(location = {l0}) in vec2 a_pos;
layout(location = {l1}) in vec4 a_color;
uniform float u_gain;
out vec4 v_color;
out vec2 v_pos;
void main() {{
  int id = gl_InstanceID;
  float f = float(id) * 0.25;
  v_color = vec4(a_color.r + f * u_gain, a_color.g, a_color.b, 1.0);
  v_pos = a_pos;
  vec2 offset = vec2(f * 0.125, -f * 0.0625);
  gl_Position = vec4(a_pos * 0.5 + offset, 0.0, 1.0);
}}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
in vec4 v_color;
in vec2 v_pos;
uniform int u_mode;
out vec4 {out};
void main() {{
  vec4 c = v_color;
  if (u_mode == 1) {{
    c = vec4(c.bgr, 1.0);
  }} else if (u_mode == 2) {{
    c.r = clamp(c.r + v_pos.x * 0.125, 0.0, 1.0);
  }}
  {out} = vec4(c.rgb, 1.0);
}}''' + comment(holdout)
        attrs = [
            {'location': l0, 'size': 2, 'divisor': 0, 'kind': 'pos'},
            {'location': l1, 'size': 4, 'divisor': 0, 'kind': 'color'},
        ]
        return vs, fs, attrs, spec
    if template == 3:
        l0, l1, l2 = rng.sample(range(8), 3)
        vs = f'''#version 300 es
precision highp float;
layout(location = {l0}) in vec2 a_pos;
layout(location = {l1}) in vec4 a_color;
layout(location = {l2}) in vec4 a_tint;
out vec4 v_color;
void main() {{
  v_color = a_color * a_tint;
  gl_Position = vec4(a_pos + vec2(float(gl_InstanceID) * 0.125, 0.0), 0.0, 1.0);
}}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 {out};
void main() {{
  {out} = vec4(v_color.rgb, 1.0);
}}''' + comment(holdout)
        attrs = [
            {'location': l0, 'size': 2, 'divisor': 0, 'kind': 'pos'},
            {'location': l1, 'size': 4, 'divisor': 0, 'kind': 'color'},
            {'location': l2, 'size': 4, 'divisor': 1, 'kind': 'tint'},
        ]
        return vs, fs, attrs, ''
    if template == 4:
        l0, l1 = rng.sample(range(8), 2)
        vs = f'''#version 300 es
precision highp float;
layout(location = {l0}) in vec2 a_pos;
layout(location = {l1}) in vec4 a_color;
out vec4 v_color;
vec2 warp(vec2 p) {{
  return p * 0.5 + vec2(float(gl_InstanceID) * 0.125, 0.0);
}}
void main() {{
  v_color = a_color;
  gl_Position = vec4(warp(a_pos), 0.0, 1.0);
}}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 {out};
float tone(float x) {{
  float s = 0.0;
  for (int i = 0; i < 3; i++) {{
    s += x * 0.25;
  }}
  return s;
}}
void main() {{
  {out} = vec4(tone(v_color.r), v_color.g, v_color.b, 1.0);
}}''' + comment(holdout)
        attrs = [
            {'location': l0, 'size': 2, 'divisor': 0, 'kind': 'pos'},
            {'location': l1, 'size': 4, 'divisor': 0, 'kind': 'color'},
        ]
        return vs, fs, attrs, ''
    if template == 5:
        l0, l1, l2 = rng.sample(range(8), 3)
        vs = f'''#version 300 es
precision highp float;
layout(location = {l0}) in vec2 a_pos;
layout(location = {l1}) in float a_bias;
layout(location = {l2}) in vec3 a_rgb;
out vec4 v_color;
void main() {{
  v_color = vec4(a_rgb + vec3(a_bias, 0.0, 0.0), 1.0);
  gl_Position = vec4(a_pos + vec2(float(gl_InstanceID) * 0.0625, 0.0), 0.0, 1.0);
}}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 {out};
void main() {{
  {out} = vec4(v_color.rgb, 1.0);
}}''' + comment(holdout)
        attrs = [
            {'location': l0, 'size': 2, 'divisor': 0, 'kind': 'pos'},
            {'location': l1, 'size': 1, 'divisor': 0, 'kind': 'bias'},
            {'location': l2, 'size': 3, 'divisor': 0, 'kind': 'color'},
        ]
        return vs, fs, attrs, ''
    if template == 6:
        locs = rng.sample(range(16), 8)
        declarations = ''.join(f'layout(location = {locs[i]}) in vec2 a_{i};\n' for i in range(8))
        vs = f'''#version 300 es
precision highp float;
{declarations}out vec4 v_color;
void main() {{
  vec2 sum = a_0 + a_1 + a_2 + a_3 + a_4 + a_5 + a_6 + a_7;
  v_color = vec4(fract(sum.x * 0.25), fract(sum.y * 0.25),
                 fract(float(gl_InstanceID) * 0.125 + 0.125), 1.0);
  gl_Position = vec4((a_0.x + a_1.x) * 0.5 + float(gl_InstanceID) * 0.125 - 0.125,
                     (a_0.y + a_1.y) * 0.5, 0.0, 1.0);
}}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 {out};
void main() {{
  {out} = vec4(v_color.rgb, 1.0);
}}''' + comment(holdout)
        attrs = [
            {'location': locs[i], 'size': 2, 'divisor': 0, 'kind': 'pos' if i < 2 else 'color'}
            for i in range(8)
        ]
        return vs, fs, attrs, ''
    if template == 7:
        l0, l1, l2, l3 = rng.sample(range(16), 4)
        divisor = rng.choice([2, 3, 4, 5])
        mat = [rng.choice([-0.5, 0.0, 0.25, 0.5, 1.0]) for _ in range(4)]
        i2 = [rng.randint(-2, 2), rng.randint(-2, 2)]
        i3 = [rng.randint(-2, 2), rng.randint(-2, 2), rng.randint(-2, 2)]
        i4 = [rng.randint(-2, 2), rng.randint(-2, 2), rng.randint(-2, 2), rng.randint(-2, 2)]
        spec = (f'm2:u_mat={",".join(fmt(v) for v in mat)};'
                f'i2:u_i2={i2[0]},{i2[1]};'
                f'i3:u_i3={i3[0]},{i3[1]},{i3[2]};'
                f'i4:u_i4={i4[0]},{i4[1]},{i4[2]},{i4[3]}')
        vs = f'''#version 300 es
precision highp float;
layout(location = {l0}) in vec2 a_pos;
layout(location = {l1}) in vec4 a_color;
layout(location = {l2}) in vec4 a_tint;
layout(location = {l3}) in vec4 a_missing;
uniform mat2 u_mat;
uniform ivec2 u_i2;
uniform ivec3 u_i3;
uniform ivec4 u_i4;
out vec4 v_color;
void main() {{
  int k = u_i2.x + u_i3.y + u_i4.w;
  vec2 p = u_mat * a_pos;
  v_color = vec4(a_color.r * 0.5 + a_tint.g * 0.25 + a_missing.a * 0.25,
                 a_color.g * 0.5 + a_tint.b * 0.5,
                 float(k) * 0.125 + float(gl_InstanceID) * 0.0625, 1.0);
  gl_Position = vec4(p * 0.5 + vec2(float(gl_InstanceID) * 0.125 - 0.125, 0.0), 0.0, 1.0);
}}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 {out};
void main() {{
  {out} = vec4(v_color.rgb, 1.0);
}}''' + comment(holdout)
        attrs = [
            {'location': l0, 'size': 2, 'divisor': 0, 'kind': 'pos'},
            {'location': l1, 'size': 2, 'divisor': 0, 'kind': 'color'},
            {'location': l2, 'size': 4, 'divisor': divisor, 'kind': 'color'},
        ]
        return vs, fs, attrs, spec
    if template == 8:
        l0 = rng.randrange(16)
        vs = f'''#version 300 es
precision highp float;
layout(location = {l0}) in vec2 a_pos;
out vec4 v_color;
void main() {{
  v_color = vec4(a_pos.x * 0.5 + 0.5, a_pos.y * 0.5 + 0.5,
                 float(gl_InstanceID) * 0.125 + 0.125, 1.0);
  gl_Position = vec4(a_pos, 0.0, 1.0);
}}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 {out};
void main() {{
  {out} = vec4(v_color.rgb, 1.0);
}}''' + comment(holdout)
        attrs = [{'location': l0, 'size': 2, 'divisor': 0, 'kind': 'pos'}]
        return vs, fs, attrs, ''
    if template == 9:
        l0, l1 = rng.sample(range(16), 2)
        vs = f'''#version 300 es
precision highp float;
layout(location = {l0}) in vec2 a_pos;
layout(location = {l1}) in vec4 a_color;
uniform sampler2D u_s;
out vec4 v_color;
out vec4 v_tex;
void main() {{
  int bits = ((7 & 4) | (gl_InstanceID << 1)) ^ 3;
  int rem = (128 + bits) % 7;
  int shifted = (128 - rem) >> 2;
  int inv = ~(rem & 3);
  float f = float(bits + rem + shifted + (inv & 15)) * 0.0625;
  v_color = vec4(f, a_color.g, fract(float(__LINE__) + float(__VERSION__)), 1.0);
  v_tex = texture(u_s, a_color.rg + vec2(0.125));
  gl_Position = vec4(a_pos + vec2(float(gl_InstanceID) * 0.0625, 0.0), 0.0, 1.0);
}}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
in vec4 v_color;
in vec4 v_tex;
out vec4 {out};
void main() {{
  int csum = gl_MaxVertexAttribs + gl_MaxVertexUniformVectors
           + gl_MaxVertexOutputVectors + gl_MaxVertexTextureImageUnits
           + gl_MaxCombinedTextureImageUnits + gl_MaxTextureImageUnits
           + gl_MaxFragmentUniformVectors + gl_MaxFragmentInputVectors
           + gl_MaxDrawBuffers + gl_MinProgramTexelOffset + gl_MaxProgramTexelOffset;
  float k = float(gl_MaxDrawBuffers) / 8.0;
  float o = float(gl_MaxVertexOutputVectors) / 32.0;
  {out} = vec4(v_color.r * k, v_color.g * o,
               v_tex.r + float(csum & 255) / 512.0 + float(__VERSION__) / 300.0 * 0.0, 1.0);
}}''' + comment(holdout)
        attrs = [
            {'location': l0, 'size': 2, 'divisor': 0, 'kind': 'pos'},
            {'location': l1, 'size': 4, 'divisor': 0, 'kind': 'color'},
        ]
        return vs, fs, attrs, ''
    raise ValueError(f'unknown template {template}')


def sample_values(rng: random.Random, kind: str, size: int) -> list[float]:
    if kind == 'pos':
        return [rng.choice(POS_GRID) for _ in range(size)]
    return [rng.choice(QCOL) for _ in range(size)]


def pack_buffer(rng: random.Random, attrs, values, style: int):
    rows = len(values[0]) if values else 1
    if style == 0:
        sizes = [attr['size'] * 4 for attr in attrs]
        total_sizes = sum(sizes)
        valid_pads = [pad for pad in (0, 4, 8) if pad + total_sizes <= 64]
        pad = rng.choice(valid_pads or [0])
        total = pad + total_sizes
        trailing = 4 if total + 4 <= 64 and rng.randrange(2) else 0
        stride = total + trailing
        if stride > 64:
            raise ValueError('stride exceeds wire byte')
        order = list(range(len(attrs)))
        if rng.randrange(2):
            order.reverse()
        offsets = [0] * len(attrs)
        cursor = pad
        for index in order:
            offsets[index] = cursor
            cursor += sizes[index]
        buffer = bytearray(rows * stride)
        for ai, attr in enumerate(attrs):
            offset = offsets[ai]
            for row in range(rows):
                start = row * stride + offset
                buffer[start:start + attr['size'] * 4] = struct.pack(
                    f'<{attr["size"]}f', *values[ai][row])
        layouts = [(attr['location'], attr['size'], stride, offsets[ai], attr['divisor'])
                   for ai, attr in enumerate(attrs)]
        return layouts, bytes(buffer)
    buffer = bytearray()
    layouts = []
    for ai, attr in enumerate(attrs):
        if rng.randrange(2):
            buffer.extend(b'\0' * 4)
        offset = len(buffer)
        if offset > 255:
            raise ValueError('offset exceeds wire byte')
        spacing = attr['size'] * 4
        extra = 4 if spacing + 4 <= 64 and rng.randrange(2) else 0
        stride = spacing + extra
        wire_stride = 0 if extra == 0 and rng.randrange(2) == 0 else stride
        buffer.extend(b'\0' * (rows * stride))
        for row in range(rows):
            start = offset + row * stride
            buffer[start:start + spacing] = struct.pack(
                f'<{attr["size"]}f', *values[ai][row])
        layouts.append((attr['location'], attr['size'], wire_stride, offset, attr['divisor']))
    if rng.randrange(2):
        buffer.extend(b'\0' * 4)
    return layouts, bytes(buffer)


def make_request(read, clear, topology, instances, vertex_count, index_type, indices,
                 layouts, buffer, uniform_spec, vs, fs) -> bytes:
    assert 0 <= instances <= 255 and 0 <= vertex_count <= 255
    assert 0 <= topology <= 6 and index_type <= 1 and len(layouts) <= 8
    if not indices:
        index_type = 0
    data = bytearray([1, *read, *clear, instances, topology, vertex_count,
                      len(indices), index_type, len(layouts)])
    for layout in layouts:
        data.extend(layout)
    data.extend(struct.pack('<H', len(buffer)))
    data.extend(buffer)
    uniform_bytes = uniform_spec.encode('ascii')
    data.extend(struct.pack('<H', len(uniform_bytes)))
    data.extend(uniform_bytes)
    vs_bytes = vs.encode('ascii')
    data.extend(struct.pack('<H', len(vs_bytes)))
    data.extend(vs_bytes)
    fs_bytes = fs.encode('ascii')
    data.extend(struct.pack('<H', len(fs_bytes)))
    data.extend(fs_bytes)
    if indices:
        if index_type == 0:
            data.extend(bytes(indices))
        else:
            for index in indices:
                data.extend(struct.pack('<H', index))
    assert len(data) <= 4096, len(data)
    return bytes(data)


def build(rng: random.Random, holdout: bool, template: int, vertex_count: int, instances: int,
          topology: int, indices: list[int], index_type: int, read=None, clear=None,
          style=None, shader_override=None, layout_style=None) -> bytes:
    vs, fs, attrs, uniform_spec = program(template, rng, holdout)
    if shader_override is not None:
        vs, fs = shader_override
    sentinel = 255 if index_type == 0 else 65535
    max_used = max((index for index in indices if index != sentinel), default=0)
    rows = max(vertex_count, instances, max_used + 1 if indices else 1, 1)
    for attr in attrs:
        values = [sample_values(rng, attr['kind'], attr['size']) for _ in range(rows)]
        attr['values'] = values
    values = [attr['values'] for attr in attrs]
    if style is None:
        style = rng.randrange(2)
    if layout_style is not None:
        style = layout_style
    try:
        layouts, buffer = pack_buffer(rng, attrs, values, style)
    except ValueError:
        layouts, buffer = pack_buffer(rng, attrs, values, 0)
    if read is None:
        x = rng.randrange(16)
        y = rng.randrange(16)
        rw = rng.randint(1, 16 - x)
        rh = rng.randint(1, 16 - y)
        read = [x, y, rw, rh]
    if clear is None:
        clear = [rng.randrange(256) for _ in range(4)]
    return make_request(read, clear, topology, instances, vertex_count, index_type,
                        indices, layouts, buffer, uniform_spec, vs, fs)


def generate(rng: random.Random, holdout: bool, template: int | None = None) -> bytes:
    if template is None:
        template = rng.randrange(10)
    instances = rng.randrange(6)
    topology = rng.choice(list(TOPOLOGIES))
    if rng.randrange(2):
        vertex_count = rng.randint(3, 7)
        index_count = rng.randint(3, 12)
        indices = [rng.randrange(vertex_count) for _ in range(index_count)]
        index_type = rng.randrange(2)
        if rng.randrange(3) == 0:
            sentinel = 255 if index_type == 0 else 65535
            for _ in range(rng.randint(1, 2)):
                indices[rng.randrange(len(indices))] = sentinel
    else:
        vertex_count = rng.randint(1, 7)
        indices = []
        index_type = 0
    read = None
    if rng.randrange(2):
        read = [0, 0, 16, 16]
    return build(rng, holdout, template, vertex_count, instances, topology, indices,
                 index_type, read=read)


def malformed(rng: random.Random, holdout: bool, kind: int | None = None) -> bytes:
    if kind is None:
        kind = rng.randrange(20)
    if kind == 0:
        return bytes([2 if holdout else 9, 0, 0, 0])
    if kind == 1:
        request = bytearray(build(rng, holdout, rng.randrange(10), 6, 2, 4, [], 0))
        if holdout:
            request[1] = 15
            request[3] = 2
        else:
            request[3] = 0
        return bytes(request)
    if kind == 2:
        request = bytearray(build(rng, holdout, rng.randrange(10), 6, 2, 4, [], 0))
        request[10] = 7 if not holdout else 9
        return bytes(request)
    if kind == 3:
        request = bytearray(build(rng, holdout, rng.randrange(10), 4, 2, 4, [0, 1, 2, 0, 2, 4], 0))
        request[13] = 2
        return bytes(request)
    if kind == 4:
        request = bytearray(build(rng, holdout, 0, 6, 2, 4, [], 0))
        request[15 + 5] = request[15]
        return bytes(request)
    if kind == 5:
        request = bytearray(build(rng, holdout, 0, 6, 2, 4, [], 0))
        request[15 + 2] = 2
        return bytes(request)
    if kind == 6:
        request = build(rng, holdout, rng.randrange(10), 6, 2, 4, [], 0)
        return request[:-1]
    if kind == 7:
        bad_vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
out vec4 v_color;
void main() {{
  v_color = vec4(a_pos, 0.0, 1.0);
  gl_Position = vec4(a_pos, 0.0, 1.0);
}}''' + comment(holdout)
        bad_fs = f'''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 colorOut;
void main() {{ colorOut = missingSymbol; }}''' + comment(holdout)
        return build(rng, holdout, 0, 6, 2, 4, [], 0, shader_override=(bad_vs, bad_fs))
    if kind == 8:
        return build(rng, holdout, rng.randrange(10), 6, 2, 4, [], 0, read=[0, 0, 0, 16])
    if kind == 9:
        vs = ('#version 300 es\nprecision highp float;\nlayout(location = 0) in vec2 a_pos;\n'
              'void main(){gl_Position=vec4(a_pos,0.0,1.0);}' + comment(holdout))
        fs = ('#version 300 es\nprecision highp float;\nout vec4 colorOut;\n'
              'void main(){colorOut=vec4(1.0) }' + comment(holdout))
        return build(rng, holdout, 0, 6, 2, 4, [], 0, shader_override=(vs, fs))
    if kind == 10:
        vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
void main() {{ float layout = 0.25; gl_Position = vec4(a_pos, 0.0, 1.0); }}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{ colorOut = vec4(1.0, 0.0, 0.0, 1.0); }}''' + comment(holdout)
        return build(rng, holdout, 8, 6, 2, 4, [], 0, shader_override=(vs, fs))
    if kind == 11:
        vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
void main() {{ gl_Position = vec4(a_pos, 0.0, 1.0); }}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
uniform sampler2D s;
out vec4 colorOut;
void main() {{ colorOut = texture2D(s, vec2(0.5)); }}''' + comment(holdout)
        return build(rng, holdout, 8, 6, 2, 4, [], 0, shader_override=(vs, fs))
    if kind == 12:
        vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
void main() {{ gl_Position = vec4(a_pos, 0.0, 1.0); }}''' + comment(holdout)
        fs = f'''#version 300 es
out vec4 colorOut;
void main() {{ colorOut = vec4(1.0, 0.0, 0.0, 1.0); }}''' + comment(holdout)
        return build(rng, holdout, 8, 6, 2, 4, [], 0, shader_override=(vs, fs))
    if kind == 13:
        vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
void main() {{ gl_Position = vec4(a_pos, 0.0, 1.0); }}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
out vec4 gl_out;
void main() {{ gl_out = vec4(1.0, 0.0, 0.0, 1.0); }}''' + comment(holdout)
        return build(rng, holdout, 8, 6, 2, 4, [], 0, shader_override=(vs, fs))
    if kind == 14:
        vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
void main() {{ gl_Position = vec4(a_pos, 0.0, 1.0); }}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{ gl_FragColor = vec4(1.0); colorOut = vec4(0.0); }}''' + comment(holdout)
        return build(rng, holdout, 8, 6, 2, 4, [], 0, shader_override=(vs, fs))
    if kind == 15:
        vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
void main() {{ gl_Position = vec4(a_pos, 0.0, 1.0); }}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{ int m = 7; float bad = float(m) % 4.0; colorOut = vec4(bad); }}''' + comment(holdout)
        return build(rng, holdout, 8, 6, 2, 4, [], 0, shader_override=(vs, fs))
    if kind == 16:
        vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
layout(location = 0) in vec2 b_pos;
void main() {{ gl_Position = vec4(a_pos + b_pos, 0.0, 1.0); }}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{ colorOut = vec4(1.0, 0.0, 0.0, 1.0); }}''' + comment(holdout)
        return build(rng, holdout, 8, 6, 2, 4, [], 0, shader_override=(vs, fs))
    if kind == 17:
        vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
void main() {{ gl_Position = vec4(a_pos, 0.0, 1.0); }}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{ colorOut = vec4(float(gl_MaxVaryingVectors) / 32.0, 0.0, 0.0, 1.0); }}''' + comment(holdout)
        return build(rng, holdout, 8, 6, 2, 4, [], 0, shader_override=(vs, fs))
    if kind == 18:
        vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
void main() {{ float uint = 0.25; gl_Position = vec4(a_pos, 0.0, 1.0); }}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{ colorOut = vec4(1.0, 0.0, 0.0, 1.0); }}''' + comment(holdout)
        return build(rng, holdout, 8, 6, 2, 4, [], 0, shader_override=(vs, fs))
    if kind == 19:
        request = bytearray(build(rng, holdout, 8, 6, 2, 4, [], 0))
        request[-2] = 0xFF
        return bytes(request)
    raise ValueError(kind)


def restart_program(holdout: bool):
    vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
out vec4 v_color;
void main() {{
  v_color = vec4(a_pos.x * 0.25 + 0.5, a_pos.y * 0.25 + 0.5,
                 float(gl_InstanceID) * 0.125 + 0.125, 1.0);
  gl_Position = vec4(a_pos, 0.0, 1.0);
}}''' + comment(holdout)
    fs = f'''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 colorOut;
void main() {{ colorOut = vec4(v_color.rgb, 1.0); }}''' + comment(holdout)
    return vs, fs


def restart_request(holdout: bool, rows: list[tuple[float, float]], indices: list[int],
                    index_type: int, topology: int, instances: int = 1,
                    read=None, clear=None) -> bytes:
    vs, fs = restart_program(holdout)
    buffer = b''.join(struct.pack('<2f', *pos) for pos in rows)
    if read is None:
        read = [0, 0, 16, 16]
    if clear is None:
        clear = [17, 34, 51, 68] if not holdout else [68, 51, 34, 17]
    layout = [(0, 2, 8, 0, 0)]
    return make_request(read, clear, topology, instances, min(max(len(rows), 1), 255), index_type,
                        indices, layout, buffer, '', vs, fs)


def restart_cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    tri = [(-1.0, -1.0), (3.0, -1.0), (-1.0, 3.0)] if not holdout else [(1.0, 1.0), (-3.0, 1.0), (1.0, -3.0)]
    strip = [(-1.0, -1.0), (0.0, -1.0), (-1.0, 1.0), (0.0, 1.0),
             (0.0, -1.0), (1.0, -1.0), (0.0, 1.0), (1.0, 1.0)]
    line_points = [(-1.0, 0.0), (1.0, 0.0), (-1.0, 1.0)]
    point_rows = [(0.0625, 0.0625), (3.0, 3.0), (3.0, 3.0), (3.0, 3.0)]
    yield lane, 'restart-ubyte-triangles', restart_request(
        holdout, tri, [0, 1, 2, 255, 0, 1, 2], 0, 4, instances=2)
    yield lane, 'restart-ushort-triangles', restart_request(
        holdout, tri, [0, 1, 2, 65535, 0, 1, 2], 1, 4)
    yield lane, 'restart-ubyte-strip', restart_request(
        holdout, strip, [0, 1, 2, 3, 255, 4, 5, 6, 7], 0, 5)
    yield lane, 'restart-ushort-fan', restart_request(
        holdout, tri, [0, 1, 2, 65535, 0, 1, 2], 1, 6)
    yield lane, 'restart-ushort-points', restart_request(
        holdout, point_rows, [0, 1, 65535, 2, 3], 1, 0)
    yield lane, 'restart-ubyte-lines', restart_request(
        holdout, line_points, [0, 255, 1, 2], 0, 1)
    yield lane, 'restart-ubyte-loop', restart_request(
        holdout, line_points, [0, 1, 255, 0, 2], 0, 3)
    high_rows = [(2.0, 2.0)] * 303
    if holdout:
        high_rows[300] = (1.0, 1.0)
        high_rows[301] = (-3.0, 1.0)
        high_rows[302] = (1.0, -3.0)
    else:
        high_rows[300] = (-1.0, -1.0)
        high_rows[301] = (3.0, -1.0)
        high_rows[302] = (-1.0, 3.0)
    yield lane, 'restart-ushort-high-index', restart_request(
        holdout, high_rows, [300, 301, 302, 65535, 300, 301, 302], 1, 4,
        read=[0, 0, 16, 16])


def full_int_encode(expr: str) -> str:
    return (f'int v = {expr};\n'
            '  colorOut = vec4(float(v & 255) / 255.0, float((v >> 8) & 255) / 255.0,\n'
            '                  float((v >> 16) & 255) / 255.0, float((v >> 24) & 255) / 255.0);')


def edge_request(holdout: bool, body: str, extra: str = '', spec: str = '') -> bytes:
    vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
void main() {{ gl_Position = vec4(a_pos, 0.0, 1.0); }}''' + comment(holdout)
    fs = f'''#version 300 es
precision highp float;
{extra}
out vec4 colorOut;
void main() {{
  {body}
}}''' + comment(holdout)
    tri = [(-1.0, -1.0), (3.0, -1.0), (-1.0, 3.0)]
    buffer = b''.join(struct.pack('<2f', *pos) for pos in tri)
    clear = [17, 34, 51, 68] if not holdout else [68, 51, 34, 17]
    return make_request([0, 0, 16, 16], clear, 4, 1, 3, 0, [],
                        [(0, 2, 8, 0, 0)], buffer, spec, vs, fs)


INT_ENCODE = (
    'colorOut = vec4(float(v & 255) / 255.0, float((v >> 8) & 255) / 255.0,\n'
    '                  float((v >> 16) & 255) / 255.0, float((v >> 24) & 255) / 255.0);'
)


def integer_in_seam_cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    if holdout:
        bodies = [
            ('int-local-div-mod', 'int la=9; int lb=4; int v=(la/lb)*16 + (la%lb);'),
            ('int-local-negative-div', 'int la=-9; int lb=4; int v=la/lb;'),
            ('int-local-copy', 'int la=9; int la2=la; int lb=4; int v=(la2/lb)*16 + (la2%lb);'),
            ('int-vector-shift', 'ivec2 la=ivec2(8,16); ivec2 lc=ivec2(0,31); ivec2 t=la << lc; int v=t.x + t.y;'),
            ('int-vector-rshift', 'ivec2 la=ivec2(-16,8); ivec2 lc=ivec2(3,0); ivec2 t=la >> lc; int v=t.x*256 + t.y;'),
            ('int-vector-mod', 'ivec2 la=ivec2(15,25); ivec2 lb=ivec2(4,7); ivec2 t=la % lb; int v=t.x*256 + t.y;'),
            ('int-compound', 'int x=7; x/=4; x%=3; x<<=2; int v=x;'),
            ('int-vector-compound', 'ivec2 x=ivec2(15,25); x/=ivec2(4,7); x%=ivec2(3,5); int v=x.x*256 + x.y;'),
            ('int-constant', 'int v=(7 / 2) + ((7 % 2) << 4);'),
            ('int-vector-constant', 'ivec2 t=(ivec2(1,2) << ivec2(3,4)) + ivec2(8,9) / ivec2(2,3); int v=t.x*256 + t.y;'),
            ('int-loop-local', 'int v=0; for(int i=0;i<3;i++){ int la=8; int lc=2; v += la >> lc; }'),
        ]
    else:
        bodies = [
            ('int-local-div-mod', 'int la=7; int lb=4; int v=(la/lb)*16 + (la%lb);'),
            ('int-local-negative-div', 'int la=-7; int lb=4; int v=la/lb;'),
            ('int-local-copy', 'int la=7; int la2=la; int lb=4; int v=(la2/lb)*16 + (la2%lb);'),
            ('int-vector-shift', 'ivec2 la=ivec2(4,8); ivec2 lc=ivec2(1,30); ivec2 t=la << lc; int v=t.x + t.y;'),
            ('int-vector-rshift', 'ivec2 la=ivec2(-8,8); ivec2 lc=ivec2(1,31); ivec2 t=la >> lc; int v=t.x*256 + t.y;'),
            ('int-vector-mod', 'ivec2 la=ivec2(7,15); ivec2 lb=ivec2(4,4); ivec2 t=la % lb; int v=t.x*256 + t.y;'),
            ('int-compound', 'int x=15; x/=4; x%=2; x<<=3; int v=x;'),
            ('int-vector-compound', 'ivec2 x=ivec2(7,15); x/=ivec2(2,4); x%=ivec2(2,3); int v=x.x*256 + x.y;'),
            ('int-constant', 'int v=(9 / 4) + ((9 % 4) << 3);'),
            ('int-vector-constant', 'ivec2 t=(ivec2(2,4) >> ivec2(1,2)) + ivec2(9,17) % ivec2(4,5); int v=t.x*256 + t.y;'),
            ('int-loop-local', 'int v=0; for(int i=0;i<2;i++){ int la=12; int lc=1; v += la / 2 + (la % 5); }'),
        ]
    for label, body in bodies:
        yield lane, f'inseam-{label}', edge_request(holdout, body + '\n  ' + INT_ENCODE)


def integer_refusal_cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    if holdout:
        exprs = [
            ('div-zero', '(3 + 2) / 0'),
            ('mod-zero', '(3 + 2) % 0'),
            ('div-intmin-neg1', '(-2147483647 - 1) / (-1)'),
            ('mod-intmin-neg1', '(-2147483647 - 1) % (-1)'),
            ('mod-negative', '9 % (-4)'),
            ('shift-high', '2 << 32'),
            ('shift-negative', '2 >> (-2)'),
        ]
        vectors = [
            ('vector-div-zero', 'ivec2 t=ivec2(1,2) / ivec2(0,1); int v=t.x;'),
            ('vector-mod-negative', 'ivec2 t=ivec2(7,9) % ivec2(4,-4); int v=t.y;'),
        ]
    else:
        exprs = [
            ('div-zero', '1 / 0'),
            ('mod-zero', '1 % 0'),
            ('div-intmin-neg1', '(-2147483647 - 1) / (-1)'),
            ('mod-intmin-neg1', '(-2147483647 - 1) % (-1)'),
            ('mod-negative', '7 % (-4)'),
            ('shift-high', '1 << 32'),
            ('shift-negative', '1 >> (-1)'),
        ]
        vectors = [
            ('vector-div-zero', 'ivec2 t=ivec2(1,2) / ivec2(0,1); int v=t.x;'),
            ('vector-mod-negative', 'ivec2 t=ivec2(7,8) % ivec2(4,-4); int v=t.y;'),
        ]
    for label, expr in exprs:
        yield lane, f'refuse-{label}', edge_request(holdout, full_int_encode(expr))
    for label, body in vectors:
        yield lane, f'refuse-{label}', edge_request(holdout, body + '\n  ' + INT_ENCODE)
    uniform_bad = [
        ('runtime-uniform-div-zero', 'int v = u_a / u_b;', 'i1:u_a=7;i1:u_b=0'),
        ('runtime-uniform-mod-negative', 'int v = u_a % u_b;', 'i1:u_a=7;i1:u_b=-4'),
        ('runtime-uniform-shift-high', 'int v = u_a << u_b;', 'i1:u_a=1;i1:u_b=32'),
        ('runtime-uniform-compound-div', 'int x = u_a; x /= u_b; int v = x;', 'i1:u_a=7;i1:u_b=0'),
        ('runtime-uniform-vector-div', 'ivec2 t = ivec2(u_a, u_b) / ivec2(2, 0); int v = t.x;', 'i1:u_a=7;i1:u_b=8'),
        ('runtime-uniform-function-div', 'int v = u_a / u_b;', 'i1:u_a=7;i1:u_b=0'),
    ]
    for label, body, spec in uniform_bad:
        extra = 'uniform int u_a;\nuniform int u_b;'
        if label == 'runtime-uniform-function-div':
            fs = f'''#version 300 es
precision highp float;
{extra}
out vec4 colorOut;
int divi(int a, int b) {{ return a / b; }}
void main() {{ int v = divi(u_a, u_b); {INT_ENCODE} }}''' + comment(holdout)
            yield lane, f'refuse-{label}', shader_request(holdout, simple_vertex(holdout), fs, spec)
        else:
            yield lane, f'refuse-{label}', edge_request(holdout, body + '\n  ' + INT_ENCODE, extra, spec)
    compound_bad = [
        ('compound-const-shift', 'int x = 1; x <<= 32; int v = x;'),
        ('compound-const-div', 'int x = 1; x /= 0; int v = x;'),
        ('compound-const-mod', 'int x = 7; x %= (-4); int v = x;'),
        ('compound-const-vec-div', 'ivec2 x = ivec2(8, 9); x /= ivec2(2, 0); int v = x.x;'),
        ('ternary-const-dead', 'int v = true ? 3 : (1 / 0);'),
        ('shortcircuit-const-dead', 'int v = (1 + 1) + (false ? 0 : (1 / 0));'),
    ]
    for label, body in compound_bad:
        yield lane, f'refuse-{label}', edge_request(holdout, body + '\n  ' + INT_ENCODE)
    fs_dead = f'''#version 300 es
precision highp float;
out vec4 colorOut;
int dead() {{ return 1 / 0; }}
void main() {{ colorOut = vec4(1.0, 0.0, 0.0, 1.0); }}''' + comment(holdout)
    yield lane, 'refuse-function-unused-const', shader_request(holdout, simple_vertex(holdout), fs_dead)
    fs_call = f'''#version 300 es
precision highp float;
out vec4 colorOut;
int f() {{ return 1 / 0; }}
void main() {{ int v = f(); colorOut = vec4(float(v)); }}''' + comment(holdout)
    yield lane, 'refuse-function-called-const', shader_request(holdout, simple_vertex(holdout), fs_call)


def shader_request(holdout: bool, vs: str, fs: str, uniform_spec: str = '', clear=None) -> bytes:
    tri = [(-1.0, -1.0), (3.0, -1.0), (-1.0, 3.0)]
    buffer = b''.join(struct.pack('<2f', *pos) for pos in tri)
    if clear is None:
        clear = [17, 34, 51, 68] if not holdout else [68, 51, 34, 17]
    return make_request([0, 0, 16, 16], clear, 4, 1, 3, 0, [],
                        [(0, 2, 8, 0, 0)], buffer, uniform_spec, vs, fs)


def simple_vertex(holdout: bool) -> str:
    return f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
void main() {{ gl_Position = vec4(a_pos, 0.0, 1.0); }}''' + comment(holdout)


def uniform_cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    vs = simple_vertex(holdout)
    def fragment(body: str, extra: str = '') -> str:
        return f'''#version 300 es
precision highp float;
{extra}
out vec4 colorOut;
void main() {{ {body} }}''' + comment(holdout)
    malformed = [
        ('uniform-missing-f4-components', 'uniform vec4 u;', 'colorOut = u;', 'f4:u=0.5,1.0,2.0' if not holdout else 'f4:u=0.25,0.5'),
        ('uniform-missing-f2-components', 'uniform vec2 u;', 'colorOut = vec4(u, 0.0, 1.0);', 'f2:u=0.5' if not holdout else 'f2:u='),
        ('uniform-missing-i4-components', 'uniform ivec4 u;', 'colorOut = vec4(float(u.x), 0.0, 0.0, 1.0);', 'i4:u=1,2,3' if not holdout else 'i4:u=1'),
        ('uniform-extra-components', 'uniform vec2 u;', 'colorOut = vec4(u, 0.0, 1.0);', 'f2:u=1.0,2.0,3.0'),
        ('uniform-extra-equal', 'uniform vec4 u;', 'colorOut = u;', 'f4:u=1.0=2.0,0.0,0.0,1.0'),
        ('uniform-missing-equal', 'uniform vec4 u;', 'colorOut = u;', 'f4:u'),
        ('uniform-missing-colon', 'uniform vec4 u;', 'colorOut = u;', 'f4u=1.0,0.0,0.0,1.0'),
        ('uniform-bad-kind', 'uniform vec4 u;', 'colorOut = u;', 'z4:u=1.0,0.0,0.0,1.0'),
        ('uniform-m2-short', 'uniform mat2 u;', 'colorOut = vec4(u[0][0], 0.0, 0.0, 1.0);', 'm2:u=1.0,0.0,0.0'),
    ]
    for label, extra, body, spec in malformed:
        yield lane, label, shader_request(holdout, vs, fragment(body, extra), spec)
    mismatches = [
        ('uniform-kind-mismatch-f1-int', 'uniform int u;', 'colorOut = vec4(float(u), 0.0, 0.0, 1.0);', 'f1:u=1' if not holdout else 'f1:u=2'),
        ('uniform-kind-mismatch-i1-float', 'uniform float u;', 'colorOut = vec4(u, 0.0, 0.0, 1.0);', 'i1:u=1'),
        ('uniform-kind-mismatch-f4-vec2', 'uniform vec2 u;', 'colorOut = vec4(u, 0.0, 1.0);', 'f4:u=1,2,3,4'),
        ('uniform-kind-mismatch-m2-vec4', 'uniform vec4 u;', 'colorOut = u;', 'm2:u=1,0,0,1'),
    ]
    for label, extra, body, spec in mismatches:
        yield lane, label, shader_request(holdout, vs, fragment(body, extra), spec)
    body = ('colorOut = vec4((u.x == 0.5) ? 1.0 : 0.0, (u.y != u.y) ? 1.0 : 0.0, '
            '(u.z > 0.0) ? 1.0 : 0.0, 1.0);')
    yield lane, 'uniform-nonfinite-fragment', shader_request(
        holdout, vs, fragment(body, 'uniform vec4 u;'), 'f4:u=0.5,NaN,Infinity,1.0')


def float_seam_cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    vs = simple_vertex(holdout)
    fs_v = simple_vertex(holdout).replace('void main() { gl_Position = vec4(a_pos, 0.0, 1.0); }',
        'void main() { gl_Position = vec4(a_pos, 0.0, 1.0); }')
    body = 'colorOut = vec4(u, 0.0, 0.0, 1.0);'
    fs = f'''#version 300 es
precision highp float;
uniform float u;
out vec4 colorOut;
void main() {{ {body} }}''' + comment(holdout)
    negative = '-1.4e-45' if not holdout else '-2.8e-45'
    positive = '1.4e-45' if not holdout else '2.8e-45'
    yield lane, 'refuse-denormal-uniform-negative', shader_request(holdout, vs, fs, f'f1:u={negative}')
    yield lane, 'refuse-denormal-uniform-positive', shader_request(holdout, vs, fs, f'f1:u={positive}')
    clear = [17, 34, 51, 68] if not holdout else [68, 51, 34, 17]
    neg_buf = bytes([0x01, 0x00, 0x00, 0x80]) if not holdout else bytes([0x02, 0x00, 0x00, 0x80])
    pos_buf = bytes([0x01, 0x00, 0x00, 0x00]) if not holdout else bytes([0x02, 0x00, 0x00, 0x00])
    yield lane, 'refuse-denormal-attribute-negative', partial_request(holdout, 1, neg_buf, clear)
    yield lane, 'refuse-denormal-attribute-positive', partial_request(holdout, 1, pos_buf, clear)
    fs_sub = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{
  float x = {1.0 if not holdout else 2.0} / 3.4028234663852886e38;
  colorOut = vec4(x, 0.0, 0.0, 1.0);
}}''' + comment(holdout)
    yield lane, 'refuse-subnormal-result-constant', shader_request(holdout, vs, fs_sub)
    fs_lit = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{
  float x = {1.401298464324817e-45 if not holdout else 2.802596928649634e-45};
  colorOut = vec4(x, 0.0, 0.0, 1.0);
}}''' + comment(holdout)
    yield lane, 'refuse-subnormal-literal', shader_request(holdout, vs, fs_lit)


def near_float_cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    vs = simple_vertex(holdout)
    min_normal = '1.17549435e-38'
    fs_loop = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{
  float y = 0.0;
  for (float z = {min_normal}; z < 3.5e-38; z += {min_normal}) {{
    y = z * 1.0e38;
  }}
  colorOut = vec4(y / 255.0, 0.0, 0.0, 1.0);
}}''' + comment(holdout)
    yield lane, 'insem-float-loop-min-normal', shader_request(holdout, vs, fs_loop)
    fs_count = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{
  int n = 0;
  for (float z = {min_normal}; z > 0.0; z -= {min_normal}) {{ n++; }}
  colorOut = vec4(float(n) / 8.0, 0.0, 0.0, 1.0);
}}''' + comment(holdout)
    yield lane, 'insem-float-loop-min-normal-count', shader_request(holdout, vs, fs_count)
    vs_vary = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
layout(location = 1) in float a_val;
out float v_val;
void main() {{
  v_val = a_val;
  gl_Position = vec4(a_pos, 0.0, 1.0);
}}''' + comment(holdout)
    fs_vary = '''#version 300 es
precision highp float;
in float v_val;
out vec4 colorOut;
void main() {{ colorOut = vec4(v_val * 1.0e38 / 255.0, 0.0, 0.0, 1.0); }}''' + comment(holdout)
    import struct
    min_f = 1.17549435e-38
    buffer = struct.pack('<3f', -1.0, -1.0, min_f) + struct.pack('<3f', 3.0, -1.0, min_f) + struct.pack('<3f', -1.0, 3.0, min_f)
    yield lane, 'insem-float-varying-min-normal', make_request(
        [0, 0, 16, 16], [17, 34, 51, 68] if not holdout else [68, 51, 34, 17],
        4, 1, 3, 0, [], [(0, 2, 12, 0, 0), (1, 1, 12, 8, 0)],
        buffer, '', vs_vary, fs_vary)


def integer_boundary_cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    literal_cases = [
        ('shift-0', 'int v = 7 << 0;'),
        ('shift-31', 'int v = 3 << 31;'),
        ('shift-rshift-0-31', 'int v = ((8 >> 0) & 7) + (((-2147483647 - 1) >> 31) & 1);'),
        ('div-plus-one', 'int v = 2147483647 / 1;'),
        ('div-minus-one', 'int v = 2147483647 / (-1);'),
        ('div-intmin-one', 'int v = (-2147483647 - 1) / 1;'),
        ('mod-intmax-n', 'int v = 2147483647 % 97;'),
        ('mod-zero-dividend', 'int v = 0 % 7;'),
        ('local-div-minus-one', 'int la = 2147483647; int lb = -1; int v = la / lb;'),
        ('local-mod-intmax', 'int la = 2147483647; int lb = 97; int v = la % lb;'),
        ('vector-shift-bound', 'ivec2 la = ivec2(1, 1); ivec2 lc = ivec2(0, 31); ivec2 t = la << lc; int v = t.x + t.y;'),
        ('vector-div-bound', 'ivec2 la = ivec2(-2147483647 - 1, 7); ivec2 lb = ivec2(1, -1); ivec2 t = la / lb; int v = t.x + t.y;'),
        ('vector-mod-zero-dividend', 'ivec2 la = ivec2(0, 2147483647); ivec2 lb = ivec2(7, 97); ivec2 t = la % lb; int v = t.x * 256 + t.y;'),
    ]
    for label, stmt in literal_cases:
        yield lane, f'insem-boundary-{label}', edge_request(holdout, stmt + '\n  ' + INT_ENCODE)
    uniform_cases_list = [
        ('uniform-div-plus-one', 'int v = u_a / 1;', 'i1:u_a=-2147483648'),
        ('uniform-div-minus-one', 'int v = u_a / (-1);', 'i1:u_a=2147483647'),
        ('uniform-mod-intmax-n', 'int v = 2147483647 % u_b;', 'i1:u_b=97'),
        ('uniform-mod-zero-dividend', 'int v = 0 % u_b;', 'i1:u_b=7'),
        ('uniform-shift-0-31', 'int v = (u_a << 0) + (1 << 31);', 'i1:u_a=3'),
        ('uniform-local-compound', 'int x = u_a; x /= 1; x -= 1; int v = x;', 'i1:u_a=2147483647'),
    ]
    for label, stmt, spec in uniform_cases_list:
        yield lane, f'insem-boundary-{label}', edge_request(
            holdout, stmt + '\n  ' + INT_ENCODE, 'uniform int u_a;\nuniform int u_b;', spec)
    yield lane, 'insem-boundary-uniform-vector-mod', edge_request(
        holdout,
        'ivec2 t = u % ivec2(7, 97); int v = t.x * 256 + t.y;\n  ' + INT_ENCODE,
        'uniform ivec2 u;', 'i2:u=0,2147483647')


def clip_cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    fs = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{ colorOut = vec4(0.0, 1.0, 0.0, 1.0); }}''' + comment(holdout)
    vs_uniform = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
uniform vec4 u;
void main() {{ gl_Position = vec4(a_pos + u.xy, 0.0, 1.0); }}''' + comment(holdout)
    for label, spec in [('uniform-nan', 'f4:u=NaN,0.0,0.0,0.0'),
                        ('uniform-inf', 'f4:u=0.0,Infinity,0.0,0.0')]:
        yield lane, f'refuse-clip-{label}', shader_request(holdout, vs_uniform, fs, spec)
    import struct
    vs_pos = simple_vertex(holdout)
    for label, value in [('attribute-nan', float('nan')), ('attribute-inf', float('inf'))]:
        buffer = struct.pack('<6f', value, -1.0, 3.0, -1.0, -1.0, 3.0)
        yield lane, f'refuse-clip-{label}', make_request(
            [0, 0, 16, 16], [69, 34, 51, 68] if not holdout else [68, 51, 34, 18],
            4, 1, 3, 0, [], [(0, 2, 8, 0, 0)], buffer, '', vs_pos, fs)


def new_refusal_cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    vs = simple_vertex(holdout)
    fs_loop = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{
  int n = 0;
  for (float z = 2.0e-38; z > 0.0; z -= 1.5e-38) {{ n++; }}
  colorOut = vec4(float(n) / 4.0, 0.0, 0.0, 1.0);
}}''' + comment(holdout)
    yield lane, 'refuse-float-loop-step-subnormal', shader_request(holdout, vs, fs_loop)
    fs_loop_use = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{
  float y = 0.0;
  for (float z = 2.0e-38; z > 0.0; z -= 1.5e-38) {{ y = z * 1.0e38; }}
  colorOut = vec4(y / 255.0, 0.0, 0.0, 1.0);
}}''' + comment(holdout)
    yield lane, 'refuse-float-loop-step-subnormal-used', shader_request(holdout, vs, fs_loop_use)
    fs_loop_uniform = f'''#version 300 es
precision highp float;
uniform float u_step;
out vec4 colorOut;
void main() {{
  int n = 0;
  for (float z = 2.0e-38; z > 0.0; z += u_step) {{ n++; }}
  colorOut = vec4(float(n) / 4.0, 0.0, 0.0, 1.0);
}}''' + comment(holdout)
    yield lane, 'refuse-float-loop-step-uniform-subnormal', shader_request(
        holdout, vs, fs_loop_uniform, 'f1:u_step=-1.5e-38')
    import struct
    min_f = 1.17549435e-38
    buf_opp = struct.pack('<3f', -1.0, -1.0, min_f) + struct.pack('<3f', 3.0, -1.0, -min_f) + struct.pack('<3f', -1.0, 3.0, min_f)
    vs_vary = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
layout(location = 1) in float a_val;
out float v_val;
void main() {{
  v_val = a_val;
  gl_Position = vec4(a_pos, 0.0, 1.0);
}}''' + comment(holdout)
    for label, body in [
        ('cmp', 'colorOut = vec4((v_val > 0.0) ? 1.0 : 0.0, (v_val < 0.0) ? 1.0 : 0.0, (v_val == 0.0) ? 1.0 : 0.0, 1.0);'),
        ('scale', 'colorOut = vec4(v_val * 1.0e38 / 255.0, 0.0, 0.0, 1.0);'),
    ]:
        fs_vary = f'''#version 300 es
precision highp float;
in float v_val;
out vec4 colorOut;
void main() {{ {body} }}''' + comment(holdout)
        yield lane, f'refuse-float-varying-interp-subnormal-{label}', make_request(
            [0, 0, 16, 16], [9, 9, 9, 255] if not holdout else [255, 9, 9, 9],
            4, 1, 3, 0, [], [(0, 2, 12, 0, 0), (1, 1, 12, 8, 0)],
            buf_opp, '', vs_vary, fs_vary)
    fs_sub_vertex = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
layout(location = 1) in float a_val;
out vec4 v_color;
void main() {{
  float x = a_val * 0.5;
  v_color = vec4(x * 1.0e38, 0.0, 0.0, 1.0);
  gl_Position = vec4(a_pos, 0.0, 1.0);
}}''' + comment(holdout)
    fs_pass = f'''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 colorOut;
void main() {{ colorOut = v_color; }}''' + comment(holdout)
    buf_same = struct.pack('<3f', -1.0, -1.0, min_f) + struct.pack('<3f', 3.0, -1.0, min_f) + struct.pack('<3f', -1.0, 3.0, min_f)
    yield lane, 'refuse-float-vertex-output-subnormal', make_request(
        [0, 0, 16, 16], [17, 34, 51, 68] if not holdout else [68, 51, 34, 17],
        4, 1, 3, 0, [], [(0, 2, 12, 0, 0), (1, 1, 12, 8, 0)],
        buf_same, '', fs_sub_vertex, fs_pass)


def source_form_cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    body_fs = '''precision highp float;
out vec4 colorOut;
void main() { colorOut = vec4(0.75, 0.5, 0.25, 1.0); }''' + comment(holdout)
    vs = simple_vertex(holdout)
    version_forms = [
        ('version-trailing-space', '#version 300 es   \t' if not holdout else '#version 300 es\t  '),
        ('version-line-comment', '#version 300 es // trailing' if not holdout else '#version 300 es // holdout'),
        ('version-block-comment', '#version 300 es /* trailing */' if not holdout else '#version 300 es/*h*/'),
        ('version-leading-space', ' \t#version 300 es' if not holdout else '\t #version 300 es'),
        ('version-formfeed-vtab', '\f#version 300 es' if not holdout else '\v#version 300 es'),
        ('version-hex', '#version 0x12c es' if not holdout else '#version 0X12C es'),
    ]
    for label, version in version_forms:
        yield lane, label, shader_request(holdout, vs, version + '\n' + body_fs)
    fs_block = f'''#version 300 es
/*
#define NOT_A_DIRECTIVE 1
#error not a directive
*/
precision highp float;
out vec4 colorOut;
void main() {{ colorOut = vec4(0.5, 0.25, 0.125, 1.0); }}''' + comment(holdout)
    yield lane, 'block-comment-hash', shader_request(holdout, vs, fs_block)
    fs_cont = f'''#version 300 es
precision highp float;
out vec4 colorOut;
// \\
void main() {{ colorOut = vec4(1.0, 0.0, 0.0, 1.0); }}''' + comment(holdout)
    yield lane, 'refuse-line-continuation', shader_request(holdout, vs, fs_cont)
    fs_cont_block = f'''#version 300 es
precision highp float;
/* comment \\
   continued */
out vec4 colorOut;
void main() {{ colorOut = vec4(0.25, 0.5, 0.75, 1.0); }}''' + comment(holdout)
    yield lane, 'refuse-line-continuation-block-comment', shader_request(holdout, vs, fs_cont_block)
    fs_cont_lines = f'''#version 300 es
precision highp float;
// first \\
// second
out vec4 colorOut;
void main() {{ colorOut = vec4(0.25, 0.5, 0.75, 1.0); }}''' + comment(holdout)
    yield lane, 'refuse-line-continuation-line-comments', shader_request(holdout, vs, fs_cont_lines)
    aliases = [
        ('alias-mat2x2', 'mat2x2', 'vec4(m[0][0], m[1][1], 0.0, 1.0)'),
        ('alias-mat3x3', 'mat3x3', 'vec4(m[0][0], m[1][1], m[2][2], 1.0)'),
        ('alias-mat4x4', 'mat4x4', 'vec4(m[0][0], m[1][1], m[3][3], 1.0)'),
    ]
    for label, ty, output in aliases:
        fs = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{ {ty} m = {ty}(1.0); colorOut = {output}; }}''' + comment(holdout)
        yield lane, label, shader_request(holdout, vs, fs)
    fs_tex = f'''#version 300 es
precision highp float;
uniform sampler2D s;
out vec4 colorOut;
vec4 texture(sampler2D ts, vec2 uv) {{ return vec4(0.25, 0.5, 0.75, 1.0); }}
void main() {{ colorOut = texture(s, vec2(0.5)); }}''' + comment(holdout)
    yield lane, 'user-texture-redefine', shader_request(holdout, vs, fs_tex)
    fs_tex2 = f'''#version 300 es
precision highp float;
uniform sampler2D s;
out vec4 colorOut;
vec4 texture(sampler2D ts, vec2 uv, float bias) {{ return vec4(0.75, 0.5, 0.25, 1.0); }}
void main() {{ colorOut = texture(s, vec2(0.25), 1.5); }}''' + comment(holdout)
    yield lane, 'user-texture-redefine-bias', shader_request(holdout, vs, fs_tex2)


def partial_program(size: int, holdout: bool) -> tuple[str, str]:
    letters = ['x', 'y', 'z', 'w']
    channels = []
    for i in range(4):
        if i < size:
            comp = 's' if size == 1 else f's.{letters[i]}'
            channels.append(f'({comp} > 0.0 ? 1.0 : 0.0)')
        else:
            channels.append('0.0')
    vtype = {1: 'float', 2: 'vec2', 3: 'vec3', 4: 'vec4'}[size]
    vs = f'''#version 300 es
precision highp float;
layout(location = 0) in {vtype} a_v;
out vec4 v_color;
void main() {{
  {vtype} s = a_v * 1.0e38;
  v_color = vec4({', '.join(channels)});
  gl_Position = vec4(-0.9375, -0.9375, 0.0, 1.0);
  gl_PointSize = 1.0;
}}''' + comment(holdout)
    fs = f'''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 colorOut;
void main() {{ colorOut = v_color; }}''' + comment(holdout)
    return vs, fs


def partial_request(holdout: bool, size: int, buffer: bytes, clear) -> bytes:
    vs, fs = partial_program(size, holdout)
    return make_request([0, 0, 16, 16], clear, 0, 1, 1, 0, [],
                        [(0, size, size * 4, 0, 0)], buffer, '', vs, fs)


def partial_cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    if holdout:
        clear = [68, 51, 34, 17]
        cases = [
            ('len1-size1-zero', 1, bytes([0x00])),
            ('len2-size1-zero', 1, bytes([0x00, 0x00])),
            ('len3-size1-normal', 1, bytes([0x00, 0x00, 0xc0])),
            ('len4-size1', 1, bytes([0x00, 0x00, 0x80, 0x3e])),
            ('len5-size2', 2, bytes([0x00, 0x00, 0x80, 0x3e, 0x00])),
            ('len6-size2', 2, bytes([0x00, 0x00, 0x80, 0x3e, 0x00, 0x00])),
            ('len7-size2-normal', 2, bytes([0x00, 0x00, 0x80, 0x3e, 0x00, 0x00, 0xc0])),
            ('len7-size4-normal', 4, bytes([0x00, 0x00, 0x80, 0x3e, 0x00, 0x00, 0xc0])),
        ]
    else:
        clear = [17, 34, 51, 68]
        cases = [
            ('len1-size1-zero', 1, bytes([0x00])),
            ('len2-size1-zero', 1, bytes([0x00, 0x00])),
            ('len3-size1-normal', 1, bytes([0x00, 0x00, 0x80])),
            ('len4-size1', 1, bytes([0x00, 0x00, 0x80, 0x3f])),
            ('len5-size2', 2, bytes([0x00, 0x00, 0x80, 0x3f, 0x00])),
            ('len6-size2', 2, bytes([0x00, 0x00, 0x80, 0x3f, 0x00, 0x00])),
            ('len7-size2-normal', 2, bytes([0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x80])),
            ('len7-size4-normal', 4, bytes([0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x80])),
        ]
    for label, size, buffer in cases:
        yield lane, f'partial-{label}', partial_request(holdout, size, buffer, clear)


def extended_seam_cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    vs_simple = simple_vertex(holdout)
    min_normal = '1.17549435e-38'
    factor = '1.0e-14' if not holdout else '1.5e-14'
    tri = [(-1.0, -1.0), (3.0, -1.0), (-1.0, 3.0)]
    tri_buffer = b''.join(struct.pack('<2f', *pos) for pos in tri)
    clear = [17, 34, 51, 68] if not holdout else [68, 51, 34, 17]

    def fragment_case(label, body, extra='', spec=''):
        fs = f'''#version 300 es
precision highp float;
{extra}
out vec4 colorOut;
void main() {{
  {body}
}}''' + comment(holdout)
        yield lane, label, shader_request(holdout, vs_simple, fs, spec)

    yield from fragment_case(
        'refuse-normal-subnormal-fragment-uniform-chain',
        'float x = u_a * u_b * u_c; colorOut = vec4(x, 0.0, 0.0, 1.0);',
        'uniform float u_a;\nuniform float u_b;\nuniform float u_c;',
        f'f1:u_a={factor};f1:u_b={factor};f1:u_c={factor}')
    yield from fragment_case(
        'refuse-normal-subnormal-fragment-const-chain',
        f'float x = {factor}; x *= {factor}; x *= {factor}; colorOut = vec4(x, 0.0, 0.0, 1.0);')
    yield from fragment_case(
        'refuse-normal-subnormal-fragment-loop',
        f'float x = 1.0; for (int i = 0; i < 3; i++) {{ x *= {factor}; }} colorOut = vec4(x, 0.0, 0.0, 1.0);')
    yield from fragment_case(
        'refuse-normal-subnormal-fragment-function',
        f'float f(float a) {{ return a * {factor} * {factor}; }} float x = f({factor}); colorOut = vec4(x, 0.0, 0.0, 1.0);')
    yield from fragment_case(
        'refuse-normal-subnormal-fragment-vector',
        f'vec4 v = vec4({factor}) * {factor} * {factor}; colorOut = v;')
    yield from fragment_case(
        'refuse-normal-subnormal-fragment-array',
        f'float a[3]; a[0] = {factor}; a[1] = {factor}; a[2] = {factor}; float x = a[0] * a[1] * a[2]; colorOut = vec4(x, 0.0, 0.0, 1.0);')
    yield from fragment_case(
        'refuse-normal-subnormal-fragment-out-param',
        f'void f(out float o, float a) {{ o = a * {factor} * {factor}; }} float y = 0.0; f(y, {factor}); colorOut = vec4(y, 0.0, 0.0, 1.0);')

    def vertex_case(label, vs_body, extra='', spec='', layouts=None, buffer=None):
        vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
{extra}
out float v_x;
void main() {{
  {vs_body}
  gl_Position = vec4(a_pos, 0.0, 1.0);
}}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
in float v_x;
out vec4 colorOut;
void main() {{ colorOut = vec4(v_x, 0.0, 0.0, 1.0); }}''' + comment(holdout)
        if layouts is None:
            layouts = [(0, 2, 8, 0, 0)]
        if buffer is None:
            buffer = tri_buffer
        yield lane, label, make_request([0, 0, 16, 16], clear, 4, 1, 3, 0, [],
                                        layouts, buffer, spec, vs, fs)

    yield from vertex_case(
        'refuse-normal-subnormal-vertex-varying-uniform-chain',
        f'float x = u_a * {factor} * {factor}; v_x = x;',
        'uniform float u_a;', f'f1:u_a={factor}')
    yield from vertex_case(
        'refuse-normal-subnormal-vertex-varying-loop',
        f'float x = 1.0; for (int i = 0; i < 3; i++) {{ x *= {factor}; }} v_x = x;')
    yield from vertex_case(
        'refuse-normal-subnormal-vertex-varying-attribute-chain',
        f'float x = a_val * {factor} * {factor}; v_x = x;',
        'layout(location = 1) in float a_val;', f'',
        [(0, 2, 12, 0, 0), (1, 1, 12, 8, 0)],
        b''.join(struct.pack('<3f', *row) for row in
                 [(-1.0, -1.0, 1.0e-14 if not holdout else 1.5e-14),
                  (3.0, -1.0, 1.0e-14 if not holdout else 1.5e-14),
                  (-1.0, 3.0, 1.0e-14 if not holdout else 1.5e-14)]))
    yield from vertex_case(
        'refuse-normal-subnormal-vertex-varying-vector',
        f'vec2 v = vec2({factor}) * {factor} * {factor}; v_x = v.x;')

    struct_cases = [
        ('refuse-struct-const-constructor',
         f'struct S {{ float x; }}; S s = S({min_normal} * 0.5); colorOut = vec4(s.x, 0.0, 0.0, 1.0);', '', ''),
        ('refuse-struct-runtime-field',
         'struct S { float x; }; S s; s.x = u * 0.5; colorOut = vec4(s.x, 0.0, 0.0, 1.0);',
         'uniform float u;', f'f1:u={min_normal}'),
        ('refuse-struct-nested-constructor',
         'struct A { float y; }; struct S { A a; vec2 v; }; S s = S(A(u * 0.5), vec2(1.0)); colorOut = vec4(s.a.y, 0.0, 0.0, 1.0);',
         'struct A { float y; };\nstruct S { A a; vec2 v; };\nuniform float u;', f'f1:u={min_normal}'),
        ('refuse-struct-nested-field-write',
         'struct A { float y; }; struct S { A a; vec2 v; }; S s; s.a.y = u * 0.5; colorOut = vec4(s.a.y, 0.0, 0.0, 1.0);',
         'struct A { float y; };\nstruct S { A a; vec2 v; };\nuniform float u;', f'f1:u={min_normal}'),
        ('refuse-struct-out-param',
         'struct S { float x; }; void f(out S o, float v) { o.x = v * 0.5; } S s; f(s, u); colorOut = vec4(s.x, 0.0, 0.0, 1.0);',
         'struct S { float x; };\nuniform float u;', f'f1:u={min_normal}'),
        ('refuse-struct-return',
         'struct S { float x; }; S f(float v) { S s; s.x = v * 0.5; return s; } colorOut = vec4(f(u).x, 0.0, 0.0, 1.0);',
         'struct S { float x; };\nuniform float u;', f'f1:u={min_normal}'),
        ('refuse-struct-array-field',
         'struct S { float a[2]; }; S s; s.a[1] = u * 0.5; colorOut = vec4(s.a[1], 0.0, 0.0, 1.0);',
         'struct S { float a[2]; };\nuniform float u;', f'f1:u={min_normal}'),
        ('refuse-struct-normal-range-chain-field',
         'struct S { float x; }; S s; s.x = u_a * u_b * u_c; colorOut = vec4(s.x, 0.0, 0.0, 1.0);',
         'struct S { float x; };\nuniform float u_a;\nuniform float u_b;\nuniform float u_c;',
         f'f1:u_a={factor};f1:u_b={factor};f1:u_c={factor}'),
        ('refuse-struct-swizzle-write',
         'struct S { vec2 v; }; S s; s.v.y = u * 0.5; colorOut = vec4(s.v, 0.0, 1.0);',
         'struct S { vec2 v; };\nuniform float u;', f'f1:u={min_normal}'),
    ]
    for label, body, extra, spec in struct_cases:
        yield from fragment_case(label, body, extra, spec)

    def clip_case(label, expr, extra='', spec=''):
        vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
{extra}
void main() {{
  gl_Position = vec4({expr}, a_pos.y, 0.0, 1.0);
}}''' + comment(holdout)
        fs = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{ colorOut = vec4(0.0, 1.0, 0.0, 1.0); }}''' + comment(holdout)
        return shader_request(holdout, vs, fs, spec)

    yield lane, 'insem-const-fold-clip-sqrt', clip_case(
        'x', 'sqrt(-1.0)' if not holdout else 'sqrt(-2.0)')
    yield lane, 'insem-const-fold-clip-asin', clip_case(
        'x', 'asin(2.0)' if not holdout else 'asin(-2.0)')
    yield lane, 'insem-const-fold-clip-acos', clip_case(
        'x', 'acos(2.0)' if not holdout else 'acos(-2.0)')
    yield lane, 'refuse-nonfinite-clip-builtin-log-uniform', clip_case(
        'x', 'log(u)', 'uniform float u;', 'f1:u=Infinity')
    yield lane, 'refuse-nonfinite-clip-builtin-log2-uniform', clip_case(
        'x', 'log2(u)', 'uniform float u;', 'f1:u=Infinity')
    yield lane, 'refuse-nonfinite-clip-builtin-sqrt-uniform', clip_case(
        'x', 'sqrt(u)', 'uniform float u;', 'f1:u=-1.0' if not holdout else 'f1:u=-2.0')
    yield lane, 'refuse-nonfinite-clip-builtin-asin-uniform', clip_case(
        'x', 'asin(u)', 'uniform float u;', 'f1:u=2.0' if not holdout else 'f1:u=-2.0')
    yield lane, 'refuse-nonfinite-clip-builtin-pow-overflow', clip_case(
        'x', 'pow(1.0e20, 2.0)' if not holdout else 'pow(u, 2.0)',
        '' if not holdout else 'uniform float u;', '' if not holdout else 'f1:u=Infinity')
    yield lane, 'insem-const-fold-clip-invsqrt-zero', clip_case(
        'x', 'inversesqrt(0.0)' if not holdout else 'inversesqrt(u)',
        '' if not holdout else 'uniform float u;', '' if not holdout else 'f1:u=0.0')
    yield lane, 'refuse-nonfinite-clip-overflow-const', clip_case(
        'x', '1.0e14 * 1.0e14 * 1.0e14 * 1.0e14' if not holdout else '1.0e20 * 2.0e20 * 3.0e20')
    yield lane, 'refuse-nonfinite-clip-overflow-uniform', clip_case(
        'x', 'u * u', 'uniform float u;', 'f1:u=1.0e20' if not holdout else 'f1:u=2.0e20')
    yield lane, 'refuse-nonfinite-clip-overflow-exp', clip_case(
        'x', 'exp(100.0)' if not holdout else 'exp2(200.0)')
    yield lane, 'refuse-nonfinite-clip-overflow-loop', clip_case(
        'x', 'loopy()',
        'float loopy() { float x = 1.0; for (int i = 0; i < 3; i++) { x *= 1.0e14; } return x; }')
    yield lane, 'refuse-nonfinite-clip-loop-double', clip_case(
        'x', 'loopy()',
        'float loopy() { float x = 1.0; for (int i = 0; i < 130; i++) { x *= 2.0; } return x; }')
    yield lane, 'refuse-nonfinite-clip-loop-add', clip_case(
        'x', 'loopy()',
        'float loopy() { float x = 3.0e38; for (int i = 0; i < 2; i++) { x += 1.0e38; } return x; }')



def round7_cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    vs = simple_vertex(holdout)

    def fragment(body: str, extra: str = '') -> str:
        return f'''#version 300 es
precision highp float;
{extra}
out vec4 colorOut;
void main() {{
  {body}
}}''' + comment(holdout)

    def frag(label: str, body: str, extra: str = '', spec: str = '') -> Iterator[tuple[str, str, bytes]]:
        yield lane, label, shader_request(holdout, vs, fragment(body, extra), spec)

    # 1. Constant folding of domain-edge builtins agrees with Hydrogen's translator.
    const_edges = [
        ('const-fold-invsqrt-zero', 'inversesqrt(0.0)', 'inversesqrt(-0.0)'),
        ('const-fold-log2-negative', 'log2(-2.0) * 0.25', 'log2(-4.0) * 0.25'),
        ('const-fold-log-negative', 'log(-2.0) * 0.25', 'log(-4.0) * 0.25'),
        ('const-fold-pow-negative-odd', 'pow(-2.0, 3.0) * 0.125', 'pow(-3.0, 3.0) * 0.0625'),
        ('const-fold-pow-zero-negative', 'pow(0.0, -1.0) * 0.25', 'pow(-0.0, -2.0) * 0.25'),
        ('const-fold-asin-out-of-range', 'asin(2.0) * 0.5', 'asin(-2.0) * 0.5'),
        ('const-fold-acos-out-of-range', 'acos(2.0) * 0.5', 'acos(-2.0) * 0.5'),
        ('const-fold-sqrt-negative', 'sqrt(-1.0) * 0.5', 'sqrt(-4.0) * 0.25'),
        ('const-fold-atan2-zero', 'atan(0.0, 0.0) * 0.5', 'atan(-0.0, 0.0) * 0.5'),
        ('const-fold-mod-zero-divisor', 'mod(1.0, 0.0) * 0.5', 'mod(-1.0, 0.0) * 0.5'),
        ('const-fold-normalize-zero', 'normalize(vec2(0.0)).x * 0.5', 'normalize(vec3(0.0)).y * 0.5'),
        ('const-fold-vector-pow-edge', 'pow(vec2(-2.0, 0.0), vec2(3.0, -1.0)).x', 'pow(vec2(0.0, -2.0), vec2(-1.0, 3.0)).y'),
    ]
    for label, seen_expr, hold_expr in const_edges:
        expr = hold_expr if holdout else seen_expr
        yield from frag(label, f'colorOut = vec4({expr}, 0.0, 0.0, 1.0);')

    partial_edges = [
        ('const-fold-clamp-partial',
         'clamp(0.5, 0.8, u)', 'clamp(0.2, 0.7, u)',
         'uniform float u;', 'f1:u=0.2' if not holdout else 'f1:u=0.5'),
        ('const-fold-local-log2',
         'float a = -2.0; log2(a) * 0.25', 'float a = -4.0; log2(a) * 0.25',
         '', ''),
        ('const-fold-local-clamp',
         'float a = 0.5; float b = 0.8; clamp(a, b, u)', 'float a = 0.2; float b = 0.7; clamp(a, b, u)',
         'uniform float u;', 'f1:u=0.2' if not holdout else 'f1:u=0.5'),
        ('const-fold-local-branch-log2',
         'float a = -2.0; if (u > 0.0) a = -2.0; else a = -2.0; log2(a) * 0.25',
         'float a = -4.0; if (u > 0.0) a = -4.0; else a = -4.0; log2(a) * 0.25',
         'uniform float u;', 'f1:u=1.0'),
        ('const-fold-mix-alpha-one',
         'mix(u, 7.0, 1.0)', 'mix(u, 5.0, 1.0)',
         'uniform float u;', 'f1:u=1.0e20'),
        ('const-fold-mix-alpha-zero',
         'mix(u, -3.4028234e38, 0.0)', 'mix(u, 3.4028234e38, 0.0)',
         'uniform float u;', 'f1:u=3.4028234e38' if not holdout else 'f1:u=-3.4028234e38'),
        ('insem-float-mod-subnormal-intermediate',
         'mod(u, v)', 'mod(u, v)',
         'uniform float u;\nuniform float v;',
         ('f1:u=1.0;f1:v=-3.4028234e38' if not holdout else 'f1:u=0.5;f1:v=-3.4028234e38')),
    ]
    for label, seen_body, hold_body, extra, spec in partial_edges:
        body = hold_body if holdout else seen_body
        yield from frag(label, f'colorOut = vec4({body}, 0.0, 0.0, 1.0);', extra, spec)

    # 2. Static refusal sites mirrored by the guard.
    static_cases = [
        ('refuse-static-loop-bound-uniform',
         'int n = 0; for (int i = 0; i < u; i++) { n++; } colorOut = vec4(float(n) / 16.0, 0.0, 0.0, 1.0);',
         'uniform int u;', 'i1:u=3' if not holdout else 'i1:u=4'),
        ('refuse-static-loop-bound-local',
         'int b = 3; int n = 0; for (int i = 0; i < b; i++) { n++; } colorOut = vec4(float(n) / 16.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-loop-bound-logical',
         'int n = 0; for (int i = 0; i < 3 && u > 0; i++) { n++; } colorOut = vec4(float(n) / 16.0, 0.0, 0.0, 1.0);',
         'uniform int u;', 'i1:u=1'),
        ('refuse-static-loop-step-uniform',
         'int n = 0; for (int i = 0; i < 3; i += u) { n++; } colorOut = vec4(float(n) / 16.0, 0.0, 0.0, 1.0);',
         'uniform int u;', 'i1:u=1'),
        ('refuse-static-loop-init-uniform',
         'int n = 0; for (int i = u; i < 3; i++) { n++; } colorOut = vec4(float(n) / 16.0, 0.0, 0.0, 1.0);',
         'uniform int u;', 'i1:u=0'),
        ('refuse-static-loop-index-assign',
         'int n = 0; for (int i = 0; i < 3; i++) { i = 1; n++; } colorOut = vec4(float(n) / 16.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-loop-index-compound',
         'int n = 0; for (int i = 0; i < 3; i++) { i += 1; n++; } colorOut = vec4(float(n) / 16.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-for-init-not-decl',
         'int i = 0; for (i = 0; i < 3; i++) { } colorOut = vec4(1.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-for-multi-declarator',
         'for (int i = 0, j = 0; i < 3; i++) { } colorOut = vec4(1.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-for-empty-cond',
         'for (; ; ) { break; } colorOut = vec4(1.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-for-empty-step',
         'for (int i = 0; i < 3; ) { } colorOut = vec4(1.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-while',
         'int n = 0; while (n < 3) { n++; } colorOut = vec4(1.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-do-while',
         'int n = 0; do { n++; } while (n < 3); colorOut = vec4(1.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-for-bool-index',
         'for (bool b = false; b; b = false) { } colorOut = vec4(1.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-array-dynamic-uniform-index',
         'float a[3]; a[0] = 1.0; a[1] = 2.0; a[2] = 3.0; colorOut = vec4(a[u], 0.0, 0.0, 1.0);',
         'uniform int u;', 'i1:u=2' if not holdout else 'i1:u=1'),
        ('refuse-static-array-dynamic-local-index',
         'int i = 1; float a[3]; a[0] = 1.0; a[1] = 2.0; a[2] = 3.0; colorOut = vec4(a[i], 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-vector-dynamic-uniform-index',
         'vec3 v = vec3(1.0, 2.0, 3.0); colorOut = vec4(v[u], 0.0, 0.0, 1.0);',
         'uniform int u;', 'i1:u=2'),
        ('refuse-static-matrix-dynamic-uniform-index',
         'mat2 m = mat2(1.0, 2.0, 3.0, 4.0); colorOut = vec4(m[u][0], 0.0, 0.0, 1.0);',
         'uniform int u;', 'i1:u=1'),
        ('refuse-static-array-index-out-of-range',
         'float a[2]; a[0] = 1.0; colorOut = vec4(a[2], 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-array-index-negative',
         'float a[2]; a[0] = 1.0; colorOut = vec4(a[-1], 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-vector-index-out-of-range',
         'vec2 v = vec2(1.0); colorOut = vec4(v[2], 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-const-no-init',
         'const float k; colorOut = vec4(k, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-const-nonconst-init',
         'const float k = u; colorOut = vec4(k, 0.0, 0.0, 1.0);',
         'uniform float u;', 'f1:u=1.0'),
        ('refuse-static-array-initializer',
         'float a[2] = float[2](1.0, 2.0); colorOut = vec4(a[0], 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-array-size-zero',
         'float a[0]; colorOut = vec4(1.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-local-sampler',
         'sampler2D s; colorOut = vec4(1.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-assign-const',
         'const int k = 1; k = 2; colorOut = vec4(float(k), 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-assign-uniform',
         'u = 2; colorOut = vec4(float(u), 0.0, 0.0, 1.0);',
         'uniform int u;', 'i1:u=1'),
        ('refuse-static-assign-literal',
         'int x = 1; 1 = x; colorOut = vec4(float(x), 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-assign-ternary-dynamic',
         'int x = 1; (u > 0 ? x : 1) = 2; colorOut = vec4(float(x), 0.0, 0.0, 1.0);',
         'uniform int u;', 'i1:u=1'),
        ('refuse-static-compound-int-float',
         'int x = 1; x += 1.0; colorOut = vec4(float(x), 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-assign-vec-float',
         'vec2 v = vec2(1.0); v = 1.0; colorOut = vec4(v, 0.0, 1.0);',
         '', ''),
        ('refuse-static-decl-float-int',
         'float x = 1; colorOut = vec4(x, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-decl-int-float',
         'int x = 1.0; colorOut = vec4(float(x), 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-decl-vec-scalar',
         'vec2 v = 1.0; colorOut = vec4(v, 0.0, 1.0);',
         '', ''),
        ('refuse-static-float-modulo',
         'colorOut = vec4(1.0 % 2.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-float-bitwise',
         'colorOut = vec4(1.0 & 2.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-compound-mod-assign-float',
         'float x = 1.0; x %= 2.0; colorOut = vec4(x, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-ctor-empty',
         'vec2 v = vec2(); colorOut = vec4(v, 0.0, 1.0);',
         '', ''),
        ('refuse-static-ctor-too-few',
         'vec2 v = vec2(vec3(1.0)); colorOut = vec4(v, 0.0, 1.0);',
         '', ''),
        ('refuse-static-ctor-too-many',
         'vec2 v = vec2(1.0, 2.0, 3.0); colorOut = vec4(v, 0.0, 1.0);',
         '', ''),
        ('refuse-static-mat-ctor-mixed',
         'mat2 m = mat2(mat3(1.0), 2.0); colorOut = vec4(m[0][0], 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-struct-ctor-count',
         'struct S { float x; }; S s = S(1.0, 2.0); colorOut = vec4(s.x, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-struct-ctor-type',
         'struct S { float x; }; S s = S(1); colorOut = vec4(s.x, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-struct-ctor-empty',
         'struct S { float x; }; S s = S(); colorOut = vec4(s.x, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-func-wrong-arg-count',
         'float f(float x) { return x; } colorOut = vec4(f(1.0, 2.0), 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-func-wrong-arg-type',
         'float f(float x) { return x; } colorOut = vec4(f(1), 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-func-undeclared',
         'colorOut = vec4(nope(1.0), 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-builtin-wrong-arg-count',
         'colorOut = vec4(sin(1.0, 2.0), 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-array-assign',
         'float a[2]; float b[2]; a[0] = 1.0; b[0] = 2.0; a = b; colorOut = vec4(a[0], 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-output-discard',
         'discard; colorOut = vec4(1.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-output-return',
         'return; colorOut = vec4(1.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-output-dead-branch',
         'if (true) { } else { colorOut = vec4(1.0, 0.0, 0.0, 1.0); }',
         '', ''),
        ('refuse-static-output-if-discard',
         'if (true) discard; colorOut = vec4(1.0, 0.0, 0.0, 1.0);',
         '', ''),
        ('refuse-static-output-never-written',
         'float x = 1.0;',
         '', ''),
    ]
    for label, body, extra, spec in static_cases:
        yield from frag(label, body, extra, spec)

    fs_uniform_init = f'''#version 300 es
precision highp float;
uniform float u = 1.0;
out vec4 colorOut;
void main() {{ colorOut = vec4(u); }}''' + comment(holdout)
    yield lane, 'refuse-static-uniform-initializer', shader_request(holdout, vs, fs_uniform_init, 'f1:u=1.0')

    vs_tex_bias = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
uniform sampler2D s;
void main() {{
  gl_Position = vec4(texture(s, vec2(0.5), 1.0).xy, 0.0, 1.0);
}}''' + comment(holdout)
    fs_tex_bias = f'''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {{ colorOut = vec4(1.0, 0.0, 0.0, 1.0); }}''' + comment(holdout)
    yield lane, 'refuse-static-vertex-texture-bias', shader_request(holdout, vs_tex_bias, fs_tex_bias)

    # 3. Prefix/postfix decrement and increment in both directions.
    dec_cases = [
        ('dec-int-postfix', 'int x = 5; x--; colorOut = vec4(float(x) / 8.0, 0.0, 0.0, 1.0);',
         'int x = 6; x--; colorOut = vec4(float(x) / 8.0, 0.0, 0.0, 1.0);'),
        ('dec-int-prefix', 'int x = 5; --x; colorOut = vec4(float(x) / 8.0, 0.0, 0.0, 1.0);',
         'int x = 6; --x; colorOut = vec4(float(x) / 8.0, 0.0, 0.0, 1.0);'),
        ('inc-int-postfix', 'int x = 5; x++; colorOut = vec4(float(x) / 8.0, 0.0, 0.0, 1.0);',
         'int x = 6; x++; colorOut = vec4(float(x) / 8.0, 0.0, 0.0, 1.0);'),
        ('inc-int-prefix', 'int x = 5; ++x; colorOut = vec4(float(x) / 8.0, 0.0, 0.0, 1.0);',
         'int x = 6; ++x; colorOut = vec4(float(x) / 8.0, 0.0, 0.0, 1.0);'),
        ('dec-float-postfix', 'float x = 5.0; x--; colorOut = vec4(x / 8.0, 0.0, 0.0, 1.0);',
         'float x = 6.0; x--; colorOut = vec4(x / 8.0, 0.0, 0.0, 1.0);'),
        ('dec-float-prefix', 'float x = 5.0; --x; colorOut = vec4(x / 8.0, 0.0, 0.0, 1.0);',
         'float x = 6.0; --x; colorOut = vec4(x / 8.0, 0.0, 0.0, 1.0);'),
        ('dec-int-loop-descending', 'int n = 0; for (int i = 2; i > 0; i--) { n++; } colorOut = vec4(float(n) / 8.0, 0.0, 0.0, 1.0);',
         'int n = 0; for (int i = 3; i > 0; i--) { n++; } colorOut = vec4(float(n) / 8.0, 0.0, 0.0, 1.0);'),
        ('dec-int-loop-descending-prefix', 'int n = 0; for (int i = 4; i > 0; --i) { n += i; } colorOut = vec4(float(n) / 16.0, 0.0, 0.0, 1.0);',
         'int n = 0; for (int i = 5; i > 0; --i) { n += i; } colorOut = vec4(float(n) / 16.0, 0.0, 0.0, 1.0);'),
        ('dec-int-loop-ascending', 'int n = 0; for (int i = 0; i < 3; i++) { n += i; } colorOut = vec4(float(n) / 8.0, 0.0, 0.0, 1.0);',
         'int n = 0; for (int i = 0; i < 4; ++i) { n += i; } colorOut = vec4(float(n) / 8.0, 0.0, 0.0, 1.0);'),
        ('dec-float-loop-descending', 'float y = 0.0; for (float z = 1.0; z > 0.0; z--) { y += z; } colorOut = vec4(y / 4.0, 0.0, 0.0, 1.0);',
         'float y = 0.0; for (float z = 2.0; z > 0.0; --z) { y += z; } colorOut = vec4(y / 8.0, 0.0, 0.0, 1.0);'),
        ('dec-int-div-zero', 'int d = 1; d--; int q = 8 / d; colorOut = vec4(float(q), 0.0, 0.0, 1.0);',
         'int d = 2; d--; d--; int q = 8 / d; colorOut = vec4(float(q), 0.0, 0.0, 1.0);'),
        ('dec-int-prefix-div-zero', 'int d = 1; --d; int q = 8 / d; colorOut = vec4(float(q), 0.0, 0.0, 1.0);',
         'int d = 2; --d; --d; int q = 8 / d; colorOut = vec4(float(q), 0.0, 0.0, 1.0);'),
        ('inc-int-div-zero', 'int d = -1; d++; int q = 8 / d; colorOut = vec4(float(q), 0.0, 0.0, 1.0);',
         'int d = 0; ++d; d--; d--; int q = 8 / d; colorOut = vec4(float(q), 0.0, 0.0, 1.0);'),
    ]
    for label, seen_body, hold_body in dec_cases:
        yield from frag(label, hold_body if holdout else seen_body)

    # 4. Reciprocal lowering of division by a constant.
    div_cases = [
        ('div-const-literal', 'uniform float u;', 'float x = u / 3.0; colorOut = vec4(x, 0.0, 0.0, 1.0);',
         'f1:u=3.5264827722071697e-38', 'f1:u=3.8e-38'),
        ('div-const-vec-literal', 'uniform float u;', 'vec2 x = vec2(u, u) / 3.0; colorOut = vec4(x, 0.0, 1.0);',
         'f1:u=3.5264827722071697e-38', 'f1:u=3.8e-38'),
        ('div-const-folded', 'uniform float u;', 'float x = u / (1.0 + 2.0); colorOut = vec4(x, 0.0, 0.0, 1.0);',
         'f1:u=3.5264827722071697e-38', 'f1:u=3.8e-38'),
        ('div-const-variable', 'uniform float u;', 'const float k = 3.0; float x = u / k; colorOut = vec4(x, 0.0, 0.0, 1.0);',
         'f1:u=3.5264827722071697e-38', 'f1:u=3.8e-38'),
        ('div-const-seven', 'uniform float u;', 'float x = u / 7.0; colorOut = vec4(x, 0.0, 0.0, 1.0);',
         'f1:u=8.228459895236627e-38', 'f1:u=8.9e-38'),
        ('div-const-compound', 'uniform float u;', 'float x = u; x /= 3.0; colorOut = vec4(x, 0.0, 0.0, 1.0);',
         'f1:u=3.5264827722071697e-38', 'f1:u=3.8e-38'),
        ('div-const-vector-compound', 'uniform float u;', 'vec3 x = vec3(u); x /= 3.0; colorOut = vec4(x, 1.0);',
         'f1:u=3.5264827722071697e-38', 'f1:u=3.8e-38'),
        ('div-const-chain', 'uniform float u;', 'float x = u / 3.0 / 7.0; colorOut = vec4(x, 0.0, 0.0, 1.0);',
         'f1:u=8.228459895236627e-38', 'f1:u=8.9e-38'),
    ]
    for label, extra, body, seen_spec, hold_spec in div_cases:
        yield from frag(label, body, extra, hold_spec if holdout else seen_spec)

    # 5. Single-rounded seam polynomials and their subnormal boundaries.
    poly_cases = [
        ('poly-sin-subnormal-boundary', 'uniform float u;',
         'float x = sin(u) * 2.360921385419402e-38; colorOut = vec4(x, 0.0, 0.0, 1.0);',
         'f1:u=3.66276478767395', 'f1:u=3.7'),
        ('poly-cos-subnormal-boundary', 'uniform float u;',
         'colorOut = vec4(cos(u) * 1.1755659571738145e-38, 0.0, 0.0, 1.0);',
         'f1:u=0.008750894106924534', 'f1:u=0.0088'),
        ('poly-sin-discriminator', 'uniform float u;',
         'colorOut = vec4(sin(u) * 0.08039683103561401, 0.0, 0.0, 1.0);',
         'f1:u=1.579293966293335', 'f1:u=1.6'),
        ('poly-cos-discriminator', 'uniform float u;',
         'colorOut = vec4(cos(u) * 0.10271310061216354, 0.0, 0.0, 1.0);',
         'f1:u=0.6718944311141968', 'f1:u=0.7'),
        ('poly-tan-discriminator', 'uniform float u;',
         'colorOut = vec4(tan(u) * 0.125, 0.0, 0.0, 1.0);',
         'f1:u=0.5', 'f1:u=0.75'),
        ('poly-exp-discriminator', 'uniform float u;',
         'colorOut = vec4(exp(u) * 0.125, 0.0, 0.0, 1.0);',
         'f1:u=0.5', 'f1:u=-0.5'),
    ]
    for label, extra, body, seen_spec, hold_spec in poly_cases:
        yield from frag(label, body, extra, hold_spec if holdout else seen_spec)

    # 6. JavaScript Number semantics for uniform spellings.
    jsnum_spellings = [
        ('jsnum-underscore-hex', '0x1_0', '1_0'),
        ('jsnum-underscore-decimal', '1_0.0', '1.0_0'),
        ('jsnum-hex', '0x10', '0X1f'),
        ('jsnum-binary', '0b101', '0B11'),
        ('jsnum-octal', '0o17', '0O10'),
        ('jsnum-plus-decimal', '+1.5', '.5'),
        ('jsnum-trailing-dot', '1.', '1e-2'),
        ('jsnum-exponent-plus', '1.0E+2', '1e+0'),
        ('jsnum-whitespace', '  1.0  ', '\t2.5\t'),
        ('jsnum-infinity', 'Infinity', '-Infinity'),
        ('jsnum-nan', 'NaN', '-NaN'),
        ('jsnum-bad-exponent', '1e', '1e+'),
        ('jsnum-bad-hex', '0x', '0x1p3'),
    ]
    chain = 'float x = u * 1.0e-14 * 1.0e-14 * 1.0e-12; colorOut = vec4(x, 0.0, 0.0, 1.0);'
    for label, seen_val, hold_val in jsnum_spellings:
        value = hold_val if holdout else seen_val
        yield from frag(label, chain, 'uniform float u;', f'f1:u={value}')
    yield from frag('jsnum-empty', chain, 'uniform float u;', 'f1:u=')

    # 7. Deep legal nesting evaluates on both guard and candidate.
    for label, n in [('deep-parens-100', 100), ('deep-parens-256', 256), ('deep-parens-320', 320 if holdout else 300)]:
        expr = '(' * n + '1.0' + ')' * n
        yield from frag(label, f'colorOut = vec4({expr} * 0.25, 0.0, 0.0, 1.0);')

def cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    rng = random.Random(73021 if holdout else 19417)
    for template in range(10):
        yield lane, f't{template}-arrays', build(
            rng, holdout, template, 6, 3, 4, [], 0, read=[0, 0, 16, 16])
        yield lane, f't{template}-elements-byte', build(
            rng, holdout, template, 4, 2, 4, [0, 1, 2, 0, 2, 3], 0,
            read=[0, 0, 16, 16])
        yield lane, f't{template}-elements-short', build(
            rng, holdout, template, 4, 2, 4, [0, 1, 2, 0, 2, 3], 1,
            read=[0, 0, 16, 16])
        yield lane, f't{template}-partial', build(
            rng, holdout, template, 6, 2, 4, [], 0)
    yield lane, 'max8-five-instances', build(
        rng, holdout, 6, 6, 5, 4, [], 0, read=[0, 0, 16, 16])
    yield lane, 'divisor-high-five', build(
        rng, holdout, 7, 6, 5, 5, [], 0, read=[0, 0, 16, 16])
    yield lane, 'uniform-m2-ints', build(
        rng, holdout, 7, 4, 3, 4, [0, 1, 2, 0, 2, 3], 1, read=[0, 0, 16, 16])
    yield from restart_cases(holdout)
    yield from integer_in_seam_cases(holdout)
    yield from integer_refusal_cases(holdout)
    yield from partial_cases(holdout)
    yield from uniform_cases(holdout)
    yield from float_seam_cases(holdout)
    yield from near_float_cases(holdout)
    yield from integer_boundary_cases(holdout)
    yield from clip_cases(holdout)
    yield from new_refusal_cases(holdout)
    yield from source_form_cases(holdout)
    yield from extended_seam_cases(holdout)
    yield from round7_cases(holdout)
    for i in range(200):
        yield lane, f'case-{i}', generate(rng, holdout)
    for i in range(20):
        yield lane, f'malformed-{i}', malformed(rng, holdout, i)
