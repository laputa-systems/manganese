#!/usr/bin/env -S python3 -B
import math
import os
import pathlib
import random
import re
import struct
import sys
import time
from pathlib import Path

import corpus
import seam

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import fuzzdriver


def parse_wire(data: bytes) -> dict:
    p = 0
    if data[p] != 1:
        raise ValueError('opcode')
    p += 1
    read = list(data[p:p + 4]); p += 4
    clear = list(data[p:p + 4]); p += 4
    instances, topology, vertex_count, index_count, index_type, attr_count = data[p:p + 6]
    p += 6
    layouts = []
    for _ in range(attr_count):
        layouts.append(tuple(data[p:p + 5]))
        p += 5
    buffer_len = struct.unpack_from('<H', data, p)[0]; p += 2
    buffer = bytes(data[p:p + buffer_len]); p += buffer_len
    def text():
        nonlocal p
        n = struct.unpack_from('<H', data, p)[0]; p += 2
        value = data[p:p + n].decode('ascii'); p += n
        return value
    uniform_spec = text()
    vs = text()
    fs = text()
    indices = []
    for _ in range(index_count):
        if index_type == 0:
            indices.append(data[p]); p += 1
        else:
            indices.append(struct.unpack_from('<H', data, p)[0]); p += 2
    if p != len(data):
        raise ValueError('trailing')
    return {
        'read': read, 'clear': clear, 'instances': instances, 'topology': topology,
        'vertex_count': vertex_count, 'index_type': index_type, 'indices': indices,
        'layouts': layouts, 'buffer': buffer, 'uniform_spec': uniform_spec,
        'vs': vs, 'fs': fs,
    }


def fields_to_wire(fields: dict) -> bytes:
    return corpus.make_request(
        fields['read'], fields['clear'], fields['topology'], fields['instances'],
        fields['vertex_count'], fields['index_type'], fields['indices'],
        fields['layouts'], fields['buffer'], fields['uniform_spec'],
        fields['vs'], fields['fs'])


def mutate_numbers(rng: random.Random, text: str) -> str:
    pattern = re.compile(r'(?<![\w.])(?:0\.(?:0625|125|25|5|75)|1\.0)(?![\w.])')
    matches = list(pattern.finditer(text))
    if not matches:
        return text
    m = rng.choice(matches)
    replacements = {
        '0.0625': '0.125', '0.125': '0.25', '0.25': '0.5', '0.5': '0.75',
        '0.75': '0.25', '1.0': '0.5',
    }
    return text[:m.start()] + replacements[m.group(0)] + text[m.end():]


def mutate_integer_literals(rng: random.Random, text: str) -> str:
    start = text.find('void main')
    if start < 0:
        return text
    head, body = text[:start], text[start:]
    matches = list(re.finditer(r'(?<![\w.])-?\d+(?![\w.])', body))
    if not matches:
        return text
    match = rng.choice(matches)
    replacement = rng.choice(['1', '2', '3', '4', '7', '8', '15', '16'])
    return head + body[:match.start()] + replacement + body[match.end():]


def mutate_sampler(rng: random.Random, text: str) -> str:
    types = ['sampler2D', 'samplerCube', 'sampler3D', 'sampler2DArray', 'sampler2DShadow',
             'isampler2D', 'samplerCubeShadow', 'sampler2DArrayShadow', 'usampler2D']
    present = [name for name in types if name in text]
    if not present:
        return text
    old = rng.choice(present)
    new = rng.choice(types)
    return text.replace(old, new, 1)


def mutate_shader(rng: random.Random, fields: dict) -> None:
    vs, fs = fields['vs'], fields['fs']
    choices = ['lines', 'spaces', 'numbers', 'reserved', 'reserved_centroid', 'reserved_uint',
               'gl_fragcolor', 'gl_out', 'missing_precision', 'bad_version',
               'float_mod', 'old_constant', 'reserved_sampler', 'int_operands',
               'sampler_type']
    if 'texture(' in vs:
        choices.append('texture2d')
    choice = rng.choice(choices)
    if choice == 'lines':
        vs = vs.replace('#version 300 es\n', '#version 300 es\n\n/* injected line */\n', 1)
        fs = fs.replace('#version 300 es\n', '#version 300 es\n// injected\n\n', 1)
    elif choice == 'spaces':
        vs = vs.replace('void main()', 'void  main ( )', 1)
        fs = fs.replace('void main()', 'void  main ( )', 1)
    elif choice == 'numbers':
        vs = mutate_numbers(rng, vs)
        fs = mutate_numbers(rng, fs)
    elif choice == 'reserved':
        vs = vs.replace('void main() {', 'void main() { float layout = 0.25;', 1)
    elif choice == 'reserved_centroid':
        vs = vs.replace('void main() {', 'void main() { float centroid = 0.25;', 1)
    elif choice == 'reserved_uint':
        vs = vs.replace('void main() {', 'void main() { float uint = 0.25;', 1)
    elif choice == 'reserved_sampler':
        vs = vs.replace('void main() {', 'void main() { float sampler2DArray = 0.25;', 1)
    elif choice == 'gl_fragcolor':
        fs = fs.replace('void main() {', 'void main() { gl_FragColor = vec4(0.0);', 1)
    elif choice == 'gl_out':
        fs = re.sub(r'out vec4\s+\w+\s*;', 'out vec4 gl_out;', fs, count=1)
    elif choice == 'missing_precision':
        fs = re.sub(r'precision\s+(?:lowp|mediump|highp)\s+float\s*;', '', fs, count=1)
    elif choice == 'bad_version':
        vs = vs.replace('#version 300 es', '#version 999 es', 1)
    elif choice == 'float_mod':
        fs = fs.replace('void main() {', 'void main() { float bad = 1.0 % 2.0;', 1)
    elif choice == 'old_constant':
        fs = fs.replace('void main() {', 'void main() { float bad = float(gl_MaxVaryingVectors);', 1)
    elif choice == 'texture2d':
        vs = vs.replace('texture(', 'texture2D(', 1)
    elif choice == 'int_operands':
        new_fs = mutate_integer_literals(rng, fs)
        vs = mutate_integer_literals(rng, vs)
        fs = new_fs
    elif choice == 'sampler_type':
        new_fs = mutate_sampler(rng, fs)
        vs = mutate_sampler(rng, vs)
        fs = new_fs
    fields['vs'], fields['fs'] = vs, fs


def mutate_uniform_spec(rng: random.Random, spec: str) -> str:
    if not spec:
        return spec
    entries = []
    for entry in spec.split(';'):
        if not entry:
            continue
        lhs, rhs = entry.split('=', 1)
        kind, name = lhs.split(':', 1)
        vals = rhs.split(',')
        if kind.startswith('f') or kind == 'm2':
            vals = [corpus.fmt(rng.choice(corpus.QCOL)) for _ in vals]
        elif kind.startswith('i'):
            vals = [str(rng.choice([-7, -2, -1, 0, 1, 2, 3, 7, 31, 32, 33, -2147483648, 2147483647]))
                    for _ in vals]
        entries.append(f'{kind}:{name}=' + ','.join(vals))
    return ';'.join(entries)


def malform_uniform_spec(rng: random.Random, spec: str) -> str:
    if not spec:
        return spec
    entries = [entry for entry in spec.split(';') if entry]
    if not entries:
        return spec
    index = rng.randrange(len(entries))
    entry = entries[index]
    choice = rng.randrange(7)
    if choice == 0:
        entry = entry.replace('=', '=1=', 1)
    elif choice == 1:
        entry = entry.replace('=', '', 1)
    elif choice == 2:
        entry = entry.replace(':', '', 1)
    elif choice == 3:
        entry = entry.replace(':', ':x:', 1)
    elif choice == 4:
        entry = 'z4' + entry[2:] if len(entry) > 2 else 'z4'
    elif choice == 5 and ',' in entry:
        entry = entry.rsplit(',', 1)[0]
    else:
        entry = entry + '=extra'
    entries[index] = entry
    return ';'.join(entries)


def mutate_indices(rng: random.Random, fields: dict) -> None:
    if not fields['indices']:
        index_type = rng.randrange(2)
        count = rng.randint(1, 12)
        vertex_count = max(fields['vertex_count'], 1)
        sentinel = 255 if index_type == 0 else 65535
        indices = [rng.randrange(vertex_count) for _ in range(count)]
        if rng.randrange(3) == 0:
            indices[rng.randrange(count)] = sentinel
        fields['indices'] = indices
        fields['index_type'] = index_type
        return
    action = rng.randrange(4)
    if action == 0:
        pos = rng.randrange(len(fields['indices']))
        sentinel = 255 if fields['index_type'] == 0 else 65535
        fields['indices'][pos] = sentinel
    elif action == 1:
        pos = rng.randrange(len(fields['indices']))
        fields['indices'][pos] = rng.randrange(max(fields['vertex_count'], 1))
    elif action == 2:
        if fields['index_type'] == 0:
            fields['index_type'] = 1
        else:
            fields['index_type'] = 0
            fields['indices'] = [index & 0xFF if index not in (65535,) else 255
                                 for index in fields['indices']]
    else:
        if fields['index_type'] == 1:
            pos = rng.randrange(len(fields['indices']))
            fields['indices'][pos] = rng.choice([255, 256, 300, 400, 65535])


