#!/usr/bin/env -S python3 -B
import random
import sys
from pathlib import Path

import corpus

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import fuzzdriver


def main() -> None:
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)
    shader_rng = random.Random(seed)

    def generate_shader(_oracle: fuzzdriver.Peer) -> bytes:
        name = f't_{shader_rng.randrange(1 << 24):x}'
        vertex = corpus.DIAGNOSTIC_VERTEX
        fragment = corpus.DIAGNOSTIC_FRAGMENT
        value = f'{shader_rng.randrange(100)}.'
        line = shader_rng.randrange(1, 10000)
        file = shader_rng.randrange(1000)
        kind = shader_rng.randrange(8)
        if kind == 0:
            vertex = f'#define {name}(x) x\n' + vertex.replace('1.', f'{name}({value})')
        elif kind == 1:
            fragment = f'#line {line} {file}\n' + fragment.replace('1.', name)
        elif kind == 2:
            vertex = f'#line {line} {file}\n' + vertex.replace('{', f'{{float {name}={shader_rng.randrange(100)};')
        elif kind == 3:
            vertex = f'#line {line} {file}\n' + vertex.replace('{', f'{{int n=2;for(int {name}=0;{name}<n;{name}++){{}}')
        elif kind == 4:
            prefix = shader_rng.choice(['gl_', 'webgl_', '_webgl_', '_webgl'])
            vertex = f'#line {line} {file}\n' + vertex.replace('{', f'{{float {prefix}{name};')
        elif kind == 5:
            vertex = f'#extension GL_NO_{name} : {shader_rng.choice(["enable", "require"])}\n' + vertex
        elif kind == 6:
            count = shader_rng.choice([4095, 4096, 4097, 5000])
            vertex = f'uniform vec4 {name}[{count}];void main(){{gl_Position={name}[0];}}'
        else:
            vertex = f'#define {name}__x {value}\n' + vertex.replace('1.', f'{name}__x')
        return corpus.shader_request(vertex, fragment)

    def generate(_oracle: fuzzdriver.Peer) -> bytes:
        data = corpus.generate(rng)
        projected = rng.randrange(5) == 0
        if not projected:
            data = bytes([rng.choice((0, 32, 128, 160)) | data[0]]) + data[1:]
        if rng.randrange(2):
            data = corpus.indexed(data, rng, range(14))
        if rng.randrange(2):
            data = corpus.stateful(data, rng)
        if not projected and data[0] & 64 and rng.randrange(2):
            data = corpus.extended(data, rng)
        if projected:
            data = b'\xfe' + data
        if rng.randrange(32) == 0:
            return data[:rng.randrange(len(data))]
        return data

    fuzzdriver.run('webgl-diagnostics', seed, max(1, cases // 20), generate_shader)
    fuzzdriver.run('webgl', seed, cases, generate)


if __name__ == '__main__':
    main()
