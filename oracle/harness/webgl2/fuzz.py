#!/usr/bin/env -S python3 -B
import random
import re
import struct
import sys
from pathlib import Path

import corpus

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
    replacement = rng.choice(['-7', '-1', '0', '1', '2', '3', '4', '7', '31', '32', '33', '-2147483648'])
    return head + body[:match.start()] + replacement + body[match.end():]


def mutate_int_operators(rng: random.Random, text: str) -> str:
    pattern = re.compile(r'<<=|>>=|%=|<<|>>|%|~|&(?!&)|\|(?!\|)|\^')
    matches = list(pattern.finditer(text))
    if not matches:
        return text
    match = rng.choice(matches)
    replacement = rng.choice(['<<', '>>', '%', '&', '|', '^', '~', '/', '<<=', '>>=', '%='])
    return text[:match.start()] + replacement + text[match.end():]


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
               'float_mod', 'old_constant', 'reserved_sampler', 'int_ops', 'int_operands',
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
    elif choice == 'int_ops':
        new_fs = mutate_int_operators(rng, fs)
        vs = mutate_int_operators(rng, vs)
        fs = new_fs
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
            buffer.extend(bytes(rng.randrange(256) for _ in range(rng.randint(1, 3))))
        elif action == 2 and len(buffer) >= 4:
            off = rng.randrange(len(buffer) // 4) * 4
            value = rng.choice(corpus.POS_GRID + corpus.QCOL)
            buffer[off:off + 4] = struct.pack('<f', value)
        else:
            target = rng.choice([1, 2, 3, 5, 6, 7, 9, 10, 11, 13])
            if len(buffer) >= target:
                buffer = buffer[:target]
            else:
                buffer.extend(bytes(rng.randrange(256) for _ in range(target - len(buffer))))
        fields['buffer'] = bytes(buffer)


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


def main() -> None:
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)

    def generate(_oracle: fuzzdriver.Peer) -> bytes:
        roll = rng.randrange(100)
        if roll < 30:
            return corpus.generate(rng, False)
        if roll < 55:
            request = build_mutable_request(rng)
            fields = parse_wire(request)
            mutate_request(rng, fields)
            return fields_to_wire(fields)
        if roll < 80:
            template = 9 if rng.randrange(2) == 0 else None
            request = build_mutable_request(rng, template)
            fields = parse_wire(request)
            mutate_shader(rng, fields)
            return fields_to_wire(fields)
        if roll < 95:
            return corpus.malformed(rng, False)
        base = corpus.generate(rng, False)
        return raw_malformed_mutation(rng, base)

    fuzzdriver.run('webgl2', seed, cases, generate)


if __name__ == '__main__':
    main()
