#!/usr/bin/env -S python3 -B
import random
import sys
from pathlib import Path

import corpus

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import fuzzdriver


def _compact(source: str) -> str:
    return '\n'.join(line.strip() for line in source.splitlines() if line.strip())


def _render_programs() -> list[tuple[str, str]]:
    root = Path('crates/webgl/src')
    pairs = [
        ('triangle.vert', 'nearest.frag'),
        ('triangle.vert', 'dual.frag'),
        ('perspective.vert', 'nearest.frag'),
    ]
    programs = [(corpus.DIAGNOSTIC_VERTEX, corpus.DIAGNOSTIC_FRAGMENT)]
    for vs, fs in pairs:
        programs.append((_compact((root / vs).read_text()), _compact((root / fs).read_text())))
    return programs


def _insert_in_main(source: str, stmt: str) -> str:
    idx = source.index('main')
    brace = source.index('{', idx)
    return source[:brace + 1] + stmt + source[brace + 1:]


def _after_version(source: str, prefix: str) -> str:
    if source.startswith('#version 100\n'):
        return '#version 100\n' + prefix + source[len('#version 100\n'):]
    return prefix + source


def _strip_version(source: str) -> str:
    if source.startswith('#version 100\n'):
        return source[len('#version 100\n'):]
    return source