def input_domain_ok(fields: dict) -> bool:
    try:
        rows = seam.fetched_rows(fields)
        for attr_index, attr_rows in rows.items():
            layout = fields['layouts'][attr_index]
            for row in attr_rows:
                for bits in seam.fetched_component_bits(fields['buffer'], layout, row):
                    if seam.is_subnormal_bits(bits):
                        return False
                    value = struct.unpack('<f', struct.pack('<I', bits))[0]
                    if math.isfinite(value) and value != 0.0 and not (2.0 ** -12 <= abs(value) <= 2.0 ** 10):
                        return False
    except Exception:
        return False
    return True


def mutate_request(rng: random.Random, fields: dict) -> None:
    choice = rng.randrange(10)
    if choice == 0:
        x = rng.randrange(16); y = rng.randrange(16)
        fields['read'] = [x, y, rng.randint(1, 16 - x), rng.randint(1, 16 - y)]
    elif choice == 1:
        fields['clear'] = [rng.randrange(256) for _ in range(4)]
    elif choice == 2:
        fields['instances'] = rng.randrange(6)
    elif choice == 3:
        fields['topology'] = rng.randrange(7)
    elif choice == 4:
        fields['vertex_count'] = rng.randrange(0, 9)
    elif choice in (5, 8):
        mutate_indices(rng, fields)
    elif choice == 6:
        fields['uniform_spec'] = mutate_uniform_spec(rng, fields['uniform_spec'])
    elif choice == 9:
        fields['uniform_spec'] = malform_uniform_spec(rng, fields['uniform_spec'])
    else:
        original_layouts = list(fields['layouts'])
        original_buffer = fields['buffer']
        layouts = list(fields['layouts'])
        if layouts:
            i = rng.randrange(len(layouts))
            loc, size, stride, offset, divisor = layouts[i]
            if rng.randrange(2):
                divisor = rng.choice([0, 1, 2, 3, 5])
            else:
                size = rng.randint(1, 4)
            layouts[i] = (loc, size, stride, offset, divisor)
            fields['layouts'] = layouts
        buffer = bytearray(fields['buffer'])
        action = rng.randrange(4)
        if action == 0 and len(buffer) > 1:
            buffer = buffer[:rng.randrange(1, len(buffer))]
        elif action == 1:
            value = rng.choice(corpus.POS_GRID + corpus.QCOL)
            buffer.extend(struct.pack('<f', value))
        elif action == 2 and len(buffer) >= 4:
            off = rng.randrange(len(buffer) // 4) * 4
            value = rng.choice(corpus.POS_GRID + corpus.QCOL)
            buffer[off:off + 4] = struct.pack('<f', value)
        else:
            target = rng.choice([1, 2, 3, 5, 6, 7, 9, 10, 11, 13])
            if len(buffer) >= target:
                buffer = buffer[:target]
            else:
                filler = struct.pack('<f', rng.choice(corpus.POS_GRID + corpus.QCOL))
                buffer.extend((filler * ((target - len(buffer) + 3) // 4))[:target - len(buffer)])
        fields['buffer'] = bytes(buffer)
        if not input_domain_ok(fields):
            fields['layouts'] = original_layouts
            fields['buffer'] = original_buffer


def raw_malformed_mutation(rng: random.Random, data: bytes) -> bytes:
    choice = rng.randrange(7)
    out = bytearray(data)
    if choice == 0:
        out[0] = rng.choice([0, 2, 255])
    elif choice == 1:
        out[10] = rng.choice([7, 8, 255])
    elif choice == 2:
        out[14] = rng.choice([9, 16, 255])
    elif choice == 3:
        out[3] = 0
    elif choice == 4:
        out = out[:rng.randrange(1, len(out))]
    elif choice == 5:
        out.append(rng.randrange(256))
    else:
        out[13] = 2
    return bytes(out)


def build_mutable_request(rng: random.Random, template: int | None = None) -> bytes:
    if template is None:
        template = rng.randrange(10)
    vertex_count = rng.randint(1, 7)
    instances = rng.randrange(6)
    topology = rng.randrange(7)
    if rng.randrange(2):
        index_type = rng.randrange(2)
        count = rng.randint(1, 12)
        indices = [rng.randrange(vertex_count) for _ in range(count)]
        if rng.randrange(3) == 0:
            indices[rng.randrange(count)] = 255 if index_type == 0 else 65535
        return corpus.build(rng, False, template, vertex_count, instances, topology,
                            indices, index_type)
    return corpus.build(rng, False, template, vertex_count, instances, topology, [], 0)


def s32lit(value: int) -> str:
    return '(-2147483647 - 1)' if value == -2147483648 else str(value)


def boundary_case(rng: random.Random) -> bytes:
    op = rng.choice(['/', '%', '<<', '>>'])

    def pair_for(operation):
        if operation == '/':
            return rng.choice([
                (2147483647, 1), (2147483647, -1), (-2147483648, 1),
                (-2147483647, -1), (-7, 1), (7, -1),
            ])
        if operation == '%':
            return rng.choice([
                (0, 7), (0, 2147483647), (2147483647, 97), (2147483647, 1),
                (7, 4), (100, 97),
            ])
        if operation == '<<':
            return rng.choice([(1, 0), (1, 31), (3, 31), (-7, 0), (-2147483648, 31)])
        return rng.choice([(-1, 0), (-1, 31), (-2147483648, 0), (-2147483648, 31), (8, 0), (8, 31)])

    x, y = pair_for(op)
    x2, y2 = pair_for(op)
    form = rng.randrange(9)
    if form == 0:
        return corpus.edge_request(False, corpus.full_int_encode(f'{s32lit(x)} {op} {s32lit(y)}'))
    if form == 1:
        return corpus.edge_request(False, f'int la = {s32lit(x)}; int lb = {s32lit(y)}; int v = la {op} lb;\n  ' + corpus.INT_ENCODE)
    if form == 2:
        return corpus.edge_request(False, f'int la = {s32lit(x)}; int la2 = la; int lb = {s32lit(y)}; int v = la2 {op} lb;\n  ' + corpus.INT_ENCODE)
    if form == 3:
        return corpus.edge_request(False, f'int x = {s32lit(x)}; x {op}= {s32lit(y)}; int v = x;\n  ' + corpus.INT_ENCODE)
    if form == 4:
        return corpus.edge_request(False, f'int v = u_a {op} u_b;\n  ' + corpus.INT_ENCODE,
                                   'uniform int u_a;\nuniform int u_b;', f'i1:u_a={x};i1:u_b={y}')
    if form == 5:
        return corpus.edge_request(False,
            f'ivec2 la = ivec2({s32lit(x)}, {s32lit(x2)}); ivec2 lb = ivec2({s32lit(y)}, {s32lit(y2)}); '
            f'ivec2 t = la {op} lb; int v = t.x + t.y;\n  ' + corpus.INT_ENCODE)
    if form == 6:
        return corpus.edge_request(False,
            f'ivec2 t = u_a {op} u_b; int v = t.x + t.y;\n  ' + corpus.INT_ENCODE,
            'uniform ivec2 u_a;\nuniform ivec2 u_b;',
            f'i2:u_a={x},{x2};i2:u_b={y},{y2}')
    if form == 7:
        return corpus.edge_request(False,
            f'ivec2 x = ivec2({s32lit(x)}, {s32lit(x2)}); x {op}= ivec2({s32lit(y)}, {s32lit(y2)}); '
            f'int v = x.x + x.y;\n  ' + corpus.INT_ENCODE)
    if rng.randrange(2):
        return corpus.edge_request(False,
            f'int v = 0; for (int i = 0; i < 1; i++) {{ int la = {s32lit(x)}; int lb = {s32lit(y)}; v = la {op} lb; }}\n  '
            + corpus.INT_ENCODE)
    return corpus.edge_request(False, f'int v = ({s32lit(x)} {op} {s32lit(y)}) + (7 / 1);\n  ' + corpus.INT_ENCODE)


def near_float_case(rng: random.Random) -> bytes:
    min_normal = '1.17549435e-38'
    kind = rng.randrange(4)
    if kind == 0:
        body = (f'float y = 0.0; for (float z = {min_normal}; z < 3.5e-38; z += {min_normal}) {{ '
                'y = z * 1.0e38; } colorOut = vec4(y / 255.0, 0.0, 0.0, 1.0);')
        return corpus.edge_request(False, body)
    if kind == 1:
        body = (f'int n = 0; for (float z = {min_normal}; z > 0.0; z -= {min_normal}) {{ n++; }} '
                'colorOut = vec4(float(n) / 8.0, 0.0, 0.0, 1.0);')
        return corpus.edge_request(False, body)
    vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
layout(location = 1) in float a_val;
out float v_val;
void main() {{ v_val = a_val; gl_Position = vec4(a_pos, 0.0, 1.0); }}'''
    body = rng.choice([
        'colorOut = vec4(v_val * 1.0e38 / 255.0, 0.0, 0.0, 1.0);',
        'colorOut = vec4((v_val > 0.0) ? 1.0 : 0.0, 0.0, 0.0, 1.0);',
    ])
    fs = f'''#version 300 es
precision highp float;
in float v_val;
out vec4 colorOut;
void main() {{ {body} }}'''
    sign = 1.0 if rng.randrange(2) == 0 else -1.0
    val = sign * 1.17549435e-38
    buffer = struct.pack('<3f', -1.0, -1.0, val) + struct.pack('<3f', 3.0, -1.0, val) + struct.pack('<3f', -1.0, 3.0, val)
    return corpus.make_request([0, 0, 16, 16], [17, 34, 51, 68], 4, 1, 3, 0, [],
                               [(0, 2, 12, 0, 0), (1, 1, 12, 8, 0)], buffer, '', vs, fs)


def _tri_buffer():
    tri = [(-1.0, -1.0), (3.0, -1.0), (-1.0, 3.0)]
    return b''.join(struct.pack('<2f', *pos) for pos in tri)


def _clip_request(vs_extra, vs_main, uniform_spec=''):
    vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
{vs_extra}
void main() {{
  {vs_main}
}}'''
    fs = '''#version 300 es
precision highp float;
out vec4 colorOut;
void main() { colorOut = vec4(0.0, 1.0, 0.0, 1.0); }'''
    return corpus.shader_request(False, vs, fs, uniform_spec)


def _fragment_refusal(body, extra='', spec=''):
    fs = f'''#version 300 es
precision highp float;
{extra}
out vec4 colorOut;
void main() {{
  {body}
}}'''
    return corpus.shader_request(False, corpus.simple_vertex(False), fs, spec)


def _vertex_varying_request(vs_extra, vs_stmt, uniform_spec='', layouts=None, buffer=None):
    vs = f'''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
{vs_extra}
out float v_x;
void main() {{
  {vs_stmt}
  gl_Position = vec4(a_pos, 0.0, 1.0);
}}'''
    fs = '''#version 300 es
precision highp float;
in float v_x;
out vec4 colorOut;
void main() { colorOut = vec4(v_x, 0.0, 0.0, 1.0); }'''
    if layouts is None:
        layouts = [(0, 2, 8, 0, 0)]
    if buffer is None:
        buffer = _tri_buffer()
    return corpus.make_request([0, 0, 16, 16], [17, 34, 51, 68], 4, 1, 3, 0, [],
                               layouts, buffer, uniform_spec, vs, fs)


def normal_chain_case(rng: random.Random) -> bytes:
    factor = rng.choice(['1.0e-14', '1.5e-14', '2.0e-14'])
    kind = rng.randrange(8)
    if kind == 0:
        return _fragment_refusal(
            'float x = u_a * u_b * u_c; colorOut = vec4(x, 0.0, 0.0, 1.0);',
            'uniform float u_a;\nuniform float u_b;\nuniform float u_c;',
            f'f1:u_a={factor};f1:u_b={factor};f1:u_c={factor}')
    if kind == 1:
        return _fragment_refusal(
            f'float x = {factor}; x *= {factor}; x *= {factor}; colorOut = vec4(x, 0.0, 0.0, 1.0);')
    if kind == 2:
        return _fragment_refusal(
            f'float x = 1.0; for (int i = 0; i < 3; i++) {{ x *= {factor}; }} colorOut = vec4(x, 0.0, 0.0, 1.0);')
    if kind == 3:
        return _fragment_refusal(
            f'float f(float a) {{ return a * {factor} * {factor}; }} colorOut = vec4(f({factor}), 0.0, 0.0, 1.0);')
    if kind == 4:
        return _fragment_refusal(
            f'vec4 v = vec4({factor}) * {factor} * {factor}; colorOut = v;')
    if kind == 5:
        return _vertex_varying_request(
            'uniform float u_a;',
            f'float x = u_a * {factor} * {factor}; v_x = x;',
            f'f1:u_a={factor}')
    if kind == 6:
        return _vertex_varying_request(
            '',
            f'float x = 1.0; for (int i = 0; i < 3; i++) {{ x *= {factor}; }} v_x = x;')
    layouts = [(0, 2, 12, 0, 0), (1, 1, 12, 8, 0)]
    buffer = b''.join(struct.pack('<3f', x, y, float(factor))
                      for x, y in [(-1.0, -1.0), (3.0, -1.0), (-1.0, 3.0)])
    return _vertex_varying_request(
        'layout(location = 1) in float a_val;',
        f'float x = a_val * {factor} * {factor}; v_x = x;',
        '', layouts, buffer)


def struct_refusal_case(rng: random.Random) -> bytes:
    min_normal = '1.17549435e-38'
    factor = rng.choice(['1.0e-14', '1.5e-14', '2.0e-14'])
    kind = rng.randrange(8)
    if kind == 0:
        return _fragment_refusal(
            f'struct S {{ float x; }}; S s = S({min_normal} * 0.5); colorOut = vec4(s.x, 0.0, 0.0, 1.0);')
    if kind == 1:
        return _fragment_refusal(
            'struct S { float x; }; S s; s.x = u * 0.5; colorOut = vec4(s.x, 0.0, 0.0, 1.0);',
            'uniform float u;', f'f1:u={min_normal}')
    if kind == 2:
        return _fragment_refusal(
            'struct A { float y; }; struct S { A a; vec2 v; }; S s = S(A(u * 0.5), vec2(1.0)); colorOut = vec4(s.a.y, 0.0, 0.0, 1.0);',
            'struct A { float y; };\nstruct S { A a; vec2 v; };\nuniform float u;', f'f1:u={min_normal}')
    if kind == 3:
        return _fragment_refusal(
            'struct S { float x; }; void f(out S o, float v) { o.x = v * 0.5; } S s; f(s, u); colorOut = vec4(s.x, 0.0, 0.0, 1.0);',
            'struct S { float x; };\nuniform float u;', f'f1:u={min_normal}')
    if kind == 4:
        return _fragment_refusal(
            'struct S { float x; }; S f(float v) { S s; s.x = v * 0.5; return s; } colorOut = vec4(f(u).x, 0.0, 0.0, 1.0);',
            'struct S { float x; };\nuniform float u;', f'f1:u={min_normal}')
    if kind == 5:
        return _fragment_refusal(
            'struct S { float a[2]; }; S s; s.a[1] = u * 0.5; colorOut = vec4(s.a[1], 0.0, 0.0, 1.0);',
            'struct S { float a[2]; };\nuniform float u;', f'f1:u={min_normal}')
    if kind == 6:
        return _fragment_refusal(
            'struct S { float x; }; S s; s.x = u_a * u_b * u_c; colorOut = vec4(s.x, 0.0, 0.0, 1.0);',
            'struct S { float x; };\nuniform float u_a;\nuniform float u_b;\nuniform float u_c;',
            f'f1:u_a={factor};f1:u_b={factor};f1:u_c={factor}')
    return _fragment_refusal(
        'struct S { vec2 v; }; S s; s.v.y = u * 0.5; colorOut = vec4(s.v, 0.0, 1.0);',
        'struct S { vec2 v; };\nuniform float u;', f'f1:u={min_normal}')


def nonfinite_clip_case(rng: random.Random) -> bytes:
    kind = rng.randrange(12)
    if kind == 0:
        return _clip_request('', 'gl_Position = vec4(sqrt(-1.0), a_pos.y, 0.0, 1.0);')
    if kind == 1:
        return _clip_request('', 'gl_Position = vec4(asin(2.0), a_pos.y, 0.0, 1.0);')
    if kind == 2:
        return _clip_request('', 'gl_Position = vec4(acos(-2.0), a_pos.y, 0.0, 1.0);')
    if kind == 3:
        return _clip_request('', 'gl_Position = vec4(inversesqrt(0.0), a_pos.y, 0.0, 1.0);')
    if kind == 4:
        return _clip_request('uniform float u;', 'gl_Position = vec4(sqrt(u), a_pos.y, 0.0, 1.0);', 'f1:u=-1.0')
    if kind == 5:
        return _clip_request('uniform float u;', 'gl_Position = vec4(log(u), a_pos.y, 0.0, 1.0);', 'f1:u=Infinity')
    if kind == 6:
        return _clip_request('uniform float u;', 'gl_Position = vec4(log2(u), a_pos.y, 0.0, 1.0);', 'f1:u=Infinity')
    if kind == 7:
        return _clip_request('', 'gl_Position = vec4(pow(1.0e20, 2.0), a_pos.y, 0.0, 1.0);')
    if kind == 8:
        return _clip_request('', 'gl_Position = vec4(1.0e14 * 1.0e14 * 1.0e14 * 1.0e14, a_pos.y, 0.0, 1.0);')
    if kind == 9:
        return _clip_request('uniform float u;', 'gl_Position = vec4(u * u, a_pos.y, 0.0, 1.0);', 'f1:u=1.0e20')
    if kind == 10:
        return _clip_request(
            'float loopy() { float x = 1.0; for (int i = 0; i < 3; i++) { x *= 1.0e14; } return x; }',
            'gl_Position = vec4(loopy(), a_pos.y, 0.0, 1.0);')
    return _clip_request(
        'float loopy() { float x = 1.0; for (int i = 0; i < 130; i++) { x *= 2.0; } return x; }',
        'gl_Position = vec4(loopy(), a_pos.y, 0.0, 1.0);')


def edge_case(rng: random.Random) -> bytes:
    int_ops = ['/', '%', '<<', '>>']
    op = rng.choice(int_ops)
    if op == '/':
        if rng.randrange(2):
            x, y = rng.choice([1, 7, -7, 2147483647]), 0
        else:
            x, y = -2147483648, -1
    elif op == '%':
        choices = [(7, 0), (-7, 4), (7, -4), (-2147483648, -1), (-2147483648, 3)]
        x, y = rng.choice(choices)
    else:
        x = rng.choice([-1, 1, 8, -2147483648])
        y = rng.choice([32, 33, 64, -1, -2, 2147483647])
    def s32lit(value):
        return '(-2147483647 - 1)' if value == -2147483648 else str(value)
    def encoded(stmts):
        return stmts + '\n  ' + corpus.INT_ENCODE
    def uniform_extra():
        return 'uniform int u_a;\nuniform int u_b;'
    def uniform_spec():
        return f'i1:u_a={x};i1:u_b={y}'
    kind = rng.randrange(21)
    if kind == 18:
        return normal_chain_case(rng)
    if kind == 19:
        return struct_refusal_case(rng)
    if kind == 20:
        return nonfinite_clip_case(rng)
    if kind == 0:
        return corpus.edge_request(False, corpus.full_int_encode(f'{s32lit(x)} {op} {s32lit(y)}'))
    if kind == 1:
        return corpus.edge_request(False, encoded(
            f'int la={s32lit(x)}; int lb={s32lit(y)}; int v=la {op} lb;'))
    if kind == 2:
        return corpus.edge_request(False, encoded(
            f'int la={s32lit(x)}; int la2=la; int lb={s32lit(y)}; int v=la2 {op} lb;'))
    if kind == 3:
        return corpus.edge_request(False, encoded(
            f'int la=8; la={s32lit(x)}; int lb={s32lit(y)}; int v=la {op} lb;'))
    if kind == 4:
        return corpus.edge_request(False, encoded(
            f'int x={s32lit(x)}; x {op}= {s32lit(y)}; int v=x;'))
    if kind in (5, 6):
        if op == '/':
            a, b = ((1, 2), (0, 0)) if rng.randrange(2) else ((-2147483648, 3), (-1, 0))
        elif op == '%':
            a, b = rng.choice([((7, 8), (-4, 4)), ((7, 8), (0, 4)), ((-3, 8), (4, 4))])
        else:
            a, b = rng.choice([((1, 8), (32, 33)), ((8, -8), (0, 32)), ((1, 2), (-1, 31))])
        prefix = 'ivec2 la2=la; ' if kind == 6 else ''
        return corpus.edge_request(False, encoded(
            f'ivec2 la=ivec2({s32lit(a[0])}, {s32lit(a[1])}); {prefix}'
            f'ivec2 lb=ivec2({s32lit(b[0])}, {s32lit(b[1])}); '
            f'ivec2 t=(la{"2" if kind == 6 else ""}) {op} lb; int v=t.x;'))
    if kind == 7:
        return corpus.edge_request(False, encoded(f'int v=u_a {op} u_b;'),
                                   uniform_extra(), uniform_spec())
    if kind == 8:
        fs = f'''#version 300 es
precision highp float;
out vec4 colorOut;
int f(int a, int b) {{ return a {op} b; }}
void main() {{ int v=f({s32lit(x)}, {s32lit(y)}); {corpus.INT_ENCODE} }}'''
        return corpus.shader_request(False, corpus.simple_vertex(False), fs)
    if kind == 9:
        return corpus.edge_request(False, encoded(
            f'int v = true ? 3 : ({s32lit(x)} {op} {s32lit(y)});'))
    if kind == 10:
        fs = f'''#version 300 es
precision highp float;
out vec4 colorOut;
int dead() {{ return {s32lit(x)} {op} {s32lit(y)}; }}
void main() {{ colorOut = vec4(1.0, 0.0, 0.0, 1.0); }}'''
        return corpus.shader_request(False, corpus.simple_vertex(False), fs)
    if kind in (11, 12, 13):
        if kind == 11:
            value = rng.choice(['NaN', 'Infinity'])
            vs = '''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
uniform vec4 u;
void main() { gl_Position = vec4(a_pos + u.xy, 0.0, 1.0); }'''
            fs = '#version 300 es\nprecision highp float;\nout vec4 colorOut;\nvoid main() { colorOut = vec4(0.0, 1.0, 0.0, 1.0); }'
            return corpus.make_request(
                [0, 0, 16, 16], [17, 34, 51, 68], 4, 1, 6, 0, [], [(0, 2, 8, 0, 0)],
                struct.pack('<12f', -1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, 1.0, 1.0, -1.0, 1.0),
                f'f4:u={value},0.0,0.0,0.0', vs, fs)
        if kind == 12:
            value = rng.choice([float('nan'), float('inf'), float('-inf')])
            buffer = struct.pack('<6f', value, -1.0, 3.0, -1.0, -1.0, 3.0)
            return corpus.make_request([0, 0, 16, 16], [17, 34, 51, 68], 4, 1, 3, 0, [],
                                       [(0, 2, 8, 0, 0)], buffer, '', corpus.simple_vertex(False),
                                       '#version 300 es\nprecision highp float;\nout vec4 colorOut;\nvoid main() { colorOut = vec4(0.0, 1.0, 0.0, 1.0); }')
        forms = [
            ('uniform int u;', 'colorOut = vec4(float(u), 0.0, 0.0, 1.0);', 'f1:u=1'),
            ('uniform float u;', 'colorOut = vec4(u, 0.0, 0.0, 1.0);', 'i1:u=1'),
            ('uniform vec2 u;', 'colorOut = vec4(u, 0.0, 1.0);', 'f4:u=1,2,3,4'),
            ('uniform vec4 u;', 'colorOut = u;', 'm2:u=1,0,0,1'),
        ]
        extra, body, spec = rng.choice(forms)
        fs = f'''#version 300 es
precision highp float;
{extra}
out vec4 colorOut;
void main() {{ {body} }}'''
        return corpus.shader_request(False, corpus.simple_vertex(False), fs, spec)
    if kind in (14, 15):
        fs = '#version 300 es\nprecision highp float;\nout vec4 colorOut;\n'
        if kind == 14:
            fs += '/* comment \\\n   continued */\n'
        else:
            fs += '// first \\\n// second\n'
        fs += 'void main() { colorOut = vec4(0.25, 0.5, 0.75, 1.0); }'
        return corpus.shader_request(False, corpus.simple_vertex(False), fs)
    if kind == 16:
        body = rng.choice([
            'int x = 1; x <<= 32; int v = x;',
            'int x = 1; x /= 0; int v = x;',
            'int x = 7; x %= (-4); int v = x;',
        ])
        return corpus.edge_request(False, body + '\n  ' + corpus.INT_ENCODE)
    if rng.randrange(2):
        return corpus.edge_request(False, encoded(
            f'int v=0; for (int i=0; i<1; i++) {{ int la={s32lit(x)}; int lb={s32lit(y)}; v=la {op} lb; }}'))
    float_kind = rng.randrange(9)
    if float_kind == 0:
        bits = rng.choice([bytes([0x01, 0x00, 0x00, 0x00]), bytes([0x01, 0x00, 0x00, 0x80]),
                           bytes([0x02, 0x00, 0x00, 0x00]), bytes([0x02, 0x00, 0x00, 0x80])])
        return corpus.partial_request(False, 1, bits, [17, 34, 51, 68])
    if float_kind == 1:
        value = rng.choice(['1.4e-45', '-1.4e-45', '2.8e-45', '-2.8e-45', '1e-40', '-1e-40'])
        return corpus.edge_request(False, 'colorOut = vec4(u, 0.0, 0.0, 1.0);',
                                   'uniform float u;', f'f1:u={value}')
    if float_kind == 2:
        return corpus.edge_request(False, 'float x = 1.0e-45; colorOut = vec4(x, 0.0, 0.0, 1.0);')
    if float_kind == 3:
        return corpus.edge_request(False,
            'float x = 1.0 / 3.4028234663852886e38; colorOut = vec4(x, 0.0, 0.0, 1.0);')
    if float_kind == 4:
        return corpus.edge_request(False,
            'float x = 1.0 / u; colorOut = vec4(x, 0.0, 0.0, 1.0);',
            'uniform float u;', 'f1:u=3.4028234663852886e38')
    if float_kind == 5:
        loop = rng.choice([
            'int n = 0; for (float z = 2.0e-38; z > 0.0; z -= 1.5e-38) { n++; } colorOut = vec4(float(n) / 4.0, 0.0, 0.0, 1.0);',
            'float y = 0.0; for (float z = 2.0e-38; z > 0.0; z -= 1.5e-38) { y = z * 1.0e38; } colorOut = vec4(y / 255.0, 0.0, 0.0, 1.0);',
            'int n = 0; for (float z = 2.0e-38; z > 0.0; z += u) { n++; } colorOut = vec4(float(n) / 4.0, 0.0, 0.0, 1.0);',
        ])
        spec = 'f1:u=-1.5e-38' if 'z += u' in loop else ''
        extra = 'uniform float u;' if spec else ''
        return corpus.edge_request(False, loop, extra, spec)
    if float_kind == 6:
        min_f = 1.17549435e-38
        vs = '''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
layout(location = 1) in float a_val;
out float v_val;
void main() { v_val = a_val; gl_Position = vec4(a_pos, 0.0, 1.0); }'''
        body = rng.choice([
            'colorOut = vec4((v_val > 0.0) ? 1.0 : 0.0, (v_val < 0.0) ? 1.0 : 0.0, (v_val == 0.0) ? 1.0 : 0.0, 1.0);',
            'colorOut = vec4(v_val * 1.0e38 / 255.0, 0.0, 0.0, 1.0);',
        ])
        fs = f'''#version 300 es
precision highp float;
in float v_val;
out vec4 colorOut;
void main() {{ {body} }}'''
        buffer = struct.pack('<3f', -1.0, -1.0, min_f) + struct.pack('<3f', 3.0, -1.0, -min_f) + struct.pack('<3f', -1.0, 3.0, min_f)
        return corpus.make_request([0, 0, 16, 16], [9, 9, 9, 255], 4, 1, 3, 0, [],
                                   [(0, 2, 12, 0, 0), (1, 1, 12, 8, 0)], buffer, '', vs, fs)
    if float_kind == 7:
        body = rng.choice([
            'float x = u / 2.0; colorOut = vec4(x, 0.0, 0.0, 1.0);',
            'float x = u * 0.75; colorOut = vec4(x, 0.0, 0.0, 1.0);',
        ])
        return corpus.edge_request(False, body, 'uniform float u;', 'f1:u=1.17549435e-38')
    min_f = 1.17549435e-38
    vs = '''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
layout(location = 1) in float a_val;
out vec4 v_color;
void main() {
  float x = a_val * 0.5;
  v_color = vec4(x * 1.0e38, 0.0, 0.0, 1.0);
  gl_Position = vec4(a_pos, 0.0, 1.0);
}'''
    fs = '''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 colorOut;
void main() { colorOut = v_color; }'''
    buffer = struct.pack('<3f', -1.0, -1.0, min_f) + struct.pack('<3f', 3.0, -1.0, min_f) + struct.pack('<3f', -1.0, 3.0, min_f)
    return corpus.make_request([0, 0, 16, 16], [17, 34, 51, 68], 4, 1, 3, 0, [],
                               [(0, 2, 12, 0, 0), (1, 1, 12, 8, 0)], buffer, '', vs, fs)



_NUMBER_SPELLINGS = [
    '0.0', '-0.0', '1.0', '-1.0', '2.0', '-2.0', '0.5', '-0.5', '0.25', '0.125', '3.0', '7.0',
    '1.0e-38', '1.17549435e-38', '-1.17549435e-38', '1.1754944e-38', '3.5264827722071697e-38',
    '8.228459895236627e-38', '3.4028234663852886e38', '-3.4028234663852886e38',
    '1.0e20', '-1.0e20', '1.0e14', 'Infinity', '-Infinity', 'NaN', '+Infinity', '+NaN', '-NaN',
    '0x10', '0X1f', '0b101', '0o17', '+1.5', '.5', '1.', '1e-2', '1.0E+2',
    '  1.0  ', '\t2.5\t', '1_0', '0x1_0', '1_0.0', '1e', '0x', '', '1e+', '0x1p3',
]

_CONST_NUMBERS = [
    '0.0', '-0.0', '1.0', '-1.0', '2.0', '-2.0', '0.5', '-0.5', '0.25', '7.0',
    '1.0e-38', '-1.0e-38', '1.17549435e-38', '-1.17549435e-38', '3.4028234e38',
    '-3.4028234e38', '1.0e20', '-1.0e20', '1.0e14', '-1.0e14',
]


_FUZZ_SMALL_TRI = [(-0.12, -0.12), (0.0, -0.12), (-0.12, 0.0)]


def _fuzz_shader_request(body, extra='', spec=''):
    vs = '''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
void main() { gl_Position = vec4(a_pos, 0.0, 1.0); }'''
    fs = f'''#version 300 es
precision highp float;
{extra}
out vec4 colorOut;
void main() {{
  {body}
}}'''
    buffer = b''.join(struct.pack('<2f', x, y) for x, y in _FUZZ_SMALL_TRI)
    return corpus.make_request([0, 0, 16, 16], [17, 34, 51, 68], 4, 1, 3, 0, [],
                               [(0, 2, 8, 0, 0)], buffer, spec, vs, fs)


def _float_expr_case(rng: random.Random, expr: str, extra: str = '', spec: str = '',
                     vector: int = 0) -> bytes:
    if vector == 0:
        body = f'colorOut = vec4({expr}, 0.0, 0.0, 1.0);'
    elif vector == 2:
        body = f'vec2 r = {expr}; colorOut = vec4(r, 0.0, 1.0);'
    else:
        body = f'vec3 r = {expr}; colorOut = vec4(r, 1.0);'
    return _fuzz_shader_request(body, extra, spec)


def loop_decrement_case(rng: random.Random) -> bytes:
    kind = rng.randrange(12)
    if kind == 0:
        start, end, op, step = rng.choice([(0, 3, '<', 'i++'), (3, 0, '>', 'i--'),
                                           (0, 4, '<', '++i'), (4, 0, '>', '--i'),
                                           (8, 2, '>', 'i -= 2'), (-2, 1, '<', 'i += 1')])
        body = f'int n = 0; for (int i = {start}; i {op} {end}; {step}) {{ n += 1; }} colorOut = vec4(float(n) / 16.0, 0.0, 0.0, 1.0);'
        return _fuzz_shader_request(body)
    if kind == 1:
        start, end, op, step = rng.choice([(8.0, 0.0, '>', 'z -= 0.5'), (0.0, 2.0, '<', 'z += 0.25'),
                                           (4.0, 0.0, '>', 'z--'), (0.0, 4.0, '<', 'z++'),
                                           (1.0, 0.0, '>', '--z'), (0.0, 1.0, '<', '++z')])
        body = (f'float y = 0.0; for (float z = {start}; z {op} {end}; {step}) {{ y += z * 0.125; }} '
                'colorOut = vec4(y / 8.0, 0.0, 0.0, 1.0);')
        return _fuzz_shader_request(body)
    if kind == 2:
        op = rng.choice(['--', '++'])
        prefix = rng.choice([True, False])
        stmt = f'{op}d' if prefix else f'd{op}'
        init = rng.choice([1, 2, 3, -1])
        body = f'int d = {init}; {stmt}; int q = 8 / d; colorOut = vec4(float(q) / 16.0, 0.0, 0.0, 1.0);'
        return _fuzz_shader_request(body)
    if kind == 3:
        op = rng.choice(['--', '++'])
        prefix = rng.choice([True, False])
        stmt = f'{op}x' if prefix else f'x{op}'
        init = rng.choice(['5.0', '4.0', '2.0', '8.0'])
        body = f'float x = {init}; {stmt}; colorOut = vec4(x / 8.0, 0.0, 0.0, 1.0);'
        return _fuzz_shader_request(body)
    if kind == 4:
        body = rng.choice([
            'int n = 0; for (int i = 2; i > 0; i--) { n++; } colorOut = vec4(float(n) / 8.0, 0.0, 0.0, 1.0);',
            'int n = 0; for (int i = 0; i < 2; i++) { n++; } colorOut = vec4(float(n) / 8.0, 0.0, 0.0, 1.0);',
            'float y = 0.0; for (int i = 3; i > 0; i--) { y += 0.25; } colorOut = vec4(y, 0.0, 0.0, 1.0);',
        ])
        return _fuzz_shader_request(body)
    if kind == 5:
        body = 'int n = 0; for (int i = 2; i > 0; i--) { n++; } colorOut = vec4(float(n) / 8.0, 0.0, 0.0, 1.0);'
        if rng.randrange(2):
            body = 'float y = 0.0; for (float z = 1.0; z > 0.0; z--) { y += z; } colorOut = vec4(y / 4.0, 0.0, 0.0, 1.0);'
        return _fuzz_shader_request(body)
    if kind == 6:
        body = rng.choice([
            'int d = 1; d--; int q = 8 / d; colorOut = vec4(float(q), 0.0, 0.0, 1.0);',
            'int d = 2; --d; int q = 8 / d; colorOut = vec4(float(q), 0.0, 0.0, 1.0);',
            'int d = 0; d++; int q = 8 / d; colorOut = vec4(float(q), 0.0, 0.0, 1.0);',
            'int d = 2; d--; d--; int q = 8 / d; colorOut = vec4(float(q), 0.0, 0.0, 1.0);',
        ])
        return _fuzz_shader_request(body)
    if kind == 7:
        body = (f'float x = {rng.choice(_CONST_NUMBERS)}; x--; '
                'float y = x * 1.0e-38; colorOut = vec4(y, 0.0, 0.0, 1.0);')
        return _fuzz_shader_request(body)
    if kind == 8:
        body = (f'float x = {rng.choice(_CONST_NUMBERS)}; --x; '
                'float y = x * 1.0e-38; colorOut = vec4(y, 0.0, 0.0, 1.0);')
        return _fuzz_shader_request(body)
    if kind == 9:
        body = ('int n = 0; for (int i = 0; i < 3; i++) { int d = 2; d--; if (i == 1) d--; n += d; } '
                'colorOut = vec4(float(n) / 8.0, 0.0, 0.0, 1.0);')
        return _fuzz_shader_request(body)
    if kind == 10:
        body = ('float y = 1.0; for (float z = 4.0; z > 0.0; z -= 0.5) { y = y * 0.75 + z * 0.125; } '
                'colorOut = vec4(y / 8.0, 0.0, 0.0, 1.0);')
        return _fuzz_shader_request(body)
    body = rng.choice([
        'int a = 2; int b = a--; int c = a--; colorOut = vec4(float(b + c) / 8.0, 0.0, 0.0, 1.0);',
        'int a = 2; int b = --a; int c = --a; colorOut = vec4(float(b + c) / 8.0, 0.0, 0.0, 1.0);',
        'float a = 2.0; float b = a--; float c = --a; colorOut = vec4((b + c) / 8.0, 0.0, 0.0, 1.0);',
    ])
    return _fuzz_shader_request(body)


def constant_division_case(rng: random.Random) -> bytes:
    value = rng.choice(['3.5264827722071697e-38', '8.228459895236627e-38', '1.17549435e-38',
                        '1.1754944e-38', '3.0', '7.0', '-2.0', '0.0', '1.0e38', 'Infinity', 'NaN', '1_0'])
    divisor = rng.choice(['3.0', '7.0', '2.0', '-3.0', '0.25', '1.0 + 2.0', '(2.0 + 5.0)'])
    kind = rng.randrange(10)
    if kind == 0:
        return _fuzz_shader_request('float x = u / ' + divisor + '; colorOut = vec4(x, 0.0, 0.0, 1.0);',
                                    'uniform float u;', f'f1:u={value}')
    if kind == 1:
        return _fuzz_shader_request('vec2 x = vec2(u, u) / ' + divisor + '; colorOut = vec4(x, 0.0, 1.0);',
                                    'uniform float u;', f'f1:u={value}')
    if kind == 2:
        denom = rng.choice(['3.0', '7.0'])
        return _fuzz_shader_request(f'const float k = {denom}; float x = u / k; colorOut = vec4(x, 0.0, 0.0, 1.0);',
                                    'uniform float u;', f'f1:u={value}')
    if kind == 3:
        return _fuzz_shader_request('float x = u; x /= ' + divisor + '; colorOut = vec4(x, 0.0, 0.0, 1.0);',
                                    'uniform float u;', f'f1:u={value}')
    if kind == 4:
        return _fuzz_shader_request('vec3 x = vec3(u); x /= 3.0; colorOut = vec4(x, 1.0);',
                                    'uniform float u;', f'f1:u={value}')
    if kind == 5:
        denom = rng.choice(['3.0', '7.0', '0.25', '1.0e38'])
        return _fuzz_shader_request(f'float x = {value if value not in ("Infinity", "NaN", "1_0") else "1.0"} / {denom}; '
                                    'colorOut = vec4(x, 0.0, 0.0, 1.0);')
    if kind == 6:
        return _fuzz_shader_request(
            f'float x = u / {divisor} / {rng.choice(["2.0", "3.0", "7.0"])}; '
            'colorOut = vec4(x, 0.0, 0.0, 1.0);', 'uniform float u;', f'f1:u={value}')
    if kind == 7:
        return _fuzz_shader_request(
            'float x = u / 3.0 + u / 7.0; colorOut = vec4(x, 0.0, 0.0, 1.0);',
            'uniform float u;', f'f1:u={value}')
    if kind == 8:
        return _fuzz_shader_request(
            'mat2 m = mat2(1.0, 0.0, 0.0, 1.0); mat2 x = m / 3.0; colorOut = vec4(x[0][0], x[1][1], 0.0, 1.0);')
    return _fuzz_shader_request(
        f'float x = 1.0; for (int i = 0; i < 3; i++) {{ x = x / 3.0; }} '
        f'float y = u / 7.0 + x; colorOut = vec4(y, 0.0, 0.0, 1.0);',
        'uniform float u;', f'f1:u={value}')


def builtin_edge_case(rng: random.Random) -> bytes:
    numbers = [
        '0.0', '-0.0', '1.0', '-1.0', '2.0', '-2.0', '0.5', '-0.5', '0.25', '0.75', '3.0', '7.0',
        '1.0e-38', '-1.0e-38', '1.17549435e-38', '-1.17549435e-38',
        '3.4028234e38', '-3.4028234e38', '1.0e20', '-1.0e20', '1.0e14', '-1.0e14',
    ]
    unary = ['radians', 'degrees', 'sin', 'cos', 'tan', 'asin', 'acos', 'atan',
             'exp', 'log', 'exp2', 'log2', 'sqrt', 'inversesqrt', 'abs', 'sign',
             'floor', 'ceil', 'fract']
    binary = ['pow', 'mod', 'atan', 'min', 'max', 'step']
    use_uniform = rng.randrange(2) == 0
    if use_uniform:
        arg = 'u'
        extra = 'uniform float u;'
        spec = f'f1:u={rng.choice(_NUMBER_SPELLINGS)}'
    else:
        arg = rng.choice(numbers)
        extra = ''
        spec = ''
    kind = rng.randrange(6)
    if kind == 0:
        name = rng.choice(unary)
        expr = f'{name}({arg})'
    elif kind == 1:
        name = rng.choice(binary)
        other = rng.choice(numbers) if not use_uniform or rng.randrange(2) else 'u'
        expr = f'{name}({arg}, {other})'
    elif kind == 2:
        name = rng.choice(['clamp', 'mix', 'smoothstep', 'step'])
        if name == 'clamp':
            expr = f'clamp({arg}, {rng.choice(numbers)}, {rng.choice(numbers)})'
        elif name == 'mix':
            expr = f'mix({arg}, {rng.choice(numbers)}, {rng.choice(numbers)})'
        elif name == 'smoothstep':
            expr = f'smoothstep({rng.choice(numbers)}, {rng.choice(numbers)}, {arg})'
        else:
            expr = f'step({rng.choice(numbers)}, {arg})'
    elif kind == 3:
        name = rng.choice(['length', 'normalize', 'reflect', 'refract', 'faceforward', 'dot', 'distance', 'cross'])
        a = rng.choice(numbers)
        b = rng.choice(numbers)
        c = rng.choice(numbers)
        if name in ('length',):
            expr = f'length(vec2({arg}, {b}))'
        elif name == 'normalize':
            expr = f'normalize(vec2({arg}, {b}))'
        elif name == 'reflect':
            expr = f'reflect(vec2({arg}, {b}), vec2({c}, {rng.choice(numbers)}))'
        elif name == 'refract':
            expr = f'refract(vec2({arg}, {b}), vec2({c}, {rng.choice(numbers)}), {rng.choice(numbers)})'
        elif name == 'faceforward':
            expr = f'faceforward(vec3({arg}, {a}, {b}), vec3({c}, 1.0, 0.5), vec3(-1.0, 0.25, 2.0))'
        elif name == 'dot':
            expr = f'dot(vec2({arg}, {a}), vec2({b}, {c}))'
        elif name == 'distance':
            expr = f'distance(vec2({arg}, {a}), vec2({b}, {c}))'
        else:
            expr = f'cross(vec3({arg}, {a}, {b}), vec3({c}, 1.0, 0.5))'
        vector = 3 if name in ('faceforward', 'cross') else 2
        if vector == 3:
            body = f'vec3 r = {expr}; colorOut = vec4(r, 1.0);'
        else:
            body = f'vec2 r = {expr}; colorOut = vec4(r, 0.0, 1.0);'
        return _fuzz_shader_request(body, extra, spec)
    elif kind == 4:
        expr = rng.choice([
            f'{rng.choice(unary)}({arg})',
            f'pow({arg}, {rng.choice(numbers)})',
            f'atan({arg}, {rng.choice(numbers)})',
        ])
    else:
        expr = f'{rng.choice(binary)}({arg}, {rng.choice(numbers)})'
    return _fuzz_shader_request(f'colorOut = vec4({expr}, 0.0, 0.0, 1.0);', extra, spec)


def vector_builtin_case(rng: random.Random) -> bytes:
    a = rng.choice(_CONST_NUMBERS)
    b = rng.choice(_CONST_NUMBERS)
    c = rng.choice(_CONST_NUMBERS)
    d = rng.choice(_CONST_NUMBERS)
    kind = rng.randrange(12)
    if kind == 0:
        return _float_expr_case(rng, f'dot(vec2({a}, {b}), vec2({c}, {d}))')
    if kind == 1:
        return _float_expr_case(rng, f'distance(vec2({a}, {b}), vec2({c}, {d}))')
    if kind == 2:
        return _float_expr_case(rng, f'normalize(vec2({a}, {b}))', vector=2)
    if kind == 3:
        return _float_expr_case(rng, f'normalize(vec3({a}, {b}, {c}))', vector=3)
    if kind == 4:
        return _float_expr_case(rng, f'reflect(vec2({a}, {b}), vec2({c}, {d}))', vector=2)
    if kind == 5:
        return _float_expr_case(rng, f'refract(vec2({a}, {b}), vec2({c}, {d}), {rng.choice(_CONST_NUMBERS)})', vector=2)
    if kind == 6:
        return _float_expr_case(rng, f'faceforward(vec3({a}, {b}, {c}), vec3({d}, 1.0, 0.5), vec3(-1.0, 0.25, 2.0))', vector=3)
    if kind == 7:
        return _float_expr_case(rng, f'cross(vec3({a}, {b}, {c}), vec3({d}, 1.0, 0.5))', vector=3)
    if kind == 8:
        return _float_expr_case(rng, f'vec2({a}, {b}) / {rng.choice(_CONST_NUMBERS)}', vector=2)
    if kind == 9:
        return _float_expr_case(rng, f'mat2({a}, {b}, {c}, {d}) * vec2(0.5, 0.25)', vector=2)
    if kind == 10:
        return _fuzz_shader_request(f'mat2 m = mat2({a}, {b}, {c}, {d}); mat2 n = matrixCompMult(m, mat2(0.5, 1.0, 1.0, 0.25)); '
                                    'colorOut = vec4(n[0][0], n[1][1], 0.0, 1.0);')
    return _fuzz_shader_request(
        f'vec2 v = abs(vec2({a}, {b})); vec2 w = sign(vec2({c}, {d})); vec2 q = floor(v) + ceil(w) + fract(v); '
        'colorOut = vec4(q, 0.0, 1.0);')


def deep_nesting_case(rng: random.Random) -> bytes:
    depth = rng.choice([1, 8, 32, 100, 128, 200, 255, 256, 300, 400])
    inner = rng.choice(['1.0', '0.25', '2.0', '-0.5', '1.0 + 0.0'])
    expr = '(' * depth + inner + ')' * depth
    if rng.randrange(2):
        expr = '+' * rng.randint(1, 8) + expr
    body = f'colorOut = vec4({expr} * 0.25, 0.0, 0.0, 1.0);'
    return _fuzz_shader_request(body)


def static_refusal_case(rng: random.Random) -> bytes:
    choices = [
        # loop bounds, init, step, index assignment, float loop step
        ('uniform int u;', 'int n = 0; for (int i = 0; i < u; i++) { n++; } colorOut = vec4(float(n), 0.0, 0.0, 1.0);', 'i1:u=3'),
        ('', 'int b = 3; int n = 0; for (int i = 0; i < b; i++) { n++; } colorOut = vec4(float(n), 0.0, 0.0, 1.0);', ''),
        ('uniform int u;', 'int n = 0; for (int i = 0; i < 3 && u > 0; i++) { n++; } colorOut = vec4(float(n), 0.0, 0.0, 1.0);', 'i1:u=1'),
        ('uniform int u;', 'int n = 0; for (int i = 0; i < 3; i += u) { n++; } colorOut = vec4(float(n), 0.0, 0.0, 1.0);', 'i1:u=1'),
        ('uniform int u;', 'int n = 0; for (int i = u; i < 3; i++) { n++; } colorOut = vec4(float(n), 0.0, 0.0, 1.0);', 'i1:u=0'),
        ('', 'int n = 0; for (int i = 0; i < 3; i++) { i = 1; n++; } colorOut = vec4(float(n), 0.0, 0.0, 1.0);', ''),
        ('', 'int n = 0; for (int i = 0; i < 3; i++) { i += 1; n++; } colorOut = vec4(float(n), 0.0, 0.0, 1.0);', ''),
        ('', 'int i = 0; for (i = 0; i < 3; i++) { } colorOut = vec4(1.0, 0.0, 0.0, 1.0);', ''),
        ('', 'for (int i = 0, j = 0; i < 3; i++) { } colorOut = vec4(1.0, 0.0, 0.0, 1.0);', ''),
        ('', 'for (; ; ) { break; } colorOut = vec4(1.0, 0.0, 0.0, 1.0);', ''),
        ('', 'for (int i = 0; i < 3; ) { } colorOut = vec4(1.0, 0.0, 0.0, 1.0);', ''),
        ('', 'int n = 0; while (n < 3) { n++; } colorOut = vec4(1.0, 0.0, 0.0, 1.0);', ''),
        ('', 'int n = 0; do { n++; } while (n < 3); colorOut = vec4(1.0, 0.0, 0.0, 1.0);', ''),
        ('', 'for (bool b = false; b; b = false) { } colorOut = vec4(1.0, 0.0, 0.0, 1.0);', ''),
        # dynamic indices
        ('uniform int u;', 'float a[3]; a[0]=1.0; a[1]=2.0; a[2]=3.0; colorOut = vec4(a[u], 0.0, 0.0, 1.0);', 'i1:u=2'),
        ('uniform int u;', 'vec3 v = vec3(1.0, 2.0, 3.0); colorOut = vec4(v[u], 0.0, 0.0, 1.0);', 'i1:u=2'),
        ('uniform int u;', 'mat2 m = mat2(1.0, 2.0, 3.0, 4.0); colorOut = vec4(m[u], 0.0, 1.0);', 'i1:u=1'),
        ('', 'float a[2]; colorOut = vec4(a[2], 0.0, 0.0, 1.0);', ''),
        ('', 'float a[2]; colorOut = vec4(a[-1], 0.0, 0.0, 1.0);', ''),
        ('', 'vec2 v = vec2(1.0); colorOut = vec4(v[2], 0.0, 0.0, 1.0);', ''),
        # declaration and qualifier refusals
        ('uniform float u;', 'const float k; colorOut = vec4(k, 0.0, 0.0, 1.0);', 'f1:u=1.0'),
        ('uniform float u;', 'const float k = u; colorOut = vec4(k, 0.0, 0.0, 1.0);', 'f1:u=1.0'),
        ('uniform float u;', 'float a[2] = float[2](1.0, 2.0); colorOut = vec4(a[0], 0.0, 0.0, 1.0);', 'f1:u=1.0'),
        ('', 'uniform float x = 1.0; out vec4 colorOut2; void main() { colorOut = vec4(x); }', ''),
        ('uniform float u;', 'uniform float u = 1.0; colorOut = vec4(u);', 'f1:u=1.0'),
        # l-values and type errors
        ('', 'const int k = 1; k = 2; colorOut = vec4(float(k), 0.0, 0.0, 1.0);', ''),
        ('uniform int u;', 'u = 2; colorOut = vec4(float(u), 0.0, 0.0, 1.0);', 'i1:u=1'),
        ('', 'int x = 1; 1 = x; colorOut = vec4(float(x), 0.0, 0.0, 1.0);', ''),
        ('', 'int x = 1; (x > 0 ? x : 1) = 2; colorOut = vec4(float(x), 0.0, 0.0, 1.0);', ''),
        ('', 'int x = 1; (true ? x : 2) = 2; colorOut = vec4(float(x), 0.0, 0.0, 1.0);', ''),
        ('', 'int x = 1; x += 1.0; colorOut = vec4(float(x), 0.0, 0.0, 1.0);', ''),
        ('', 'int x = 1; x *= 2.0; colorOut = vec4(float(x), 0.0, 0.0, 1.0);', ''),
        ('', 'vec2 v = vec2(1.0); v = 1.0; colorOut = vec4(v, 0.0, 1.0);', ''),
        ('', 'vec2 v = vec2(1.0); v += 1.0; colorOut = vec4(v, 0.0, 1.0);', ''),
        ('', 'float x = 1; colorOut = vec4(x, 0.0, 0.0, 1.0);', ''),
        ('', 'int x = 1.0; colorOut = vec4(float(x), 0.0, 0.0, 1.0);', ''),
        ('', 'vec2 v = 1.0; colorOut = vec4(v, 0.0, 1.0);', ''),
        ('', 'colorOut = vec4(float(1) + 2.0, 0.0, 0.0, 1.0);', ''),
        ('', 'colorOut = vec4(1.0 % 2.0, 0.0, 0.0, 1.0);', ''),
        ('', 'colorOut = vec4(1.0 & 2.0, 0.0, 0.0, 1.0);', ''),
        ('', 'vec2 v = vec2(1.0); colorOut = vec4(v.x, v.y, 0.0, 1.0) = vec4(1.0);', ''),
        ('', 'int x = 1; colorOut = vec4(float(x++ + 1), 0.0, 0.0, 1.0);', ''),
        ('', 'float x = 1.0; int y = 2; x = true ? x : y; colorOut = vec4(x, 0.0, 0.0, 1.0);', ''),
        # constructors and functions
        ('', 'colorOut = vec4(vec2(1.0, 2.0), 0.0, 1.0); vec2 v = vec2();', ''),
        ('', 'colorOut = vec4(1.0, 0.0, 0.0, 1.0); vec2 v = vec2(vec3(1.0));', ''),
        ('', 'colorOut = vec4(1.0, 0.0, 0.0, 1.0); vec3 v = vec3(vec2(1.0));', ''),
        ('', 'colorOut = vec4(1.0, 0.0, 0.0, 1.0); mat2 m = mat2(mat3(1.0), 2.0);', ''),
        ('', 'colorOut = vec4(1.0, 0.0, 0.0, 1.0); vec2 v = vec2(1.0, 2.0, 3.0);', ''),
        ('', 'colorOut = vec4(1.0, 0.0, 0.0, 1.0); vec2 v = vec2(1.0, 2.0, 3.0);', ''),
        ('', 'colorOut = vec4(1.0, 0.0, 0.0, 1.0); vec2 v = vec2(vec3(1.0));', ''),
        ('', 'struct S { float x; }; S s = S(1.0, 2.0); colorOut = vec4(s.x, 0.0, 0.0, 1.0);', ''),
        ('', 'struct S { float x; }; S s = S(1); colorOut = vec4(s.x, 0.0, 0.0, 1.0);', ''),
        ('', 'struct S { float x; }; colorOut = vec4(S().x, 0.0, 0.0, 1.0);', ''),
        ('', 'void f(float x) {} colorOut = vec4(1.0, 0.0, 0.0, 1.0); void main() { f(); }', ''),
        ('', 'float f(float x) { return x; } void main() { colorOut = vec4(f(1.0, 2.0), 0.0, 0.0, 1.0); }', ''),
        # builtins and functions outside subset
        ('uniform sampler2D s;', 'colorOut = vec4(texture(s, vec3(0.5)), 0.0);', ''),
        ('uniform samplerCube s;', 'colorOut = vec4(texture(s, vec2(0.5)), 0.0);', ''),
        ('', 'colorOut = vec4(texture2D(vec2(0.5)), 0.0, 0.0, 1.0);', ''),
        ('', 'colorOut = vec4(dFdx(1.0), 0.0, 0.0, 1.0);', ''),
        ('', 'colorOut = vec4(1.0); colorOut.x = 2.0;', ''),
        # fragment interface variations
        ('', 'colorOut = vec4(1.0);', ''),
        ('', 'vec4 c = vec4(1.0); colorOut = c;', ''),
    ]
    extra, body, spec = rng.choice(choices)
    if body.startswith('#version'):
        return _fuzz_shader_request(body, extra, spec)
    return _fuzz_shader_request(body, extra, spec)


def js_number_case(rng: random.Random) -> bytes:
    value = rng.choice(_NUMBER_SPELLINGS)
    kind = rng.randrange(8)
    if kind == 0:
        body = 'float x = u * 1.0e-14 * 1.0e-14 * 1.0e-12; colorOut = vec4(x, 0.0, 0.0, 1.0);'
        extra, spec = 'uniform float u;', f'f1:u={value}'
    elif kind == 1:
        body = 'float x = u * 0.5; colorOut = vec4(x, 0.0, 0.0, 1.0);'
        extra, spec = 'uniform float u;', f'f1:u={value}'
    elif kind == 2:
        body = 'float x = u * 0.25 + 0.25; colorOut = vec4(x, 0.0, 0.0, 1.0);'
        extra, spec = 'uniform float u;', f'f1:u={value}'
    elif kind == 3:
        body = 'float x = u / 3.0; colorOut = vec4(x, 0.0, 0.0, 1.0);'
        extra, spec = 'uniform float u;', f'f1:u={value}'
    elif kind == 4:
        body = 'vec2 x = vec2(u, -u); colorOut = vec4(x, 0.0, 1.0);'
        extra, spec = 'uniform float u;', f'f1:u={value}'
    elif kind == 5:
        body = 'int x = u; colorOut = vec4(float(x & 255) / 255.0, 0.0, 0.0, 1.0);'
        extra, spec = 'uniform int u;', f'i1:u={value}'
    elif kind == 6:
        body = 'float x = u > 0.0 ? 1.0 : 0.0; colorOut = vec4(x, 0.0, 0.0, 1.0);'
        extra, spec = 'uniform float u;', f'f1:u={value}'
    else:
        body = 'float x = u + 1.0; colorOut = vec4(x * 0.25, 0.0, 0.0, 1.0);'
        extra, spec = 'uniform float u;', f'f1:u={value}'
    return _fuzz_shader_request(body, extra, spec)


def run_loop(seed: int, cases: int, rng: random.Random, normal, edge) -> None:
    timeout = fuzzdriver.positive('PEER_TIMEOUT_SECS', fuzzdriver.DEFAULT_TIMEOUT_SECS)
    max_output = fuzzdriver.positive('PEER_MAX_OUTPUT', fuzzdriver.DEFAULT_MAX_OUTPUT)
    paths = {'oracle': os.environ['FUZZ_ORACLE'], 'candidate': os.environ['FUZZ_CANDIDATE']}
    identities = '\n'.join(fuzzdriver.identity(role, path) for role, path in paths.items())
    print(f'fuzz box=webgl2 seed={seed} cases={cases}', flush=True)
    started = time.monotonic()
    peers, completed, failure, record = [], 0, None, b''
    saved = pathlib.Path(f'.work/tmp/fuzz-webgl2-{seed}-case0.bin')
    try:
        for role, path in paths.items():
            peer = fuzzdriver.Peer(role, path, timeout, max_output)
            peers.append(peer)
            peer.handshake()
        oracle, candidate = peers
        for index in range(cases):
            record = b''
            saved = pathlib.Path(f'.work/tmp/fuzz-webgl2-{seed}-case{index}.bin')
            record = edge(rng) if rng.randrange(100) < 15 else normal(rng)
            fuzzdriver.preserve(record, saved)
            try:
                guard_refused = seam.declared_refusal(record)
            except Exception as error:
                failure = (f'guard error\nrequest hex={record.hex()}\n'
                           f'{type(error).__name__}: {error}')
                break
            actual = candidate.ask(record)
            candidate_refused = actual == b'\x00'
            if guard_refused != candidate_refused:
                failure = (f'guard disagreement\nguard={guard_refused} '
                           f'candidate_refused={candidate_refused}\n'
                           f'candidate hex={actual.hex()}')
                break
            expected = oracle.ask(record)
            if guard_refused:
                if expected != b'\x00':
                    failure = (f'guard refused but oracle returned bytes\n'
                               f'oracle hex={expected.hex()}\ncandidate hex={actual.hex()}')
                    break
            elif actual != expected:
                failure = (f'byte divergence\noracle hex={expected.hex()}\n'
                           f'candidate hex={actual.hex()}\nguard={guard_refused}')
                break
            saved.unlink(missing_ok=True)
            completed += 1
        else:
            for peer in peers:
                peer.finish()
    except fuzzdriver.PeerFailure as error:
        failure = str(error)
    except Exception as error:
        failure = f'{type(error).__name__}: {error}'
    finally:
        for peer in peers:
            try:
                peer.stop()
            except Exception as error:
                if failure is None:
                    failure = f'peer cleanup: {type(error).__name__}: {error}'
        try:
            pathlib.Path(os.environ['FUZZ_RESULT']).write_text(
                f'seed={seed}\nrequested={cases}\ncompleted={completed}\n')
        except Exception as error:
            if failure is None:
                failure = f'result write: {type(error).__name__}: {error}'
    if failure is not None:
        fuzzdriver.preserve(record, saved)
        print(f'{failure}\nseed={seed} case={completed} request hex={record.hex()}\n{identities}\nsaved {saved}',
              file=sys.stderr, flush=True)
        raise SystemExit(1)
    print(f'fuzz passed {completed} cases seed={seed} elapsed={time.monotonic() - started:.2f}s', flush=True)


def main() -> None:
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)

    def generate_normal(r: random.Random) -> bytes:
        roll = r.randrange(100)
        if roll < 18:
            return corpus.generate(r, False)
        if roll < 28:
            return boundary_case(r)
        if roll < 36:
            return near_float_case(r)
        if roll < 44:
            return loop_decrement_case(r)
        if roll < 52:
            return constant_division_case(r)
        if roll < 62:
            return builtin_edge_case(r)
        if roll < 70:
            return vector_builtin_case(r)
        if roll < 76:
            return deep_nesting_case(r)
        if roll < 82:
            return static_refusal_case(r)
        if roll < 88:
            return js_number_case(r)
        if roll < 93:
            request = build_mutable_request(r)
            fields = parse_wire(request)
            mutate_request(r, fields)
            return fields_to_wire(fields)
        if roll < 97:
            template = 9 if r.randrange(2) == 0 else None
            request = build_mutable_request(r, template)
            fields = parse_wire(request)
            mutate_shader(r, fields)
            return fields_to_wire(fields)
        if roll < 99:
            return corpus.malformed(r, False)
        base = corpus.generate(r, False)
        return raw_malformed_mutation(r, base)

    run_loop(seed, cases, rng, generate_normal, edge_case)


if __name__ == '__main__':
    main()
