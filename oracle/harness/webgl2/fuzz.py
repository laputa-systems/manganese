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
    kind = rng.randrange(10)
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
    if rng.randrange(2):
        return corpus.edge_request(False, encoded(
            f'int v=0; for (int i=0; i<1; i++) {{ int la={s32lit(x)}; int lb={s32lit(y)}; v=la {op} lb; }}'))
    float_kind = rng.randrange(5)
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
    return corpus.edge_request(False,
        'float x = 1.0 / u; colorOut = vec4(x, 0.0, 0.0, 1.0);',
        'uniform float u;', 'f1:u=3.4028234663852886e38')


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
            if rng.randrange(100) < 15:
                record = edge(rng)
                fuzzdriver.preserve(record, saved)
                actual = candidate.ask(record)
                if actual != b'\x00':
                    failure = f'declared refusal returned {actual.hex()}'
                    break
            else:
                record = normal(rng)
                fuzzdriver.preserve(record, saved)
                expected = oracle.ask(record)
                actual = candidate.ask(record)
                if expected != actual:
                    failure = f'divergence\noracle hex={expected.hex()}\ncandidate hex={actual.hex()}'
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
        if roll < 30:
            return corpus.generate(r, False)
        if roll < 55:
            request = build_mutable_request(r)
            fields = parse_wire(request)
            mutate_request(r, fields)
            return fields_to_wire(fields)
        if roll < 80:
            template = 9 if r.randrange(2) == 0 else None
            request = build_mutable_request(r, template)
            fields = parse_wire(request)
            mutate_shader(r, fields)
            return fields_to_wire(fields)
        if roll < 95:
            return corpus.malformed(r, False)
        base = corpus.generate(r, False)
        return raw_malformed_mutation(r, base)

    run_loop(seed, cases, rng, generate_normal, edge_case)


if __name__ == '__main__':
    main()