def main() -> None:
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)
    shader_rng = random.Random(seed)
    programs = _render_programs()

    def generate_shader(_oracle: fuzzdriver.Peer) -> bytes:
        name = f't_{shader_rng.randrange(1 << 24):x}'
        vertex, fragment = shader_rng.choice(programs)
        line = shader_rng.randrange(1, 10000)
        file = shader_rng.randrange(1000)
        value = f'{shader_rng.randrange(100)}.'
        int_val = shader_rng.randrange(100)
        kind = shader_rng.randrange(15)
        if kind == 0:
            vertex = _after_version(vertex, f'#define {name}(x) x\n')
            vertex = _insert_in_main(vertex, f'float m={name}({value});')
        elif kind == 1:
            if shader_rng.randrange(2):
                vertex = _after_version(_insert_in_main(vertex, 'float x=1.'), f'#line {line} {file}\n')
            else:
                fragment = _after_version(fragment[:-1], f'#line {line} {file}\n')
        elif kind == 2:
            if shader_rng.randrange(2):
                fragment = _after_version(_insert_in_main(fragment, f'float x={name};'), f'#line {line} {file}\n')
            else:
                vertex = _after_version(_insert_in_main(vertex, f'float x={name}(1.);'), f'#line {line} {file}\n')
        elif kind == 3:
            vertex = _after_version(_insert_in_main(vertex, f'float {name};float {name};'), f'#line {line} {file}\n')
        elif kind == 4:
            prefix = shader_rng.choice(['gl_', 'webgl_', '_webgl_', '_webgl', ''])
            suffix = '__x' if prefix == '' else ''
            vertex = _after_version(_insert_in_main(vertex, f'float {prefix}{name}{suffix};'), f'#line {line} {file}\n')
        elif kind == 5:
            if shader_rng.randrange(2):
                fragment = fragment.replace('precision mediump float;', '').replace('precision highp float;', '')
                if 'vec2 tiled' not in fragment:
                    fragment = _insert_in_main(fragment, 'float x=1.;')
                fragment = _after_version(fragment, f'#line {line} {file}\n')
            else:
                fragment = _after_version(fragment, f'#line {line} {file}\nprecision mediump bool;\n')
        elif kind == 6:
            stmt = shader_rng.choice([
                f'float {name}={int_val};',
                f'int {name}={int_val};float y;y={name};',
                'vec4 z=vec4(1.)+vec3(1.);',
                f'if({int_val}){{}}',
                'bool b=-true;',
            ])
            vertex = _after_version(_insert_in_main(vertex, stmt), f'#line {line} {file}\n')
        elif kind == 7:
            sub = shader_rng.randrange(3)
            if sub == 0:
                vertex = _after_version(_insert_in_main(vertex, f'{name}=1.;'), f'#line {line} {file}\nuniform float {name};\n')
            elif sub == 1:
                vertex = _after_version(_insert_in_main(vertex, f'{name}=1.;'), f'#line {line} {file}\nattribute float {name};\n')
            else:
                vertex = _after_version(_insert_in_main(vertex, 'discard;'), f'#line {line} {file}\n')
        elif kind == 8:
            vertex = _after_version(_insert_in_main(vertex, f'vec2 {name}=vec2(1.);float x={name}.z;'), f'#line {line} {file}\n')
        elif kind == 9:
            k = shader_rng.randrange(1, 20)
            stmt = shader_rng.choice([
                f'int n=2;for(int {name}=0;{name}<n;{name}++){{}}',
                f'for(int {name}=0;{name}<2;{name}={name}+1){{}}',
                f'for(int {name}=0;{name}<2;{name}++){{{name}=1;}}',
                f'int {name}=0;while({name}<2){{}}',
                f'int {name}=0;while({name}<2&&true){{}}',
                f'int {name}=0;while({name}==0||{name}==1){{}}',
                'while(true){}',
                f'while({k}=={k}){{}}',
                'while(!false){}',
                'while((true)){}',
                f'while({k}=={k + 1}){{}}',
                'do{}while(false);',
            ])
            vertex = _after_version(_insert_in_main(vertex, stmt), f'#line {line} {file}\n')
        elif kind == 10:
            k = shader_rng.randrange(1, 5)
            stmt = shader_rng.choice([
                f'float {name}[2];int idx=0;float x={name}[idx];',
                f'float {name}[2];float x={name}[-{k}];',
                f'float {name}[2];float x={name}[-({k})];',
                f'float {name}[2];float x={name}[1-{k + 1}];',
                f'float {name}[2];float x={name}[-2147483648];',
                f'float {name}[2];float x={name}[{k + 1}];',
                f'float {name}[2];float x={name}[({k})+2];',
            ])
            vertex = _after_version(_insert_in_main(vertex, stmt), f'#line {line} {file}\n')
        elif kind == 11:
            sub = shader_rng.randrange(3)
            if sub == 0:
                vertex = _after_version(_insert_in_main(vertex, f'{name}=vec2(1.);'), f'varying mediump vec2 {name};\n')
                fragment = _after_version(_insert_in_main(fragment, f'vec3 q={name};'), f'varying mediump vec3 {name};\n')
            elif sub == 1:
                vertex = _after_version(_insert_in_main(vertex, f'vec2 q={name};'), f'uniform vec2 {name};\n')
                fragment = _after_version(_insert_in_main(fragment, f'vec3 q={name};'), f'uniform mediump vec3 {name};\n')
            else:
                vertex = _after_version(_insert_in_main(vertex, f'float q={name};'), f'uniform highp float {name};\n')
                fragment = _after_version(_insert_in_main(fragment, f'float q={name};'), f'uniform lowp float {name};\n')
        elif kind == 12:
            sub = shader_rng.randrange(3)
            if sub == 0:
                count = shader_rng.choice([4095, 4096, 4097, 5000])
                vertex = f'uniform vec4 {name}[{count}];vec4 f(){{return {name}[0];}}void main(){{gl_Position=f();}}'
                fragment = corpus.DIAGNOSTIC_FRAGMENT
            elif sub == 1:
                count = shader_rng.choice([31, 32])
                vertex = f'varying vec4 {name}[{count}];void main(){{{name}[0]=vec4(1.);gl_Position=vec4(1.);}}'
                fragment = f'precision mediump float;varying vec4 {name}[{count}];void main(){{gl_FragColor=vec4(1.);if(true){{gl_FragColor={name}[0];}}}}'
            else:
                cond = shader_rng.choice(['true', 'false', '!true', '1==1'])
                vertex = (
                    'attribute vec4 a0,a1,a2,a3,a4,a5,a6,a7,a8,a9,b0,b1,b2,b3,b4,b5,b6;'
                    f'void main(){{gl_Position=vec4(1.);if({cond}){{gl_Position=a0+a1+a2+a3+a4+a5+a6+a7+a8+a9+b0+b1+b2+b3+b4+b5+b6;}}}}'
                )
                fragment = corpus.DIAGNOSTIC_FRAGMENT
        elif kind == 13:
            directive = shader_rng.choice([
                '#version 300 es\n',
                '#version 101\n',
                f'#extension GL_NO_{name} : require\n',
            ])
            if directive == '#version 300 es\n':
                vertex = directive + corpus.DIAGNOSTIC_VERTEX
                fragment = corpus.DIAGNOSTIC_FRAGMENT
            elif directive.startswith('#version'):
                vertex = directive + _strip_version(vertex)
            else:
                vertex = _after_version(vertex, directive)
        else:
            directive = shader_rng.choice([
                f'#extension GL_NO_{name} : enable\n',
                f'#define {name}__x {value}\n',
                f'#pragma {name}(on)\n',
            ])
            vertex = _after_version(vertex, directive)
        request = corpus.shader_request(vertex, fragment)
        if len(request) > 512:
            return corpus.shader_request(corpus.DIAGNOSTIC_VERTEX, corpus.DIAGNOSTIC_FRAGMENT)
        return request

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

    value_rng = random.Random(seed ^ 0x51a7e)

    def generate_value(_oracle: fuzzdriver.Peer) -> bytes:
        vals = [0.0, 0.25, 0.5, 0.75, 1.0]
        a, b, c = value_rng.choices(vals, k=3)
        kind = value_rng.randrange(10)
        vs = corpus.VALUE_VERTEX
        uni = ''
        if kind == 0:
            op = value_rng.choice(['+', '-', '*'])
            fs = f'precision highp float;void main(){{float x={a}{op}{b};gl_FragColor=vec4(x,{c},0.,1.);}}'
        elif kind == 1:
            n = value_rng.randrange(1, 7)
            br = value_rng.randrange(0, n + 1)
            fs = f'precision highp float;void main(){{float s=0.;for(int i=0;i<{n};i++){{if(i=={br})break;s+=.125;}}gl_FragColor=vec4(s,{a},0.,1.);}}'
        elif kind == 2:
            n = value_rng.randrange(1, 7)
            sk = value_rng.randrange(0, n)
            fs = f'precision highp float;void main(){{float s=0.;for(int i=0;i<{n};i++){{if(i=={sk})continue;s+=.125;}}gl_FragColor=vec4(s,{b},0.,1.);}}'
        elif kind == 3:
            fs = f'precision highp float;struct S{{float a;float b;}};void main(){{S s=S({a},{b});s.a+={c}*.5;gl_FragColor=vec4(s.a,s.b,0.,1.);}}'
        elif kind == 4:
            fs = f'precision highp float;void fn(inout float x){{x+={b}*.5;}}void main(){{float v={a};fn(v);gl_FragColor=vec4(v,{c},0.,1.);}}'
        elif kind == 5:
            cond = value_rng.choice(['true', 'false', 'gl_FragCoord.x<8.'])
            fs = f'precision highp float;void main(){{float x={a};float y={cond}?{b}:(x={c});gl_FragColor=vec4(x,y,0.,1.);}}'
        elif kind == 6:
            iv = value_rng.choice([0, 1, 5, 100, 65536, 16777216])
            fs = 'precision highp float;uniform int u;void main(){int r=u+1-u;int m=u*u;gl_FragColor=vec4(float(r)*.5,m==0?0.:.5,0.,1.);}'
            uni = f'i1:u={iv}'
        elif kind == 7:
            fs = f'precision highp float;uniform float u;float g=u;void main(){{g+={a}*.5;gl_FragColor=vec4(g,{b},0.,1.);}}'
            uni = f'f1:u={c}'
        elif kind == 8:
            fs = f'precision highp float;void main(){{vec4 v=vec4({a},{b},{c},1.);v.xy*=.5;v.x+={b}*.25;gl_FragColor=v;}}'
        else:
            fs = f'precision highp float;float fn(float x);void main(){{gl_FragColor=vec4(fn({a}),{b},{c},1.);}}float fn(float x){{return x*.5+.25;}}'
        return corpus.value_request(vs, fs, uni)

    fuzzdriver.run('webgl-diagnostics', seed, max(1, cases // 20), generate_shader)
    fuzzdriver.run('webgl-values', seed, max(1, cases // 20), generate_value)
    fuzzdriver.run('webgl', seed, cases, generate)


if __name__ == '__main__':
    main()
