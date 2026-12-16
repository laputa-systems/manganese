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
  float k = float(gl_MaxDrawBuffers) / 8.0;
  float o = float(gl_MaxVertexOutputVectors) / 32.0;
  {out} = vec4(v_color.r * k, v_color.g * o,
               v_tex.r + float(__VERSION__) / 300.0 * 0.0, 1.0);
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
        return build(rng, holdout, rng.randrange(10), 4, 2, 4, [0, 1, 2, 0, 2, 4], 0)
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
    for i in range(200):
        yield lane, f'case-{i}', generate(rng, holdout)
    for i in range(20):
        yield lane, f'malformed-{i}', malformed(rng, holdout, i)
