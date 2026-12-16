from collections.abc import Iterator, Sequence
from pathlib import Path
import random

SCRATCH = Path('.work/tmp/webgl')
CANDIDATE = Path('.work/tmp/target/x86_64-unknown-linux-musl/debug/webgl')
QUAD = bytes([0, 0,0, 16,0, 0,16, 0, 16,16, 0,16, 16,0])


def generate(rng: random.Random, sizes: Sequence[int] = range(1, 9), count: int | None = None) -> bytes:
    w, h = rng.choices(sizes, k=2)
    x, y, rw, rh = 0, 0, 16, 16
    if rng.randrange(2):
        x, y = rng.randrange(16), rng.randrange(16)
        rw, rh = rng.randint(1, 16-x), rng.randint(1, 16-y)
    data = bytes([w,h,x,y,rw,rh]) + rng.randbytes(4 + 4*w*h)
    for _ in range(rng.randint(1, 8) if count is None else count):
        data += bytes([rng.randrange(4), *rng.choices(range(17), k=6)])
    return data


def stateful(data: bytes, rng: random.Random) -> bytes:
    frame = bytearray(data)
    start = 10 + 4*(data[0] & 15)*data[1]
    frame[0] |= 64
    for i in range(start, len(frame), 16 if data[0] & 16 else 7):
        frame[i] |= rng.randrange(32) << 2
    return bytes(frame)


def indexed(data: bytes, rng: random.Random, modes: range = range(6)) -> bytes:
    start = 10 + 4*(data[0] & 15)*data[1]
    frame = bytearray(data[:start])
    frame[0] |= 16
    for i in range(start, len(data), 7):
        frame.extend([data[i], rng.choice(modes), *data[i+1:i+7], *rng.choices(range(17), k=2)])
        frame.extend(rng.sample(range(4), 4) + rng.choices(range(4), k=2))
    return bytes(frame)


def extended(data: bytes, rng: random.Random) -> bytes:
    stride = 16 if data[0] & 16 else 7
    start = 10 + 4*(data[0] & 15)*data[1]
    frame = bytearray(b'\xfd' + data[:start])
    for i in range(start, len(data), stride):
        frame.extend(data[i:i+stride])
        constants = [10,11] if rng.randrange(2) else [12,13]
        factors = list(range(10)) + constants
        for _ in range(2):
            frame.extend([rng.randrange(3), rng.choice(factors+[14]), rng.choice(factors)])
        frame.append(rng.randrange(256))
    return bytes(frame)


def cases(holdout: bool) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    rng = random.Random(31098 if holdout else 5181)
    sizes = (3, 5, 6, 7) if holdout else (1, 2, 4, 8)
    base = bytes([sizes[1],sizes[2],0,0,16,16]) + rng.randbytes(4 + 4*sizes[1]*sizes[2])
    for name, draws in [('clear', b''), ('quad', QUAD), ('reverse', QUAD[7:]+QUAD[:7]),
                        ('degenerate', bytes([1, 0,0, 8,8, 16,16])),
                        ('shared', QUAD[:7]+bytes([3])+QUAD[8:])]:
        yield lane, name, base + draws
    yield lane, 'short-upload', base[:-1]
    yield lane, 'bad-vertex', base + bytes([0, 17,0, 0,1, 1,0])
    for i in range(64):
        yield lane, f'triangles-{i}', generate(rng, sizes, i%8+1)
    for i in range(64):
        data = generate(rng, sizes, i%8+1)
        yield lane, f'transform-{i}', bytes([128 | data[0]]) + data[1:]
    for i in range(32):
        yield lane, f'state-{i}', stateful(generate(rng, sizes, 8), rng)
    for i in range(32):
        data = generate(rng, sizes, 6)
        yield lane, f'dual-{i}', bytes([32 | data[0]]) + data[1:]
    for i in range(32):
        yield lane, f'elements-{i}', indexed(generate(rng, sizes, 5), rng)
    yield lane, 'bad-index', indexed(base + QUAD, rng)[:-1] + bytes([4])

    for i in range(32):
        data = generate(rng, sizes, 6)
        yield lane, f'control-{i}', stateful(bytes([160 | data[0]]) + data[1:], rng)
    for i in range(32):
        yield lane, f'perspective-{i}', b'\xfe' + generate(rng, sizes, 5)
    for i in range(32):
        yield lane, f'primitives-{i}', indexed(generate(rng, sizes, 4), rng, range(6,14))
    for i in range(64):
        yield lane, f'output-{i}', extended(stateful(generate(rng, sizes, 8), rng), rng)
    if holdout:
        yield lane, 'reciprocal-output-0', bytes.fromhex(
            'fdd70700001010a3f9a7e0b17e146a029fa162b130aa78d0d726da98d8f80df8732cb5e9e6029fc349cd83f41cf725f014c3c1f42eac9280d0ed0493b406e1aabc5675b3d7f30cf80fdceb47d6a4cc3c389337089c284cf63413d32e8cd638f1a5034fb8357a16e258bbe579008500abe63652a819f7c7f042e7420579147822c40aaf2d6679392768d40d3e03b064fbc27785ef48b79bad994d400b1a76ac31d92198c69c431e437ea022b606860d7db36035aca30f6928ceaad67a90f267642ad91aa5a7db68c8e17bde88d83f5c24040f0609060909090e030001020101000c0d02070499')
    else:
        yield lane, 'reciprocal-output-0', bytes.fromhex(
            'fdd10100001010463c6280e62c71981e0900090d0f0f000906010200030002010c02010e0c37')
    for i, probe in enumerate(validation(holdout)):
        yield lane, f'status-{i}', probe


def validation(holdout: bool) -> Iterator[bytes]:
    n = 3 if holdout else 2
    vs = 'varying highp vec2 p;void main(){p=vec2(1.);gl_Position=vec4(1.);}'
    if holdout:
        vs = vs.replace('vec4(1.)', 'vec4(p,0.,1.)')
    fs = 'precision highp float;void main(){gl_FragColor=vec4(1.);}'
    for body in [
        f'float a[{n}];a[0]=1.;',
        f'float a[{n}];a[{n}]=1.;',
        f'for(int i=0;i<{n};i++){{i=0;}}',
        f'for(int i=0;i<{n};i++){{if(i==1)discard;}}',
        f'if({n})discard;',
        f'float a=vec{n}(1.);',
        'missing(1.);',
        'while(false)discard;',
    ]:
        yield b'\xff' + (vs + '\0' + fs.replace('{', '{'+body)).encode()
    yield b'\xff' + (vs.replace('{', '{discard;') + '\0' + fs).encode()
    yield b'\xff' + (vs + '\0varying highp vec3 p;' + fs.replace('vec4(1.)', 'vec4(p,1.)')).encode()


DIAGNOSTIC_VERTEX = 'void main(){gl_Position=vec4(1.);}'
DIAGNOSTIC_FRAGMENT = 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'


def shader_request(vertex: str, fragment: str) -> bytes:
    return b'\xfc' + (vertex + '\0' + fragment).encode('ascii')


def diagnostics(holdout: bool) -> Iterator[tuple[str, bytes]]:
    vertex, fragment = DIAGNOSTIC_VERTEX, DIAGNOSTIC_FRAGMENT
    if holdout:
        uv_vertex = 'attribute vec2 pos;varying vec2 uv;\nvoid main(){uv=pos*.5+.5;gl_Position=vec4(pos,0.,1.);}'
        uv_head = 'precision mediump float;varying vec2 uv;\n'
        pairs = [
            # Syntax and lexing
            ('paren-in-helper', uv_vertex,
             uv_head + 'float ring(vec2 p){return smoothstep(.4,.5,length(p-.5);}\nvoid main(){gl_FragColor=vec4(ring(uv));}'),
            ('struct-no-semicolon', 'attribute vec3 pos;\nstruct Light{vec3 dir;float power;}\nuniform Light sun;\n'
             'void main(){gl_Position=vec4(pos*sun.power,1.);}', fragment),
            ('stray-dollar', 'attribute vec4 pos;\nvoid main(){gl_Position=pos*2.$;}', fragment),
            ('warn-int-overflow', 'attribute vec4 pos;\nvoid main(){int seed=9999999999;gl_Position=pos+float(seed);}', fragment),
            # Undeclared and redeclared identifiers
            ('loop-index-out-of-scope', 'attribute vec4 pos;uniform float w[4];\n'
             'void main(){float s=0.;for(int i=0;i<4;i++){s+=w[i];}\ngl_Position=pos*s*float(i);}', fragment),
            ('call-before-definition', uv_vertex,
             uv_head + 'void main(){gl_FragColor=vec4(tone(uv.x));}\nfloat tone(float x){return x*x;}'),
            ('parameter-redeclared', 'attribute vec2 pos;\nvec2 fold(vec2 p){vec2 p=abs(p);return p;}\n'
             'void main(){gl_Position=vec4(fold(pos),0.,1.);}', fragment),
            ('builtin-redefined', 'attribute vec4 pos;\nfloat length(vec2 v){return abs(v.x)+abs(v.y);}\n'
             'void main(){gl_Position=pos*length(pos.xy);}', fragment),
            # Reserved names
            ('gl-function-name', 'attribute vec4 pos;\nfloat gl_fade(float t){return t*t*(3.-2.*t);}\n'
             'void main(){gl_Position=pos*gl_fade(.5);}', fragment),
            ('gl-struct-name', uv_vertex, uv_head + 'struct gl_Tint{vec3 rgb;float a;} tint;\n'
             'void main(){tint.rgb=vec3(uv,1.);tint.a=1.;gl_FragColor=vec4(tint.rgb,tint.a);}'),
            ('dunder-parameter', 'attribute vec3 pos;\nvec3 lift(vec3 p,float h__0){return p+vec3(0.,h__0,0.);}\n'
             'void main(){gl_Position=vec4(lift(pos,.5),1.);}', fragment),
            ('gl-macro-name', '#define GL_HIGH_QUALITY\nattribute vec4 pos;\nvoid main(){\n#ifdef GL_HIGH_QUALITY\n'
             'gl_Position=pos*2.;\n#else\ngl_Position=pos;\n#endif\n}', fragment),
            # Fragment precision
            ('fs-varying-no-precision', uv_vertex,
             'varying vec2 uv;uniform sampler2D tex;\nvoid main(){gl_FragColor=texture2D(tex,uv);}'),
            ('fs-local-no-precision', uv_vertex,
             'varying mediump vec2 uv;uniform sampler2D tex;\nvoid main(){vec4 c=texture2D(tex,uv);gl_FragColor=c.bgra;}'),
            ('fs-parameter-no-precision', 'attribute vec3 pos;varying vec3 col;\nvoid main(){col=pos;gl_Position=vec4(pos,1.);}',
             'precision mediump int;varying lowp vec3 col;\nlowp vec3 gamma(vec3 c){return c*c;}\n'
             'void main(){gl_FragColor=vec4(gamma(col),1.);}'),
            ('fs-struct-field-no-precision', vertex,
             'struct Mat{lowp vec3 tint;float gloss;};uniform Mat m;\nvoid main(){gl_FragColor=vec4(m.tint*m.gloss,1.);}'),
            # Type and l-value mismatches
            ('swizzle-duplicate-lvalue', uv_vertex, uv_head + 'void main(){vec4 c=vec4(uv,0.,1.);c.xx=uv;gl_FragColor=c;}'),
            ('fragcoord-write', uv_vertex, uv_head + 'void main(){gl_FragCoord.z=uv.x;gl_FragColor=vec4(uv,0.,1.);}'),
            ('vector-matrix-size', 'attribute vec3 n;uniform mat4 mv;varying vec3 vn;\nvoid main(){vn=n*mv;gl_Position=vec4(vn,1.);}',
             'precision mediump float;varying vec3 vn;\nvoid main(){gl_FragColor=vec4(vn,1.);}'),
            ('varying-int', vertex, 'precision mediump float;varying int k;\nvoid main(){gl_FragColor=vec4(1.);}'),
            ('modulus-operator', 'attribute vec4 pos;attribute float id;\n'
             'void main(){int k=int(id);int r=k%2;gl_Position=pos*float(r);}', fragment),
            # Appendix A loops and indexing
            ('loop-condition-reversed', 'attribute vec4 pos;uniform vec4 off[4];\n'
             'void main(){vec4 p=pos;for(int i=0;4>i;i++)p+=off[i];gl_Position=p;}', fragment),
            ('loop-index-inout', uv_vertex, uv_head + 'void skip(inout int k){k++;}\n'
             'void main(){float s=0.;for(int i=0;i<4;i++){skip(i);s+=uv.y;}gl_FragColor=vec4(s);}'),
            ('loop-multiply-step', uv_vertex, uv_head + 'void main(){vec4 c=vec4(0.);\n'
             'for(int i=1;i<16;i*=2)c+=vec4(uv,0.,1.)/float(i);gl_FragColor=c;}'),
            ('vertex-local-dynamic-index', 'attribute vec2 pos;attribute float id;\n'
             'void main(){vec2 c[3];c[0]=vec2(0.);c[1]=vec2(.5);c[2]=vec2(1.);\ngl_Position=vec4(pos+c[int(id)],0.,1.);}',
             fragment),
            ('sampler-dynamic-index', uv_vertex, uv_head + 'uniform sampler2D s[2];\n'
             'void main(){int k=int(uv.x*2.);gl_FragColor=texture2D(s[k],uv);}'),
            # Varying and uniform link mismatches
            ('varying-name-case', 'attribute vec2 pos;varying vec2 vUv;\nvoid main(){vUv=pos;gl_Position=vec4(pos,0.,1.);}',
             'precision mediump float;varying vec2 vUV;\nvoid main(){gl_FragColor=vec4(vUV,0.,1.);}'),
            ('uniform-array-size', 'attribute vec4 pos;uniform highp vec4 tint[4];\nvoid main(){gl_Position=pos+tint[1];}',
             'precision mediump float;uniform highp vec4 tint[3];\nvoid main(){gl_FragColor=tint[0]*tint[2];}'),
            ('uniform-struct-field', 'attribute vec3 pos;struct Fog{highp vec3 color;highp float near;};uniform Fog fog;\n'
             'void main(){gl_Position=vec4(pos*fog.near+fog.color,1.);}',
             'precision mediump float;struct Fog{highp vec3 color;highp float start;};uniform Fog fog;\n'
             'void main(){gl_FragColor=vec4(fog.color,fog.start);}'),
            ('uniform-sampler-type', 'attribute vec2 pos;uniform sampler2D env;\n'
             'void main(){gl_Position=vec4(pos,texture2DLod(env,pos,0.).r,1.);}',
             'precision mediump float;uniform samplerCube env;\nvoid main(){gl_FragColor=textureCube(env,vec3(1.));}'),
            ('fragcoord-invariant', uv_vertex, 'precision mediump float;invariant gl_FragCoord;varying vec2 uv;\n'
             'void main(){gl_FragColor=vec4(gl_FragCoord.xy/16.,uv);}'),
            # Resource limits
            ('attributes-mat3-helper', 'attribute mat3 m0,m1,m2,m3,m4;attribute vec2 p,q;\n'
             'vec3 sum(){return m0[0]+m1[1]+m2[2]+m3[0]+m4[1];}\nvoid main(){gl_Position=vec4(sum()+vec3(p+q,0.),1.);}', fragment),
            ('samplers-33-branch', uv_vertex, uv_head + 'uniform sampler2D s[33];\n'
             'void main(){gl_FragColor=vec4(0.);if(uv.x>.5)gl_FragColor=texture2D(s[32],uv);}'),
            ('vertex-samplers-33-helper', 'attribute vec2 pos;uniform sampler2D s[33];\n'
             'float height(){return texture2DLod(s[32],pos,0.).r;}\nvoid main(){gl_Position=vec4(pos,height(),1.);}', fragment),
            ('fragment-uniforms-pack-helper', uv_vertex, uv_head + 'uniform vec4 a[4090];uniform vec3 b[7];\n'
             'vec4 pick(){return a[1]+vec4(b[2],0.);}\nvoid main(){gl_FragColor=vec4(0.);if(uv.y<.5)gl_FragColor=pick();}'),
            ('varyings-vec3-branch', 'varying vec3 a[24],b[10];\nvoid main(){a[0]=vec3(1.);b[0]=a[0];gl_Position=vec4(1.);}',
             'precision mediump float;varying vec3 a[24],b[10];\n'
             'void main(){gl_FragColor=vec4(0.);if(gl_FragCoord.x>4.)gl_FragColor.rgb=a[1]+b[2];}'),
            # #version, #extension and #pragma
            ('version-after-define', '#define HI 1\n#version 100\nattribute vec4 pos;\nvoid main(){gl_Position=pos*float(HI);}',
             fragment),
            ('extension-all-enable', uv_vertex, '#extension all : enable\n' + uv_head + 'void main(){gl_FragColor=vec4(uv,0.,1.);}'),
            ('extension-no-behavior', '#extension GL_OES_standard_derivatives\nattribute vec4 pos;\nvoid main(){gl_Position=pos;}',
             fragment),
            ('fwidth-unrequested', uv_vertex,
             uv_head + 'void main(){float w=fwidth(uv.x);gl_FragColor=vec4(smoothstep(0.,w,uv.x));}'),
            ('pragma-optimize-value', '#pragma optimize(fast)\nattribute vec4 pos;\nvoid main(){gl_Position=pos;}', fragment),
            # Preprocessor errors and warnings
            ('error-directive', vertex, 'precision mediump float;\n#ifndef QUALITY\n#error QUALITY must be defined\n#endif\n'
             'void main(){gl_FragColor=vec4(1.);}'),
            ('macro-redefined', '#define SCALE .5\nattribute vec4 pos;\n#define SCALE 2.\nvoid main(){gl_Position=pos*SCALE;}',
             fragment),
            ('unterminated-ifdef', '#ifdef GL_ES\nprecision highp float;\nattribute vec4 pos;\nvoid main(){gl_Position=pos;}\n',
             fragment),
            ('if-undefined-identifier', '#if QUALITY > 1\n#define TAPS 9\n#endif\nattribute vec4 pos;\nvoid main(){gl_Position=pos;}',
             fragment),
            ('warn-eof-in-endif', uv_vertex, uv_head + '#ifdef GL_ES\nvoid main(){gl_FragColor=vec4(uv,0.,1.);}\n#endif'),
            # Valid programs
            ('ok-loop-index-expressions', uv_vertex, uv_head + 'void main(){float a[4];for(int i=0;i<4;i++)a[3-i]=float(i)*.25;\n'
             'float s=0.;for(float t=0.;t<1.;t+=.25){s+=a[int(t*4.)];if(s>1.)break;}\ngl_FragColor=vec4(s,uv,1.);}'),
            ('ok-attributes-mat4-exact', 'attribute mat4 a,b,c,d;\nvec4 col(mat4 m){return m[3];}\n'
             'void main(){gl_Position=col(a)+col(b)+col(c)+col(d);}', fragment),
            ('ok-attributes-dead-branch', 'attribute vec4 a0,a1,a2,a3,a4,a5,a6,a7,a8,a9,b0,b1,b2,b3,b4,b5,b6;\n'
             'void main(){gl_Position=a0;if(false){gl_Position=a1+a2+a3+a4+a5+a6+a7+a8+a9+b0+b1+b2+b3+b4+b5+b6;}}', fragment),
            ('ok-samplers-32', uv_vertex, uv_head + 'uniform sampler2D s[32];\n'
             'void main(){gl_FragColor=texture2D(s[0],uv)+texture2D(s[31],uv.yx);}'),
            ('ok-varyings-float-packing', 'varying vec3 a[31];varying float f[31];\n'
             'void main(){a[0]=vec3(1.);f[0]=1.;gl_Position=vec4(1.);}',
             'precision mediump float;varying vec3 a[31];varying float f[31];\nvoid main(){gl_FragColor=vec4(a[30],f[30]);}'),
            ('ok-version-after-comment', '/* shared */\n#version 100\n#pragma optimize(off)\n#pragma debug(on)\n'
             '#if defined(GL_ES) && __VERSION__ == 100\nattribute vec4 p;\n#endif\nvoid main(){gl_Position=p;}', fragment),
            ('ok-fragment-highp', uv_vertex,
             '#ifdef GL_FRAGMENT_PRECISION_HIGH\nprecision highp float;\n#else\nprecision mediump float;\n#endif\n'
             'precision lowp sampler2D;varying vec2 uv;uniform sampler2D t;\nvoid main(){gl_FragColor=texture2D(t,uv).abgr;}'),
            ('ok-varying-unwritten', 'attribute vec4 pos;varying vec3 n;invariant gl_Position;\nvoid main(){gl_Position=pos;}',
             'precision mediump float;varying vec3 n;\nvoid main(){gl_FragColor=vec4(normalize(n+1.),1.);}'),
            ('ok-vertex-uniform-dynamic-index', 'attribute vec2 p;attribute float k;uniform vec4 pal[8];\n'
             'void main(){gl_Position=vec4(p,0.,1.)+pal[int(k)]*.0;}', fragment),
            ('ok-function-macros', uv_vertex, '#define SQ(x) ((x)*(x))\n#define LEN2(v) (SQ(v.x)+SQ(v.y))\n'
             '#if defined(SQ) && __VERSION__ >= 100\nprecision mediump float;\n#endif\n'
             'varying vec2 uv;void main(){gl_FragColor=vec4(LEN2(uv));}\n#undef SQ\n'),
            ('ok-overloads-and-shadowing', 'attribute vec2 p;\nfloat max(vec2 v){return max(v.x,v.y);}\n'
             'struct S{float a;vec2 b;};\nfloat k(float x);\n'
             'void main(){S s=S(1.,p);S t=s;float w=k(max(p));{float w=2.;t.a=w;}\n'
             'gl_Position=vec4(s==t?w:0.,0.,0.,1.);}\nfloat k(float x){return x*.5;}', fragment),
            ('ok-comment-characters', "// cost: $0.02 @ 60 fps, \"quoted\" 'single'\nattribute vec4 pos;\n"
             '/* #error not a directive */\nvoid main(){gl_Position=pos;}', fragment),
        ]
    else:
        pairs = [
            ('macro', '#define ONE 1.\n' + vertex.replace('1.', 'ONE'), fragment),
            ('extension-warning', '#extension GL_NO_such_extension : enable\n' + vertex, fragment),
            ('extension-required', '#extension GL_NO_such_extension : require\n' + vertex, fragment),
            ('version-300', '#version 300 es\n' + vertex, fragment),
            ('missing-semicolon', '#line 42 7\n' + vertex.replace(';', ''), fragment),
            ('undeclared', vertex.replace('1.', 'missing'), fragment),
            ('call-undeclared', vertex.replace('1.', 'nope(1.)'), fragment),
            ('reserved-built-in', vertex.replace('{', '{float gl_test;'), fragment),
            ('reserved-webgl', vertex.replace('{', '{float _webgl_x;'), fragment),
            ('missing-precision', vertex, fragment.replace('precision mediump float;', '').replace('{', '{float x=1.;')),
            ('varying-type', 'varying mediump vec2 p;' + vertex,
             'varying mediump vec3 p;' + fragment.replace('vec4(1.)', 'vec4(p,1.)')),
            ('uniform-type', 'uniform vec2 u;' + vertex.replace('1.', 'u.x'),
             'precision mediump float;uniform vec3 u;' + fragment.replace('1.', 'u.x')),
            ('assign-mismatch', vertex.replace('{', '{float x=1;'), fragment),
            ('assign-vec', 'void main(){gl_Position=vec3(1.);}', fragment),
            ('binop-mismatch', 'void main(){gl_Position=vec4(1.)+vec3(1.);}', fragment),
            ('if-nonbool', vertex.replace('{', '{if(1){}'), fragment),
            ('return-mismatch', 'float f(){return 1;}' + vertex, fragment),
            ('unary-bool', vertex.replace('{', '{bool b=-true;'), fragment),
            ('assign-to-uniform', 'uniform float u;' + vertex.replace('{', '{u=1.;'), fragment),
            ('swizzle-oob', vertex.replace('{', '{vec2 v=vec2(1.);float x=v.z;'), fragment),
            ('loop-nonconst-bound', vertex.replace('{', '{int n=2;for(int i=0;i<n;i++){}'), fragment),
            ('loop-bad-step', vertex.replace('{', '{for(int i=0;i<2;i=i+1){}'), fragment),
            ('loop-write-idx', vertex.replace('{', '{for(int i=0;i<2;i++){i=1;}'), fragment),
            ('array-nonconst-idx', vertex,
             'precision mediump float;void main(){float a[2];int i=0;gl_FragColor=vec4(a[i]);}'),
            ('attr-17', 'attribute vec4 a0,a1,a2,a3,a4,a5,a6,a7,a8,a9,b0,b1,b2,b3,b4,b5,b6;'
             'void main(){gl_Position=a0+a1+a2+a3+a4+a5+a6+a7+a8+a9+b0+b1+b2+b3+b4+b5+b6;}', fragment),
            ('attr-if', 'attribute vec4 a0,a1,a2,a3,a4,a5,a6,a7,a8,a9,b0,b1,b2,b3,b4,b5,b6;'
             'void main(){gl_Position=vec4(1.);if(true){gl_Position=a0+a1+a2+a3+a4+a5+a6+a7+a8+a9+b0+b1+b2+b3+b4+b5+b6;}}', fragment),
            ('attr-if-false', 'attribute vec4 a0,a1,a2,a3,a4,a5,a6,a7,a8,a9,b0,b1,b2,b3,b4,b5,b6;'
             'void main(){gl_Position=vec4(1.);if(false){gl_Position=a0+a1+a2+a3+a4+a5+a6+a7+a8+a9+b0+b1+b2+b3+b4+b5+b6;}}', fragment),
            ('attr-fn', 'attribute vec4 a0,a1,a2,a3,a4,a5,a6,a7,a8,a9,b0,b1,b2,b3,b4,b5,b6;'
             'vec4 f(){return a0+a1+a2+a3+a4+a5+a6+a7+a8+a9+b0+b1+b2+b3+b4+b5+b6;}void main(){gl_Position=f();}', fragment),
            ('vuni-4097', 'uniform vec4 u[4097];void main(){gl_Position=u[0];}', fragment),
            ('vuni-fn', 'uniform vec4 u[4097];vec4 f(){return u[0];}void main(){gl_Position=f();}', fragment),
            ('vuni-dead', 'uniform vec4 u[4097];void main(){gl_Position=vec4(1.);if(2<1){gl_Position=u[0];}}', fragment),
            ('loop-idx-uni', 'uniform vec4 u[4097];void main(){gl_Position=vec4(1.);for(int i=0;i<2;i++){if(i==5){gl_Position=u[0];}}}', fragment),
            ('loop-neg-idx', vertex.replace('{', '{float a[2];a[0]=1.;a[1]=1.;for(int i=0;i<2;i++){float x=a[-i];}'), fragment),
            ('varying-32', 'varying vec4 v[32];void main(){v[0]=vec4(1.);gl_Position=vec4(1.);}',
             'precision mediump float;varying vec4 v[32];void main(){gl_FragColor=v[0];}'),
            ('varying-if', 'varying vec4 v[32];void main(){v[0]=vec4(1.);gl_Position=vec4(1.);}',
             'precision mediump float;varying vec4 v[32];void main(){gl_FragColor=vec4(1.);if(true){gl_FragColor=v[0];}}'),
            ('varying-dead', 'varying vec4 v[32];void main(){v[0]=vec4(1.);gl_Position=vec4(1.);}',
             'precision mediump float;varying vec4 v[32];void main(){gl_FragColor=vec4(1.);if(2<1){gl_FragColor=v[0];}}'),
            ('while-cond-i', vertex.replace('{', '{int i=0;while(i<2){}'), fragment),
            ('while-paren-cmp', vertex.replace('{', '{int i=0;while((i<2)){}'), fragment),
            ('while-and', vertex.replace('{', '{int i=0;while(i<2&&true){}'), fragment),
            ('while-or', vertex.replace('{', '{int i=0;while(i==0||i==1){}'), fragment),
            ('while-true', vertex.replace('{', '{while(true){}'), fragment),
            ('while-1eq1', vertex.replace('{', '{while(1==1){}'), fragment),
            ('while-notfalse', vertex.replace('{', '{while(!false){}'), fragment),
            ('while-paren-true', vertex.replace('{', '{while((true)){}'), fragment),
            ('do-loop', vertex.replace('{', '{do{}while(false);'), fragment),
            ('array-neg-idx', vertex.replace('{', '{float a[2];float x=a[-1];'), fragment),
            ('array-neg-paren', vertex.replace('{', '{float a[2];float x=a[-(1)];'), fragment),
            ('array-int-min', vertex.replace('{', '{float a[2];float x=a[-2147483648];'), fragment),
            ('array-i32-wrap', vertex.replace('{', '{float a[2];float x=a[2147483647+1];'), fragment),
            ('array-float-idx', vertex.replace('{', '{float a[2];float x=a[1.];'), fragment),
            ('array-div0', vertex.replace('{', '{float a[2];float x=a[1/0];'), fragment),
            ('idx-int-uni', 'uniform float w;void main(){float a[2];float x=a[int(w)];gl_Position=vec4(x);}', fragment),
            ('idx-int-25', 'void main(){float a[2];float x=a[int(2.5)];gl_Position=vec4(x);}', fragment),
            ('idx-int-neg', 'void main(){float a[2];float x=a[int(-1.5)];gl_Position=vec4(x);}', fragment),
            ('idx-int-15', 'void main(){float a[2];a[1]=1.;float x=a[int(1.5)];gl_Position=vec4(x);}', fragment),
            ('div0-in-loop', 'void main(){for(int i=0;i<2;i++){int x=1/0;}gl_Position=vec4(1.);}', fragment),
            ('unwritten-var-read', 'varying vec4 v;' + vertex, 'precision mediump float;varying vec4 v;void main(){gl_FragColor=v;}'),
            ('unwritten-var-32', 'varying vec4 v[32];' + vertex, 'precision mediump float;varying vec4 v[32];void main(){gl_FragColor=v[0];}'),
            ('struct-ok', 'struct S{float a;vec2 b;};uniform S u;void main(){S s=S(1.,vec2(2.));gl_Position=vec4(s.a+u.a,s.b,1.);}', fragment),
            ('struct-bad-field', 'struct S{float a;};void main(){S s=S(1.);s.b;gl_Position=vec4(1.);}', fragment),
            ('invariant-ok', 'invariant gl_Position;invariant varying vec4 v;void main(){v=vec4(1.);gl_Position=v;}',
             'precision mediump float;invariant varying vec4 v;void main(){gl_FragColor=v;}'),
            ('invariant-local-err', 'void main(){invariant float x=1.;gl_Position=vec4(x);}', fragment),
            ('prec-ret-ok', 'highp float f(){return 1.;}void main(){gl_Position=vec4(f());}', fragment),
            ('mod-op', 'void main(){int x=5%2;gl_Position=vec4(1.);}', fragment),
            ('tex2dlod-vs', 'uniform sampler2D s;void main(){gl_Position=texture2DLod(s,vec2(0.),0.);}', fragment),
            ('tex2dlod-fs', vertex, 'precision mediump float;uniform sampler2D s;void main(){texture2DLod(s,vec2(0.),0.);gl_FragColor=vec4(1.);}'),
            ('texcubelod-vs', 'uniform samplerCube s;void main(){gl_Position=textureCubeLod(s,vec3(0.),0.);}', fragment),
            ('tex2dprojlod-vs', 'uniform sampler2D s;void main(){gl_Position=texture2DProjLod(s,vec3(0.),0.);}', fragment),
            ('fragcoord-read', vertex, 'precision mediump float;void main(){gl_FragColor=gl_FragCoord;}'),
            ('fragcoord-write', vertex, 'precision mediump float;void main(){gl_FragCoord=vec4(1.);gl_FragColor=vec4(1.);}'),
            ('uni-arr-size', 'uniform vec4 u[2];void main(){gl_Position=u[0];}', 'precision mediump float;uniform vec4 u[3];void main(){gl_FragColor=u[0];}'),
            ('struct-field-name', 'struct S{float a;};uniform S u;void main(){gl_Position=vec4(u.a);}',
             'precision mediump float;struct S{float b;};uniform S u;void main(){gl_FragColor=vec4(u.b);}'),
            ('struct-field-type', 'struct S{float a;};uniform S u;void main(){gl_Position=vec4(u.a);}',
             'precision mediump float;struct S{vec2 a;};uniform S u;void main(){gl_FragColor=vec4(u.a,0.,1.);}'),
            ('struct-field-prec', 'struct S{highp float a;};uniform S u;void main(){gl_Position=vec4(u.a);}',
             'precision mediump float;struct S{lowp float a;};uniform S u;void main(){gl_FragColor=vec4(u.a);}'),
            ('sampler-cube-ok', vertex, 'precision mediump float;uniform samplerCube s;void main(){gl_FragColor=textureCube(s,vec3(0.));}'),
            ('sampler-mismatch-2d', vertex, 'precision mediump float;uniform samplerCube s;void main(){texture2D(s,vec2(0.));gl_FragColor=vec4(1.);}'),
            ('sampler-arith', vertex, 'precision mediump float;uniform sampler2D s;void main(){s+s;gl_FragColor=vec4(1.);}'),
            ('sampler-assign', vertex, 'precision mediump float;uniform sampler2D s,t;void main(){s=t;gl_FragColor=vec4(1.);}'),
            ('sampler-local', vertex, 'precision mediump float;void main(){sampler2D s;gl_FragColor=vec4(1.);}'),
            ('sampler-vs-33', 'uniform sampler2D s[33];void main(){vec4 c=vec4(0.);for(int i=0;i<33;i++)c+=texture2DLod(s[i],vec2(0.),0.);gl_Position=c;}', fragment),
            ('sampler-fs-33', vertex, 'precision mediump float;uniform sampler2D s[33];void main(){vec4 c=vec4(0.);for(int i=0;i<33;i++)c+=texture2D(s[i],vec2(0.));gl_FragColor=c;}'),
            ('pack-vec3-float-ok', 'varying vec3 a[31];varying float b[31];void main(){a[0]=vec3(1.);b[0]=1.;gl_Position=vec4(1.);}',
             'precision mediump float;varying vec3 a[31];varying float b[31];void main(){gl_FragColor=vec4(a[0],b[0]);}'),
            ('pack-vec3-float-32', 'varying vec3 a[31];varying float b[31];varying float c;void main(){a[0]=vec3(1.);b[0]=1.;c=1.;gl_Position=vec4(1.);}',
             'precision mediump float;varying vec3 a[31];varying float b[31];varying float c;void main(){gl_FragColor=vec4(a[0],b[0]+c);}'),
            ('pack-vec2-ok', 'varying vec2 a[31];varying vec2 b[31];void main(){a[0]=vec2(1.);b[0]=vec2(1.);gl_Position=vec4(1.);}',
             'precision mediump float;varying vec2 a[31];varying vec2 b[31];void main(){gl_FragColor=vec4(a[0],b[0]);}'),
            ('pack-mat2-fail', 'varying mat2 m[15];varying mat2 n[15];void main(){m[0]=mat2(1.);n[0]=mat2(1.);gl_Position=vec4(1.);}',
             'precision mediump float;varying mat2 m[15];varying mat2 n[15];void main(){gl_FragColor=vec4(m[0][0],n[0][0]);}'),
            ('empty-main', 'void main(){}', 'precision mediump float;void main(){}'),
            ('void-fn', 'void f(){}void main(){f();gl_Position=vec4(1.);}', fragment),
            ('int-overflow', 'void main(){int x=9999999999;gl_Position=vec4(1.);}', fragment),
            ('redef-builtin-fn', 'float abs(float x){return x;}' + vertex, fragment),
            ('redef-sin', 'float sin(float x){return x;}' + vertex, fragment),
            ('lval-swiz-dup', 'void main(){vec4 v=vec4(1.);v.xx=vec2(1.);gl_Position=v;}', fragment),
            ('lval-swiz-ok', 'void main(){vec4 v=vec4(1.);v.xy=vec2(2.);gl_Position=v;}', fragment),
            ('fragcoord-comp', vertex, 'precision mediump float;void main(){gl_FragCoord.x=1.;gl_FragColor=vec4(1.);}'),
            ('invariant-fragcoord', vertex, 'precision mediump float;invariant gl_FragCoord;void main(){gl_FragColor=gl_FragCoord;}'),
            ('ctor-too-many', 'void main(){vec2 v=vec2(1.,2.,3.);gl_Position=vec4(v,0.,1.);}', fragment),
            ('ctor-too-few', 'void main(){vec4 v=vec4(1.,2.);gl_Position=v;}', fragment),
            ('ctor-mat-from-mat', 'void main(){mat2 m=mat2(mat4(1.));gl_Position=vec4(m[0],0.,1.);}', fragment),
            ('vec-mat-mismatch', 'void main(){vec3(1.)*mat4(1.);gl_Position=vec4(1.);}', fragment),
            ('varying-int', 'varying int v;void main(){v=1;gl_Position=vec4(1.);}', fragment),
            ('varying-bool', 'varying bool v;void main(){v=true;gl_Position=vec4(1.);}', fragment),
            ('loop-rhs-idx', 'void main(){for(int i=0;2>i;i++){}gl_Position=vec4(1.);}', fragment),
            ('loop-out-param', 'void f(out int k){k=1;}void main(){for(int i=0;i<2;i++){f(i);}gl_Position=vec4(1.);}', fragment),
            ('loop-inout-param', 'void f(inout int k){k=1;}void main(){for(int i=0;i<2;i++){f(i);}gl_Position=vec4(1.);}', fragment),
            ('loop-mul-step', 'void main(){for(int i=1;i<8;i*=2){}gl_Position=vec4(1.);}', fragment),
            ('pack-branch-vec3', 'varying vec3 a[31];varying float b[31];varying float c;void main(){a[0]=vec3(1.);b[0]=1.;c=1.;gl_Position=vec4(1.);}',
             'precision mediump float;varying vec3 a[31];varying float b[31];varying float c;void main(){vec3 t=vec3(0.);if(gl_FragCoord.x>0.){t=a[0];}gl_FragColor=vec4(t,b[0]+c);}'),
            ('fragcoord-plus-31', 'varying vec4 v[31];void main(){v[0]=vec4(1.);gl_Position=vec4(1.);}',
             'precision mediump float;varying vec4 v[31];void main(){gl_FragColor=v[0]+gl_FragCoord;}'),
            ('vs-dyn-uni-idx', 'uniform vec4 u[4];attribute float k;void main(){gl_Position=u[int(k)];}', fragment),
            ('fn-overload', 'float f(float x){return x;}vec2 f(vec2 x){return x;}void main(){gl_Position=vec4(f(1.),f(vec2(1.)),1.);}', fragment),
            ('var-shadow', 'void main(){float x=1.;{float x=2.;gl_Position=vec4(x);}}', fragment),
            ('var-shadow-global', 'uniform float x;void main(){float x=2.;gl_Position=vec4(x);}', fragment),
            ('qual-attr-op', 'attribute vec2 a;void main(){a+vec3(1.);gl_Position=vec4(1.);}', fragment),
            ('qual-uni-op', 'uniform vec2 u;void main(){u+vec3(1.);gl_Position=vec4(1.);}', fragment),
            ('qual-var-vs-op', 'varying vec2 v;void main(){v=vec2(1.);v+vec3(1.);gl_Position=vec4(1.);}', fragment),
            ('qual-var-fs-op', 'varying vec2 v;void main(){v=vec2(1.);gl_Position=vec4(1.);}',
             'precision mediump float;varying vec2 v;void main(){v+vec3(1.);gl_FragColor=vec4(1.);}'),
            ('qual-uni-assign', 'uniform int u;void main(){float x;x=u;gl_Position=vec4(1.);}', fragment),
            ('param-in-inc', 'void f(in int x){x++;}void main(){f(1);gl_Position=vec4(1.);}', fragment),
            ('param-inout-inc', 'void f(inout int x){++x;x--;}void main(){int a=1;f(a);gl_Position=vec4(1.);}', fragment),
            ('param-out-inc', 'void f(out int x){x=1;x++;}void main(){int a=0;f(a);gl_Position=vec4(1.);}', fragment),
            ('float-for-break', 'void main(){float s=0.;for(float i=0.;i<3.;i+=1.){if(i>1.)break;s+=i;}gl_Position=vec4(s);}', fragment),
            ('float-for-cont', 'void main(){float s=0.;for(float i=0.;i<3.;i++){if(i<1.)continue;s+=i;}gl_Position=vec4(s);}', fragment),
            ('float-for-idx', 'void main(){float a[4];a[0]=1.;a[1]=1.;a[2]=1.;a[3]=1.;for(float i=0.;i<2.;i+=1.){float x=a[int(i)];}gl_Position=vec4(1.);}', fragment),
            ('overload-builtin-ok', 'float abs(vec2 a,vec2 b){return a.x+b.x;}void main(){gl_Position=vec4(abs(vec2(1.),vec2(2.)));}', fragment),
            ('proto-after-main', 'float f(float x);void main(){gl_Position=vec4(f(1.));}float f(float x){return x;}', fragment),
            ('struct-assign-eq', 'struct S{float a;vec2 b;};void main(){S x=S(1.,vec2(2.));S y;y=x;bool ok=x==y;bool ne=x!=y;gl_Position=vec4(ok?1.:0.);}', fragment),
            ('float-idx-arith', 'void main(){float a[4];a[0]=1.;a[1]=1.;a[2]=1.;a[3]=1.;for(float i=0.;i<2.;i+=1.){float x=a[int(i+1.)];}gl_Position=vec4(1.);}', fragment),
            ('float-idx-lval', 'void main(){float a[4];for(float i=0.;i<2.;i+=1.){a[int(i+1.)]=i;}gl_Position=vec4(1.);}', fragment),
            ('struct-field-assign-nested', 'struct S{float a;vec2 b;};void main(){S s=S(1.,vec2(2.));float x=0.;{float x=3.;s.a=x;s.b=vec2(x);}gl_Position=vec4(s.a,s.b,x);}', fragment),
            ('struct-field-type-assign', 'struct S{float a;};void main(){S s=S(1.);{s.a=1;}gl_Position=vec4(s.a);}', fragment),
            ('if-paren-60', '#if ' + '(' * 60 + '1' + ')' * 60 + '\n' + vertex + '\n#endif\n', fragment),
            ('if-exp-16', '#define M0 1\n' + ''.join(f'#define M{i} M{i-1}+M{i-1}\n' for i in range(1, 17))
             + '#if M16\n' + vertex + '\n#endif\n', fragment),
            ('warn-macro-dd', '#define A__B 1.\n' + vertex.replace('1.', 'A__B'), fragment),
            ('warn-pragma', '#pragma foo(bar)\n' + vertex, fragment),
            ('r8-A1-struct-declarator', 'struct S{float a;}s;void main(){s.a=1.;gl_Position=vec4(s.a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A1b-uniform-struct-inline', 'uniform struct S{float a;}u;void main(){gl_Position=vec4(u.a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A2-struct-multi-field', 'struct S{float a,b;};void main(){S s=S(1.,2.);gl_Position=vec4(s.a+s.b);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A3-struct-dup-field', 'struct S{float a;float a;};void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A4-struct-empty', 'struct S{};void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A5-struct-redef', 'struct S{float a;};struct S{float b;};void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A6-struct-then-uniform-same-name', 'struct S{float a;};uniform float S;void main(){gl_Position=vec4(S);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A7-struct-varying', 'struct S{vec4 a;};varying S v;void main(){v.a=vec4(1.);gl_Position=vec4(1.);}', 'precision mediump float;struct S{vec4 a;};varying S v;void main(){gl_FragColor=v.a;}'),
            ('r8-A8-struct-attribute', 'struct S{vec4 a;};attribute S x;void main(){gl_Position=x.a;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A9-struct-local-def', 'void main(){struct S{float a;};S s=S(1.);gl_Position=vec4(s.a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A10-struct-nested', 'struct A{float x;};struct B{A a;};void main(){B b=B(A(1.));gl_Position=vec4(b.a.x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A11-struct-nested-lvalue', 'struct A{float x;};struct B{A a;};void main(){B b=B(A(1.));b.a.x=2.;gl_Position=vec4(b.a.x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A12-struct-field-swizzle-lvalue', 'struct S{vec2 b;};void main(){S s=S(vec2(1.));s.b.x=2.;gl_Position=vec4(s.b,0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A13-struct-field-compound-scalar', 'struct S{vec2 b;};void main(){S s=S(vec2(1.));s.b+=1.;gl_Position=vec4(s.b,0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A14-struct-ctor-int-arg', 'struct S{float a;};void main(){S s=S(1);gl_Position=vec4(s.a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A15-struct-ctor-array-field', 'struct S{float a[2];};void main(){S s=S(1.);gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A16-struct-array-assign', 'struct S{float a[2];};void main(){S x;S y;x=y;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A17-struct-array-eq', 'struct S{float a[2];};void main(){S x;S y;bool b=x==y;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A18-struct-sampler-local', 'struct S{sampler2D t;};void main(){S s;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A19-struct-uniform-name-mismatch', 'struct S{float a;};uniform S u;void main(){gl_Position=vec4(u.a);}', 'precision mediump float;struct T{float a;};uniform T u;void main(){gl_FragColor=vec4(u.a);}'),
            ('r8-A20-struct-uniform-field-count', 'struct S{float a;};uniform S u;void main(){gl_Position=vec4(u.a);}', 'precision mediump float;struct S{float a;float b;};uniform S u;void main(){gl_FragColor=vec4(u.a);}'),
            ('r8-A21-struct-uniform-type-before-name', 'struct S{float a;float b;};uniform S u;void main(){gl_Position=vec4(u.a);}', 'precision mediump float;struct S{vec2 a;float c;};uniform S u;void main(){gl_FragColor=vec4(u.c);}'),
            ('r8-A22-struct-uniform-nested-id-shift', 'struct A{float x;};struct B{A a;};uniform B u;void main(){gl_Position=vec4(u.a.x);}', 'precision mediump float;struct Z{float q;};struct A{float x;};struct B{A a;};uniform B u;void main(){gl_FragColor=vec4(u.a.x);}'),
            ('r8-A23-struct-uniform-nested-inner-diff', 'struct A{float x;};struct B{A a;};uniform B u;void main(){gl_Position=vec4(u.a.x);}', 'precision mediump float;struct A{vec2 x;};struct B{A a;};uniform B u;void main(){gl_FragColor=vec4(u.a.x.x);}'),
            ('r8-A24-struct-unary-neg', 'struct S{float a;};void main(){S s=S(1.);-s;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A25-struct-type-string', 'struct S{float a;};void main(){S s=S(1.);s+1.;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A26-struct-field-array-access', 'struct S{float a[2];};uniform S u;void main(){gl_Position=vec4(u.a[1]);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A27-struct-uniform-unused-mismatch', 'struct S{float a;};uniform S u;void main(){gl_Position=vec4(1.);}', 'precision mediump float;struct S{vec2 a;};uniform S u;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A28-struct-uniform-field-inc', 'struct S{float a;};uniform S u;void main(){u.a++;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A29-struct-fn-param-return', 'struct S{float a;};S f(S s){return s;}void main(){S s=S(1.);gl_Position=vec4(f(s).a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A31-struct-field-reserved', 'struct S{float gl_x;};void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A32-struct-embedded-def', 'struct A{struct B{float x;}b;};void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A33-struct-precision-qual', 'struct S{float a;};void main(){highp S s;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A34-local-shadows-struct-name', 'struct S{float a;};void main(){float S=1.;S s;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A35-struct-uniform-field-qualifier-string', 'struct S{float a;};uniform S u;void main(){u.a+vec2(1.);gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A36-struct-ternary', 'struct S{float a;};void main(){S x=S(1.);S y=true?x:x;gl_Position=vec4(y.a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A37-struct-field-dd', 'struct S{float a__b;};void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-B1-invariant-fs-only', 'varying vec4 v;void main(){v=vec4(1.);gl_Position=v;}', 'precision mediump float;invariant varying vec4 v;void main(){gl_FragColor=v;}'),
            ('r8-B2-invariant-vs-only', 'invariant varying vec4 v;void main(){v=vec4(1.);gl_Position=v;}', 'precision mediump float;varying vec4 v;void main(){gl_FragColor=v;}'),
            ('r8-B3-invariant-pointcoord', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;invariant gl_PointCoord;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-B4-invariant-uniform', 'uniform vec4 u;invariant u;void main(){gl_Position=u;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-B5-invariant-after-main', 'void main(){gl_Position=vec4(1.);}invariant gl_Position;', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-B6-invariant-fragcolor', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;invariant gl_FragColor;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-B7-invariant-redecl-both', 'varying vec4 v;invariant v;void main(){v=vec4(1.);gl_Position=v;}', 'precision mediump float;invariant varying vec4 v;void main(){gl_FragColor=v;}'),
            ('r8-B8-invariant-pointsize', 'invariant gl_PointSize;void main(){gl_PointSize=1.;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-B9-invariant-attribute', 'attribute vec4 a;invariant a;void main(){gl_Position=a;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C1-proto-undefined-call', 'float f(float x);void main(){gl_Position=vec4(f(1.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C2-proto-mutual-recursion', 'float f(float x);float g(float x){return f(x);}float f(float x){return g(x);}void main(){gl_Position=vec4(f(1.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C3-proto-attrs-17', 'attribute vec4 a0,a1,a2,a3,a4,a5,a6,a7,a8,a9,b0,b1,b2,b3,b4,b5,b6;vec4 f();void main(){gl_Position=f();}vec4 f(){return a0+a1+a2+a3+a4+a5+a6+a7+a8+a9+b0+b1+b2+b3+b4+b5+b6;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C4-proto-uni-4097', 'uniform vec4 u[4097];vec4 f();void main(){gl_Position=f();}vec4 f(){return u[0];}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C5-proto-varying-32', 'varying vec4 v[32];void main(){v[0]=vec4(1.);gl_Position=vec4(1.);}', 'precision mediump float;varying vec4 v[32];vec4 f();void main(){gl_FragColor=f();}vec4 f(){return v[0];}'),
            ('r8-C6-proto-ret-mismatch', 'float f(float x);vec2 f(float x){return vec2(x);}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C7-proto-qual-mismatch', 'float f(in float x);float f(out float x){x=1.;return 1.;}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C8-out-arg-literal', 'void f(out float x){x=1.;}void main(){f(1.);gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C9-inout-arg-uniform', 'uniform float u;void f(inout float x){x=1.;}void main(){f(u);gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C10-out-arg-expr', 'void f(out float x){x=1.;}void main(){float a;f(a+a);gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C11-const-param', 'float f(const in float x){return x;}void main(){gl_Position=vec4(f(1.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C12-array-param', 'float f(float a[2]){return a[0];}void main(){float b[2];b[0]=1.;b[1]=1.;gl_Position=vec4(f(b));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C13-local-shadows-fn-call', 'float f(float x){return x;}void main(){float f=1.;gl_Position=vec4(f(2.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C14-fn-after-main-named-like-local', 'void main(){float g=1.;gl_Position=vec4(g);}float g(float x){return x;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C15-fn-after-main-reads-main-local', 'float f();void main(){float q=1.;gl_Position=vec4(f());}float f(){return q;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C16-33-functions', 'void f0(){}void f1(){}void f2(){}void f3(){}void f4(){}void f5(){}void f6(){}void f7(){}void f8(){}void f9(){}void f10(){}void f11(){}void f12(){}void f13(){}void f14(){}void f15(){}void f16(){}void f17(){}void f18(){}void f19(){}void f20(){}void f21(){}void f22(){}void f23(){}void f24(){}void f25(){}void f26(){}void f27(){}void f28(){}void f29(){}void f30(){}void f31(){}void f32(){}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C17-return-in-if', 'float f(float x){if(x>0.)return 1.;return 0.;}void main(){gl_Position=vec4(f(1.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C18-return-in-main', 'void main(){gl_Position=vec4(1.);return;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C19-void-return-in-if', 'void f(){if(true)return;}void main(){f();gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C20-param-type-string', 'float f(float x){return x+vec2(1.);}void main(){gl_Position=vec4(f(1.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C21-builtin-overload-then-builtin', 'float abs(vec2 a,vec2 b){return a.x;}void main(){gl_Position=vec4(abs(-1.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C22-out-sampler-param', 'void f(out sampler2D t){}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C23-unnamed-param-def', 'float f(float){return 1.;}void main(){gl_Position=vec4(f(1.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C24-call-budget', 'float a(float x){return x;}float b(float x){return a(a(a(a(x))));}float c(float x){return b(b(b(b(x))));}float d(float x){return c(c(c(c(x))));}float e(float x){return d(d(d(d(x))));}float g(float x){return e(e(e(e(x))));}float h(float x){return g(g(g(g(x))));}void main(){gl_Position=vec4(h(1.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C25-two-returns', 'float f(){return 1.;return 2.;}void main(){gl_Position=vec4(f());}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C26-overload-int-float', 'float f(float x){return x;}float f(int x){return 2.;}void main(){gl_Position=vec4(f(1),f(1.),0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C28-self-recursion', 'float f(float x){return f(x);}void main(){gl_Position=vec4(f(1.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C29-builtin-prototype', 'float abs(float x);void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C30-uniform-arr-elem-type-string', 'uniform vec4 u[2];void main(){u[0]+vec3(1.);gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C31-void-unary', 'void f(){}void main(){-f();gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C32-fn-param-redecl', 'float f(float x){float x=1.;return x;}void main(){gl_Position=vec4(f(1.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-D1-swizzle-compound-scalar', 'void main(){vec4 v=vec4(1.);v.xy*=2.;gl_Position=v;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-D2-swizzle-compound-vec', 'void main(){vec4 v=vec4(1.);v.xy+=vec2(1.);gl_Position=v;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-D3-fragcolor-rgb-mul', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);gl_FragColor.rgb*=.5;}'),
            ('r8-D4-matrix-col-swizzle-lvalue', 'void main(){mat2 m=mat2(1.);m[0].x=2.;gl_Position=vec4(m[0],0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-D5-matrix-elem-lvalue', 'void main(){mat2 m=mat2(1.);m[0][1]=2.;gl_Position=vec4(m[0],0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-D6-nested-swizzle-lvalue', 'void main(){vec4 v=vec4(1.);v.xy.x=2.;gl_Position=v;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-D7-uniform-swizzle-postinc', 'uniform vec2 u;void main(){u.x++;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-D8-uniform-swizzle-preinc', 'uniform vec2 u;void main(){++u.x;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-D9-inc-rvalue', 'void main(){float a=1.;(a+a)++;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-D10-inc-literal', 'void main(){1++;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-D11-vector-index', 'void main(){vec4 v=vec4(1.);float x=v[1];gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-D12-chained-assign', 'void main(){float a;float b;a=b=1.;gl_Position=vec4(a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-D13-attr-swizzle-inc', 'attribute vec2 a;void main(){a.x++;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-D14-fragcoord-swizzle-inc', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragCoord.x++;gl_FragColor=vec4(1.);}'),
            ('r8-D15-swizzle-dup-compound', 'void main(){vec4 v=vec4(1.);v.xx+=vec2(1.);gl_Position=v;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E1-loop-prefix-inc', 'void main(){for(int i=0;i<2;++i){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E2-loop-constexpr-bound', 'void main(){for(int i=0;i<1+1;i++){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E3-loop-paren-bound', 'void main(){for(int i=0;i<(2);i++){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E4-loop-paren-init', 'void main(){for(int i=(0);i<2;i++){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E5-float-loop-int-init', 'void main(){for(float i=0;i<2.;i+=1.){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E6-float-loop-int-bound', 'void main(){for(float i=0.;i<2;i+=1.){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E7-float-loop-int-step', 'void main(){for(float i=0.;i<2.;i+=1){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E8-int-loop-float-bound', 'void main(){for(int i=0;i<2.;i++){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E9-loop-body-redecl-index', 'void main(){for(int i=0;i<2;i++){int i=1;}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E10-break-outside-loop', 'void main(){break;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E11-continue-outside-loop', 'void main(){continue;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E12-decl-then-break', 'void main(){float x break;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E13-loop-300', 'void main(){for(int i=0;i<300;i++){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E14-nested-break-continue', 'void main(){float s=0.;for(int i=0;i<3;i++){for(int j=0;j<3;j++){if(j==i)continue;if(j>1)break;s+=1.;}}gl_Position=vec4(s);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E15-inner-step-outer-index', 'void main(){for(int i=0;i<2;i++){for(int j=0;j<2;i++){}}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E16-float-loop-tenth', 'void main(){float s=0.;for(float i=0.;i<1.;i+=.1){s+=i;}gl_Position=vec4(s);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E20-loop-cond-and', 'void main(){for(int i=0;i<2&&true;i++){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E24-loop-neg-step-infinite', 'void main(){for(int i=0;i<2;i+=-1){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E25-loop-minus-minus-prefix', 'void main(){for(int i=2;i>0;--i){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E26-loop-index-shadow-in-nested-block', 'void main(){for(int i=0;i<2;i++){{int i=1;}}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-E27-float-loop-idx-mat', 'void main(){mat2 m=mat2(1.);for(float i=0.;i<2.;i+=1.){vec2 c=m[int(i)];}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-F1-pack-mat3-float31', 'varying mat3 m;varying float f[31];void main(){m=mat3(1.);f[0]=1.;gl_Position=vec4(1.);}', 'precision mediump float;varying mat3 m;varying float f[31];void main(){gl_FragColor=vec4(m[0],f[0]);}'),
            ('r8-F2-pack-mat3x10-float31', 'varying mat3 m[10];varying float f[31];void main(){m[0]=mat3(1.);f[0]=1.;gl_Position=vec4(1.);}', 'precision mediump float;varying mat3 m[10];varying float f[31];void main(){gl_FragColor=vec4(m[0][0],f[0]);}'),
            ('r8-F3-pack-float-bestfit', 'varying vec3 v[10];varying vec2 a[21];varying float f1[11],f2[11],f3[10],f4[10],f5[10];void main(){v[0]=vec3(1.);a[0]=vec2(1.);f1[0]=1.;f2[0]=1.;f3[0]=1.;f4[0]=1.;f5[0]=1.;gl_Position=vec4(1.);}', 'precision mediump float;varying vec3 v[10];varying vec2 a[21];varying float f1[11],f2[11],f3[10],f4[10],f5[10];void main(){gl_FragColor=vec4(v[0],a[0].x+f1[0]+f2[0]+f3[0]+f4[0]+f5[0]);}'),
            ('r8-F6-pointcoord', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(gl_PointCoord,0.,1.);}'),
            ('r8-F7-frontfacing', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=gl_FrontFacing?vec4(1.):vec4(0.);}'),
            ('r8-F9-unused-fs-varying-missing', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;varying vec3 p;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-F10-unused-varying-type-mismatch', 'varying vec2 p;void main(){gl_Position=vec4(1.);}', 'precision mediump float;varying vec3 p;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-F11-varying-array-size', 'varying vec4 v[2];void main(){v[0]=vec4(1.);gl_Position=vec4(1.);}', 'precision mediump float;varying vec4 v[3];void main(){gl_FragColor=v[0];}'),
            ('r8-F12-varying-arrayness', 'varying vec4 v[1];void main(){v[0]=vec4(1.);gl_Position=vec4(1.);}', 'precision mediump float;varying vec4 v;void main(){gl_FragColor=v;}'),
            ('r8-F13-pack-mat2x15-float31', 'varying mat2 m[15];varying float f[31];void main(){m[0]=mat2(1.);f[0]=1.;gl_Position=vec4(1.);}', 'precision mediump float;varying mat2 m[15];varying float f[31];void main(){gl_FragColor=vec4(m[0][0],f[0],0.);}'),
            ('r8-F14-pack-vec3-vec2-vec2', 'varying vec3 a[31];varying vec2 b[16];void main(){a[0]=vec3(1.);b[0]=vec2(1.);gl_Position=vec4(1.);}', 'precision mediump float;varying vec3 a[31];varying vec2 b[16];void main(){gl_FragColor=vec4(a[0],b[0].x);}'),
            ('r8-F15-pack-fragcoord-pointcoord-30', 'varying vec4 v[30];void main(){v[0]=vec4(1.);gl_Position=vec4(1.);}', 'precision mediump float;varying vec4 v[30];void main(){gl_FragColor=v[0]+gl_FragCoord;}'),
            ('r8-G1-vs-local-vs-fs-uniform', 'void main(){float x=1.;gl_Position=vec4(x);}', 'precision mediump float;uniform float x;void main(){gl_FragColor=vec4(x);}'),
            ('r8-G1b-fs-local-vs-vs-uniform', 'uniform float x;void main(){gl_Position=vec4(x);}', 'precision mediump float;void main(){float x=1.;gl_FragColor=vec4(x);}'),
            ('r8-G2-attribute-vs-uniform', 'attribute float x;void main(){gl_Position=vec4(x);}', 'precision mediump float;uniform float x;void main(){gl_FragColor=vec4(x);}'),
            ('r8-G4-unused-uniform-type-mismatch', 'uniform vec2 u;void main(){gl_Position=vec4(1.);}', 'precision mediump float;uniform vec3 u;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-G5-uniform-arrayness', 'uniform vec4 u[1];void main(){gl_Position=u[0];}', 'precision mediump float;uniform vec4 u;void main(){gl_FragColor=u;}'),
            ('r8-G6-uniform-array-too-large', 'uniform vec4 u[70000];void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-G7-varying-array-too-large', 'varying vec4 v[70000];void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-G8-attribute-array', 'attribute vec4 a[2];void main(){gl_Position=a[0];}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-G9-attribute-int', 'attribute int a;void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-G10-attribute-bool', 'attribute bool a;void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-G11-uniform-float-arrays-8192', 'uniform float a[4096];uniform float b[4096];void main(){gl_Position=vec4(a[0]+b[0]);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-G12-uniform-int-precision', 'uniform int i;void main(){gl_Position=vec4(float(i));}', 'precision mediump float;uniform int i;void main(){gl_FragColor=vec4(float(i));}'),
            ('r8-G14-samplercube-unary-neg', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;uniform samplerCube c;void main(){-c;gl_FragColor=vec4(1.);}'),
            ('r8-G15-sampler-eq', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;uniform sampler2D s;void main(){s==s;gl_FragColor=vec4(1.);}'),
            ('r8-G16-sampler-ternary', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;uniform sampler2D s;void main(){gl_FragColor=texture2D(true?s:s,vec2(0.));}'),
            ('r8-G19-vs-sampler-array-dynamic-index', 'uniform sampler2D s[2];attribute float k;void main(){gl_Position=texture2DLod(s[int(k)],vec2(0.),0.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-G20-local-sampler-param-out', 'uniform sampler2D s;void f(inout sampler2D t){}void main(){f(s);gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-G21-struct-sampler-uniform-ok', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;struct S{sampler2D t;float x;};uniform S u;void main(){gl_FragColor=texture2D(u.t,vec2(u.x));}'),
            ('r8-H1-ctor-swizzle-index', 'void main(){float a[2];a[0]=1.;float x=a[int(vec2(1.,0.).y)];gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H2-dead-branch-ctor-attrs', 'attribute vec4 a0,a1,a2,a3,a4,a5,a6,a7,a8,a9,b0,b1,b2,b3,b4,b5,b6;void main(){gl_Position=vec4(1.);if(vec2(1.).x>2.){gl_Position=a0+a1+a2+a3+a4+a5+a6+a7+a8+a9+b0+b1+b2+b3+b4+b5+b6;}}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H3-dead-branch-builtin-attrs', 'attribute vec4 a0,a1,a2,a3,a4,a5,a6,a7,a8,a9,b0,b1,b2,b3,b4,b5,b6;void main(){gl_Position=vec4(1.);if(abs(-1.)>2.){gl_Position=a0+a1+a2+a3+a4+a5+a6+a7+a8+a9+b0+b1+b2+b3+b4+b5+b6;}}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H4-dead-branch-ternary-attrs', 'attribute vec4 a0,a1,a2,a3,a4,a5,a6,a7,a8,a9,b0,b1,b2,b3,b4,b5,b6;void main(){gl_Position=vec4(1.);if(true?false:false){gl_Position=a0+a1+a2+a3+a4+a5+a6+a7+a8+a9+b0+b1+b2+b3+b4+b5+b6;}}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H5-float-div0', 'void main(){float x=1./0.;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H6-float-0div0', 'void main(){float x=0./0.;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H7-float-overflow-literal', 'void main(){float x=1e40;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H8-int-overflow-index', 'void main(){float a[2];float x=a[4294967296];gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H9-hex-overflow', 'void main(){int x=0x100000000;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H11-vec-ctor-int', 'void main(){gl_Position=vec4(1);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H12-vec-ctor-bool', 'void main(){gl_Position=vec4(true);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H13-vec-from-mat', 'void main(){gl_Position=vec4(mat2(1.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H14-ternary-type-mismatch', 'void main(){float x=true?1.:1;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H15-ternary-index', 'void main(){float a[2];a[0]=1.;float x=a[true?0:1];gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H17-float-mul-overflow', 'void main(){float x=1e38*10.;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-H18-ternary-nonbool', 'void main(){float x=1?1.:2.;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I1-multi-declarator', 'void main(){float a=1.,b=2.;gl_Position=vec4(a+b);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I2-const-local', 'void main(){const float c=1.;gl_Position=vec4(c);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I3-global-plain-var', 'float g;void main(){g=1.;gl_Position=vec4(g);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I4-vec-equality', 'void main(){bool b=vec2(1.)==vec2(1.);gl_Position=vec4(b?1.:0.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I5-xor', 'void main(){bool b=true^^false;gl_Position=vec4(b?1.:0.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I6-ivec', 'void main(){ivec2 v=ivec2(1);gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I7-sin', 'void main(){gl_Position=vec4(sin(1.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I8-fragdata', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragData[0]=vec4(1.);}'),
            ('r8-I9-builtin-const', 'void main(){gl_Position=vec4(float(gl_MaxVertexAttribs));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I10-local-array-size-expr', 'void main(){float a[1+1];a[0]=1.;gl_Position=vec4(a[0]);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I11-uniform-array-size-expr', 'uniform vec4 u[1+1];void main(){gl_Position=u[0];}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I12-local-array-hex-size', 'void main(){float a[0x2];a[0]=1.;gl_Position=vec4(a[0]);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I13-lowp-bool', 'void main(){lowp bool b=true;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I14-fs-local-precision', 'void main(){gl_Position=vec4(1.);}', 'void main(){precision mediump float;float x=1.;gl_FragColor=vec4(x);}'),
            ('r8-I15-fs-fn-return-no-precision', 'void main(){gl_Position=vec4(1.);}', 'float f(){return 1.;}precision mediump float;void main(){gl_FragColor=vec4(f());}'),
            ('r8-I16-blocks-33', 'void main(){{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I17-parens-49', 'void main(){gl_Position=vec4((((((((((((((((((((((((((((((((((((((((((((((((((1.))))))))))))))))))))))))))))))))))))))))))))))))));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I18-both-fail', 'x', 'y'),
            ('r8-P1-struct-uniform-size-overflow', 'struct S{mat4 a[4000000000];};uniform S u[4000000000];void main(){u[0].a;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A19b-struct-name-mismatch-highp', 'struct S{float a;};uniform S u;void main(){gl_Position=vec4(u.a);}', 'precision highp float;struct T{float a;};uniform T u;void main(){gl_FragColor=vec4(u.a);}'),
            ('r8-A22b-struct-nested-id-shift-highp', 'struct A{float x;};struct B{A a;};uniform B u;void main(){gl_Position=vec4(u.a.x);}', 'precision highp float;struct Z{float q;};struct A{float x;};struct B{A a;};uniform B u;void main(){gl_FragColor=vec4(u.a.x);}'),
            ('r8-A38-struct-uniform-array-size', 'struct S{float a;};uniform S u[2];void main(){gl_Position=vec4(u[1].a);}', 'precision highp float;struct S{float a;};uniform S u[3];void main(){gl_FragColor=vec4(u[1].a);}'),
            ('r8-A39-struct-sampler-eq', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;struct S{sampler2D t;};uniform S u;void main(){bool b=u==u;gl_FragColor=vec4(1.);}'),
            ('r8-A40-struct-sampler-ctor', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;struct S{sampler2D t;};uniform sampler2D s;void main(){S(s);gl_FragColor=vec4(1.);}'),
            ('r8-A41-struct-local-array', 'struct S{float a;};void main(){S s[2];s[0]=S(1.);gl_Position=vec4(s[0].a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A42-fn-then-struct-same-name', 'float S(float x){return x;}struct S{float a;};void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-A43-struct-sampler-array-units', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;struct S{sampler2D t;};uniform S u[33];void main(){gl_FragColor=texture2D(u[0].t,vec2(0.));}'),
            ('r8-P2-uniform-size-2pow31', 'uniform vec4 u[2147483648];void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-P3-struct-uniform-overflow-small', 'struct S{mat4 a[2147483647];mat4 b[2147483647];};uniform S u[2147483647];void main(){u[0].a;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-P4-struct-uniform-overflow-65536', 'struct S{mat4 a[65536];};uniform S u[65536];void main(){u[0].a;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-F16-pack-vec2-fallback-order', 'varying vec3 v[10];varying vec2 a[21];varying vec2 b[10];varying float f[21];void main(){v[0]=vec3(1.);a[0]=vec2(1.);b[0]=vec2(1.);f[0]=1.;gl_Position=vec4(1.);}', 'precision mediump float;varying vec3 v[10];varying vec2 a[21];varying vec2 b[10];varying float f[21];void main(){gl_FragColor=vec4(v[0],a[0].x+b[0].x+f[0]);}'),
            ('r8-F17-varying32-unused-in-fs', 'varying vec4 v[32];void main(){v[0]=vec4(1.);gl_Position=vec4(1.);}', 'precision mediump float;varying vec4 v[32];void main(){gl_FragColor=vec4(1.);}'),
            ('r8-F18-pack-mat4x7-float31', 'varying mat4 m[7];varying float f[3];void main(){m[0]=mat4(1.);f[0]=1.;gl_Position=vec4(1.);}', 'precision mediump float;varying mat4 m[7];varying float f[3];void main(){gl_FragColor=m[0][0]+f[0];}'),
            ('r8-C20b-param-operand-type-string', 'float f(float x){x+vec2(1.);return x;}void main(){gl_Position=vec4(f(1.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C20c-out-param-operand-type-string', 'void f(out float x){x=1.;x+vec2(1.);}void main(){float a;f(a);gl_Position=vec4(a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C33-inout-dup-swizzle-arg', 'void f(inout vec2 x){}void main(){vec4 v=vec4(1.);f(v.xx);gl_Position=v;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C34-out-arg-attribute', 'attribute float a;void f(out float x){x=1.;}void main(){f(a);gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C35-builtin-max-int-arg', 'void main(){gl_Position=vec4(max(1.,1));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C36-local-fn-shadow-nested-ok', 'float f(float x){return x;}void main(){{float f=1.;}gl_Position=vec4(f(2.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-C37-out-arg-loop-index-in', 'void f(in int k){}void main(){for(int i=0;i<2;i++){f(i);}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-T1-gl-position-type-string', 'void main(){gl_Position+vec3(1.);gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-T2-gl-pointsize-type-string', 'void main(){gl_PointSize+vec2(1.);gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-T3-gl-fragcolor-type-string', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);gl_FragColor+vec3(1.);}'),
            ('r8-T4-loop-index-type-string', 'void main(){for(int i=0;i<2;i++){i+vec2(1.);}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-T5-mod-assign', 'void main(){int x=5;x%=2;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-T6-octal-overflow', 'void main(){int x=040000000000;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-T7-vs-texture2D-ok', 'uniform sampler2D s;void main(){gl_Position=texture2D(s,vec2(0.));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I16b-blocks-40', 'void main(){{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I16c-blocks-200', 'void main(){{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I16d-ifs-50', 'void main(){if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)if(true)gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I17b-parens-200', 'void main(){gl_Position=vec4(((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((1.)))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I19-calls-60', 'float f(float x){return x;}void main(){gl_Position=vec4(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(1.)))))))))))))))))))))))))))))))))))))))))))))))))))))))))))));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I20-neg-chain-200', 'void main(){float x=1.;gl_Position=vec4(--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-I21-unary-plus-chain', 'void main(){float x=1.;gl_Position=vec4(+ + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + + x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-W1-two-div0-same-line', 'void main(){int x=1/0;int y=1/0;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-W2-two-int-overflow-same-line', 'void main(){int x=9999999999;int y=9999999999;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-U1-uninitialized-read', 'void main(){float a;gl_Position=vec4(a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-U2-out-param-read-back', 'void f(out float x){x=1.;}void main(){float a;f(a);gl_Position=vec4(a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r8-U3-struct-uniform-sampler-units-ok', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;struct S{sampler2D t;};uniform S u[2];void main(){gl_FragColor=texture2D(u[1].t,vec2(0.));}'),
            ('r8-W-struct-field-read', '\n        attribute vec2 corner;\n        uniform mat2 scale;\n        varying vec2 point;\n        void main(void) {\n            point = corner;\n            gl_Position = vec4(scale * corner, 0., 1.);\n        }', 'precision highp float;struct S{float a;};void main(){S s=S(.5);gl_FragColor=vec4(s.a,0.,0.,1.);}'),
            ('r8-W-struct-field-write', '\n        attribute vec2 corner;\n        uniform mat2 scale;\n        varying vec2 point;\n        void main(void) {\n            point = corner;\n            gl_Position = vec4(scale * corner, 0., 1.);\n        }', 'precision highp float;struct S{float a;};void main(){S s=S(.5);s.a=.25;gl_FragColor=vec4(s.a,0.,0.,1.);}'),
            ('r8-W-struct-eq', '\n        attribute vec2 corner;\n        uniform mat2 scale;\n        varying vec2 point;\n        void main(void) {\n            point = corner;\n            gl_Position = vec4(scale * corner, 0., 1.);\n        }', 'precision highp float;struct S{float a;};void main(){S x=S(1.);S y=S(2.);gl_FragColor=vec4(x==y?1.:0.,0.,0.,1.);}'),
            ('r8-W-break', '\n        attribute vec2 corner;\n        uniform mat2 scale;\n        varying vec2 point;\n        void main(void) {\n            point = corner;\n            gl_Position = vec4(scale * corner, 0., 1.);\n        }', 'precision highp float;void main(){float s=0.;for(int i=0;i<4;i++){if(i==2)break;s+=1.;}gl_FragColor=vec4(s/4.,0.,0.,1.);}'),
            ('r8-W-continue', '\n        attribute vec2 corner;\n        uniform mat2 scale;\n        varying vec2 point;\n        void main(void) {\n            point = corner;\n            gl_Position = vec4(scale * corner, 0., 1.);\n        }', 'precision highp float;void main(){float s=0.;for(int i=0;i<4;i++){if(i<2)continue;s+=1.;}gl_FragColor=vec4(s/4.,0.,0.,1.);}'),
            ('r8-W-out-param', '\n        attribute vec2 corner;\n        uniform mat2 scale;\n        varying vec2 point;\n        void main(void) {\n            point = corner;\n            gl_Position = vec4(scale * corner, 0., 1.);\n        }', 'precision highp float;void f(out float x){x=.5;}void main(){float a=0.;f(a);gl_FragColor=vec4(a,0.,0.,1.);}'),
            ('r8-W-prototype-call', '\n        attribute vec2 corner;\n        uniform mat2 scale;\n        varying vec2 point;\n        void main(void) {\n            point = corner;\n            gl_Position = vec4(scale * corner, 0., 1.);\n        }', 'precision highp float;float f();void main(){gl_FragColor=vec4(f(),0.,0.,1.);}float f(){return .5;}'),
            ('r8-W-swizzle-compound', '\n        attribute vec2 corner;\n        uniform mat2 scale;\n        varying vec2 point;\n        void main(void) {\n            point = corner;\n            gl_Position = vec4(scale * corner, 0., 1.);\n        }', 'precision highp float;void main(){vec4 v=vec4(.5);v.x+=.25;gl_FragColor=v;}'),
            ('r8-W-postinc-stmt', '\n        attribute vec2 corner;\n        uniform mat2 scale;\n        varying vec2 point;\n        void main(void) {\n            point = corner;\n            gl_Position = vec4(scale * corner, 0., 1.);\n        }', 'precision highp float;void main(){float a=0.;a++;gl_FragColor=vec4(a*.5,0.,0.,1.);}'),
            # Round 3 (r10) seen diagnostics — every case fails on b33f3e82
            ('r10-prec-void-ret', 'highp void f(){}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-struct-in-param', 'void f(struct S{float a;} s){}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-struct-arr-ret', 'struct S{float a[2];};S f(){S s;return s;}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-arr-assign', 'void main(){float a[2];float b[2];a=b;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-nonvoid-main', 'float main(){return 1.;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-proto-const-diff', 'float f(const float x);float f(float x){return x;}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-sampler-ret', 'sampler2D f(){}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-float-f-suffix', 'void main(){float x=1.0f;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-pragma-inv-all-vs', '#pragma STDGL invariant(all)\nvarying vec4 v;void main(){v=vec4(1.);gl_Position=v;}', 'precision mediump float;varying vec4 v;void main(){gl_FragColor=v;}'),
            ('r10-pragma-inv-all-both', '#pragma STDGL invariant(all)\nvarying vec4 v;void main(){v=vec4(1.);gl_Position=v;}', '#pragma STDGL invariant(all)\nprecision mediump float;varying vec4 v;void main(){gl_FragColor=v;}'),
            ('r10-paren-comma', 'void main(){float x=(1.,2.);gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-ternary-assign-const', 'void main(){float a=0.,b=0.;(true?a:b)=1.;gl_Position=vec4(a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-mac-arg-comma-paren', '#define F(x) (x)\nvoid main(){gl_Position=vec4(F((1.,2.)));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-kw-input-type', 'input float x;void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-no-main', 'float x=1.;', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-void-var', 'void main(){void x;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-void-global', 'void x;void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-qual-order-uniform', 'highp uniform float x;void main(){gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-qual-order-const', 'void main(){highp const float x=1.;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-local-uniform', 'void main(){uniform float x;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-local-attribute', 'void main(){attribute float x;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-local-varying', 'void main(){varying float x;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-es3-bitand', 'void main(){int a=1&2;gl_Position=vec4(float(a));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-es3-lshift', 'void main(){int a=1<<2;gl_Position=vec4(float(a));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-es3-bitnot', 'void main(){int a=~1;gl_Position=vec4(float(a));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-es3-uint-lit', 'void main(){int a=1u;gl_Position=vec4(float(a));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-arr-size-0', 'void main(){float a[0];gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-redef-var-fn', 'float f=1.;float f(){return 1.;}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-redef-builtin', 'void main(){float gl_Position=1.;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-id-gl-field', 'struct S{float gl_a;};void main(){S s;s.gl_a=1.;gl_Position=vec4(s.gl_a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-id-gl-fn', 'float gl_f(){return 1.;}void main(){gl_Position=vec4(gl_f());}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-field-oob-rgba', 'void main(){vec2 v=vec2(1.);vec4 x=v.rgba;gl_Position=x;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-field-mix-xr', 'void main(){vec2 v=vec2(1.);vec2 x=v.xr;gl_Position=vec4(x,0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-follow-two-undef', 'void main(){float x=u1;float y=u2;gl_Position=vec4(x+y);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-follow-two-type', 'void main(){float x=1;int y=1.0;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-follow-struct-field', 'struct S{float a;};void main(){S s;float x=s.b;float y=s.c;gl_Position=vec4(x+y);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-for-no-init', 'void main(){int i=0;for(;i<2;i++){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-for-no-cond', 'void main(){for(int i=0;;i++){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-for-no-step', 'void main(){for(int i=0;i<2;){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-fold-pow-neg', 'void main(){float x=pow(-1.,2.);gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-fold-pow-zero', 'void main(){float x=pow(0.,-1.);gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-fold-log-neg', 'void main(){float x=log(-1.);gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-fold-log2-zero', 'void main(){float x=log2(0.);gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-fold-sqrt-neg', 'void main(){float x=sqrt(-1.);gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-fold-invsqrt-zero', 'void main(){float x=inversesqrt(0.);gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-fold-acos-2', 'void main(){float x=acos(2.);gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-fold-asin-2', 'void main(){float x=asin(-2.);gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-fold-atan-00', 'void main(){float x=atan(0.,0.);gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-fold-smoothstep', 'void main(){float x=smoothstep(1.,0.,.5);gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-fold-norm-zero', 'void main(){vec2 v=normalize(vec2(0.));gl_Position=vec4(v,0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r10-fold-nan-mul', 'void main(){float x=(1./0.)*0.;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            # Round 4 (r11) seen diagnostics — every case fails on 20b803ce
            ('r11-rec-const-no-init', 'void main(){const float c;gl_Position=vec4(c);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-rec-tex2dlod-fs', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;uniform sampler2D s;void main(){gl_FragColor=texture2DLod(s,vec2(0.),0.);}'),
            ('r11-rec-ctor-sampler', 'void main(){sampler2D x=sampler2D(0);gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-rec-void-binop', 'void f(){}void main(){float x=f()+1.;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-const-out-param', 'void f(const out float x){x=1.;}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-const-inout-param', 'void f(const inout float x){x=1.;}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-es3-arr-of-arr', 'void main(){float a[2][3];gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-es3-arr-ctor', 'void main(){float a[2]=float[2](1.,2.);gl_Position=vec4(a[0]);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-es3-arr-unsized', 'void main(){float a[];gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-es3-method-len', 'void main(){float a[2];int n=a.length();gl_Position=vec4(float(n));}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-es3-global-in', 'in vec4 pos;void main(){gl_Position=pos;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-es3-global-out', 'out vec4 col;void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-fs-attribute', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;attribute vec2 a;void main(){gl_FragColor=vec4(a,0.,1.);}'),
            ('r11-struct-void-mem', 'struct S{void a;};void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-struct-const-mem', 'struct S{const float a;};void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-main-with-param', 'void main(float x){gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-vec-idx-oob', 'void main(){vec2 v=vec2(1.);float x=v[2];gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-mat-idx-oob', 'void main(){mat2 m=mat2(1.);vec2 v=m[2];gl_Position=vec4(v,0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-fragdata-nz', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragData[1]=vec4(1.);}'),
            ('r11-idx-non-arr', 'void main(){float f=1.;float x=f[0];gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-field-on-mat', 'void main(){mat2 m=mat2(1.);float x=m.x;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-fn-second-body', 'float f(){return 1.;}float f(){return 2.;}void main(){gl_Position=vec4(f());}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-fn-no-return', 'float f(){}void main(){gl_Position=vec4(f());}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-ctor-struct-args', 'struct S{float a;float b;};void main(){S s=S(1.);gl_Position=vec4(s.a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-ctor-struct-in-vec', 'struct S{float a;};void main(){S s=S(1.);vec2 v=vec2(s);gl_Position=vec4(v,0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-ctor-array-arg', 'void main(){float a[2];vec2 v=vec2(a);gl_Position=vec4(v,0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-ctor-mat-from-mat2', 'void main(){mat2 m=mat2(1.);mat3 m3=mat3(m,1.);gl_Position=vec4(m3[0],1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-ctor-no-args', 'void main(){vec2 v=vec2();gl_Position=vec4(v,0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-and-nonbool', 'void main(){bool b=1 && true;gl_Position=vec4(b?1.:0.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-cmp-vec', 'void main(){bool b=vec2(1.)<vec2(2.);gl_Position=vec4(b?1.:0.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-arr-eq', 'void main(){float a[2];float b[2];bool c=a==b;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-const-nonconst-init', 'void main(){float a=1.;const float b=a;gl_Position=vec4(b);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-init-uniform', 'uniform float u=1.;void main(){gl_Position=vec4(u);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-init-attribute', 'attribute float a=1.;void main(){gl_Position=vec4(a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-prec-default-vec2', 'precision highp vec2;void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-prec-default-ivec2', 'precision highp ivec2;void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-proto-in-const', 'float f(float x);float f(const float x){return x;}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r11-lval-nonconst-preinc', 'void main(){float a=1.,b=2.;++(a+b);gl_Position=vec4(a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            # Round 5 (r12) seen diagnostics — every case fails on c4569392
            ('r12-undef-read-vs', 'void main(){vec4 v=u;gl_Position=v;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-undef-read-fs', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=u;}'),
            ('r12-undef-write-vs', 'void main(){u=1.;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-undef-glpos-fs', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_Position=vec4(1.);gl_FragColor=vec4(1.);}'),
            ('r12-undef-fragcoord-vs', 'void main(){gl_Position=gl_FragCoord;}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-undef-pointcoord-vs', 'void main(){gl_Position=vec4(gl_PointCoord,0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-undef-fragdepth-fs', 'void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragDepthEXT=0.5;gl_FragColor=vec4(1.);}'),
            ('r12-undef-ctor-arg', 'void main(){vec2 v=vec2(u,1.,2.);gl_Position=vec4(v,0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-decl-void-prec-call', 'highp void f(){}void main(){f();gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-decl-sampler-ret-call', 'sampler2D f(){}void main(){f();gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-decl-struct-arr-ret-call', 'struct S{float a[2];};S f(){S s;return s;}void main(){f();gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-decl-proto-ret-2body', 'float f(){return 1.;}int f(){return 1;}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-decl-reserved-struct-var', 'struct gl_S{float a;};void main(){gl_S s;s.a=1.;gl_Position=vec4(s.a);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-loop-bad-init-type', 'void main(){for(bool i=false;i<true;i++){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-loop-bad-init-step', 'void main(){for(vec2 i=vec2(0.);i.x<2.;i.x+=1.){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-arr-size-nonconst', 'void main(){int n=2;float a[n];gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-ret-first-class-arr', 'float[2] f(){float a[2];return a;}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-const-arr-decl', 'void main(){const float a[2];gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-reserved-prec-superp', 'precision superp float;void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-ctor-void-noargs', 'void main(){void();gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-ctor-sampler-noargs', 'void main(){sampler2D();gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-cmp-bool-lt', 'void main(){bool b=true<false;gl_Position=vec4(b?1.:0.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-cmp-struct-lt', 'struct S{float a;};void main(){S a=S(1.),b=S(2.);bool c=a<b;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-lval-depthrange', 'void main(){gl_DepthRange.near=0.;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-lval-depthrange-whole', 'void main(){gl_DepthRange=gl_DepthRange;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-struct-nest-5', 'struct A{float x;};struct B{A x;};struct C{B x;};struct D{C x;};struct E{D x;};void main(){E e;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-fold-clamp-minmax', 'void main(){float x=clamp(.5,2.,1.);gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-fold-clamp-vec', 'void main(){vec2 x=clamp(vec2(.5),vec2(2.,0.),vec2(1.,1.));gl_Position=vec4(x,0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-proto-ret-mismatch', 'float f();int f(){return 1;}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-fn-def-syntax-brace', 'void f() { void g() {} } void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r12-fn-def-syntax-paren', 'void main(){void f(){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            # Round 6 (r13) seen diagnostics — every case fails on a3910828
            ('r13-local-fn-proto', 'void main(){void f();gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-local-fn-proto-arg', 'void main(){float f(float x);gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-uni-prec-both-unused', 'uniform highp float u;void main(){gl_Position=vec4(1.);}', 'precision mediump float;uniform mediump float u;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-uni-prec-vs-only', 'uniform highp float u;void main(){gl_Position=vec4(u);}', 'precision mediump float;uniform mediump float u;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-uni-prec-fs-only', 'uniform highp float u;void main(){gl_Position=vec4(1.);}', 'precision mediump float;uniform mediump float u;void main(){gl_FragColor=vec4(u);}'),
            ('r13-qual-inv-not-first', 'varying invariant float v;void main(){v=1.;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-qual-inv-prec', 'highp invariant varying float v;void main(){v=1.;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-qual-dup-prec', 'highp mediump float x;void main(){gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-qual-combo-const-uni', 'const uniform float x=1.;void main(){gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-qual-inv-undef', 'invariant no_such_var;void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-unk-type-local-uint', 'void main(){uint x;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-loop-cond-no-idx', 'void main(){int j=0;for(int i=0;j<2;i++){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-loop-step-no-idx', 'void main(){int j=0;for(int i=0;i<2;j++){}gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-lval-call-assign', 'float f(){return 1.;}void main(){f()=2.;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-lval-ternary-nonconst', 'uniform bool b;void main(){float x=0.,y=0.;(b?x:y)=1.;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-fn-as-val', 'float f(){return 1.;}void main(){float x=f;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-void-param-named', 'void f(void x){}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-float-arr-size', 'void main(){float a[1.5];gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-unsized-arr-param', 'void f(float a[]){}void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-const-struct-arr-noinit', 'struct S{float a[2];};void main(){const S s;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-prec-default-struct', 'struct S{float a;};precision highp S;void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-prec-no-type', 'precision mediump;void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-cas-prec-bool', 'void main(){highp bool b=true;gl_Position=vec4(b?1.:0.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-cas-nonconst-arr', 'void main(){int n=2;float a[n];a[0]=1.;gl_Position=vec4(a[0]);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-cas-token-paste', 'void main(){float x=a##b;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-cas-vec-pluseq-int', 'void main(){vec2 v=vec2(1.);v+=1;gl_Position=vec4(v,0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-cas-eq-vec-mismatch', 'void main(){bool b=vec2(1.)==vec3(1.);gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-es3-iface-block', 'uniform U { float a; };void main(){gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-es3-type-arr-decl', 'void main(){float[2] a;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-es3-c-cast', 'void main(){float x=(float)1;gl_Position=vec4(x);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-es3-else-no-if', 'void main(){else;gl_Position=vec4(1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
            ('r13-es3-ctor-in-qual', 'void main(){vec2 v=vec2(in 1.,2.);gl_Position=vec4(v,0.,1.);}', 'precision mediump float;void main(){gl_FragColor=vec4(1.);}'),
        ]
    for name, vs, fs in pairs:
        yield name, shader_request(vs, fs)


VALUE_VERTEX = (
    'attribute vec2 position;attribute vec2 texcoord;varying highp vec2 uv;'
    'void main(){uv=texcoord;gl_Position=vec4(position,0.,1.);}'
)


def value_request(vertex: str, fragment: str, uniforms: str = '') -> bytes:
    payload = vertex + '\0' + fragment + ('\0' + uniforms if uniforms else '')
    return b'\xfb' + payload.encode('ascii')


def values(holdout: bool) -> Iterator[tuple[str, bytes]]:
    vs = VALUE_VERTEX
    def f(body: str, header: str = '') -> str:
        return f'precision highp float;{header}void main(){{{body}}}'

    if holdout:
        cases = [
            ('h-const-color', vs, f('gl_FragColor=vec4(.25,.5,.75,1.);'), ''),
            ('h-uv-grad', vs, f('gl_FragColor=vec4(uv,0.,1.);', 'varying highp vec2 uv;'), ''),
            ('h-struct-sum', vs, f('S s=S(.25,.5);gl_FragColor=vec4(s.a+s.b,s.a,s.b,1.);', 'struct S{float a;float b;};'), ''),
            ('h-loop-accum', vs, f('float s=0.;for(int i=0;i<5;i++){if(i==2)continue;s+=.125;}gl_FragColor=vec4(s,0.,0.,1.);'), ''),
            ('h-int-wrap', vs, f('int a=u+1-u;int b=65536;gl_FragColor=vec4(float(a)*.5,float(b*b),0.,1.);', 'uniform int u;'), 'i1:u=16777216'),
            ('h-ternary-sc', vs, f('float a=.25;float b=true?a:(a=.75);gl_FragColor=vec4(a,b,0.,1.);'), ''),
            ('h-global-reset', vs, f('g+=.25;gl_FragColor=vec4(g,0.,0.,1.);', 'float g=0.;'), ''),
            ('h-nested-loop-mod', vs, f('float s=0.;for(int i=1;i<5;i++){for(int j=1;j<4;j++){s+=mod(float(i*j),3.)*.125;}}gl_FragColor=vec4(s,0.,0.,1.);'), ''),
            ('h-struct-array-swizzle', vs, f('struct P{vec2 v;float w[2];};P p[2];p[0].v=vec2(.25,.5);p[0].w[0]=.75;p[0].w[1]=.25;p[1].v=p[0].v.yx*.5;p[1].w[1]=p[0].w[0]+p[0].w[1];gl_FragColor=vec4(p[1].v,p[1].w[1],1.);'), ''),
            ('h-matrix-col', vs, f('mat3 m=mat3(.25,.5,.75,1.,.25,.5,.75,1.,.25);vec3 v=m[1];v.z=v.x+v.y;m[2]=v*.5;gl_FragColor=vec4(m[2].xy,m[1].z,1.);'), ''),
            ('h-fragcoord', vs, f('gl_FragColor=vec4(gl_FragCoord.xy/16.,0.,1.);'), ''),
        ]
        for name, v, frag, uni in cases:
            yield name, value_request(v, frag, uni)
        return

    cases: list[tuple[str, str, str, str]] = [
        # 1. All 9 r8 wrong-result probes
        ('r8-W-struct-field-read', vs, f('S s=S(.5);gl_FragColor=vec4(s.a,0.,0.,1.);', 'struct S{float a;};'), ''),
        ('r8-W-struct-field-write', vs, f('S s=S(.5);s.a=.25;gl_FragColor=vec4(s.a,0.,0.,1.);', 'struct S{float a;};'), ''),
        ('r8-W-struct-eq', vs, f('S x=S(1.);S y=S(2.);gl_FragColor=vec4(x==y?1.:0.,0.,0.,1.);', 'struct S{float a;};'), ''),
        ('r8-W-break', vs, f('float s=0.;for(int i=0;i<4;i++){if(i==2)break;s+=1.;}gl_FragColor=vec4(s/4.,0.,0.,1.);'), ''),
        ('r8-W-continue', vs, f('float s=0.;for(int i=0;i<4;i++){if(i<2)continue;s+=1.;}gl_FragColor=vec4(s/4.,0.,0.,1.);'), ''),
        ('r8-W-out-param', vs, f('float a=0.;fn(a);gl_FragColor=vec4(a,0.,0.,1.);', 'void fn(out float x){x=.5;}'), ''),
        ('r8-W-prototype-call', vs, 'precision highp float;float fn();void main(){gl_FragColor=vec4(fn(),0.,0.,1.);}float fn(){return .5;}', ''),
        ('r8-W-swizzle-compound', vs, f('vec4 v=vec4(.5);v.x+=.25;gl_FragColor=v;'), ''),
        ('r8-W-postinc-stmt', vs, f('float a=0.;a++;gl_FragColor=vec4(a*.5,0.,0.,1.);'), ''),

        # 2. Multi-fragment state isolation & global initializers
        ('state-global-no-accum', vs, f('g+=.25;gl_FragColor=vec4(g,0.,0.,1.);', 'float g=0.;'), ''),
        ('state-global-init-const', vs, f('gl_FragColor=vec4(g,0.,0.,1.);', 'const float c=.5;float g=c;'), ''),
        ('state-global-init-global', vs, f('gl_FragColor=vec4(b,0.,0.,1.);', 'float a=.25;float b=a+.5;'), ''),
        ('state-global-init-uniform', vs, f('gl_FragColor=vec4(g,0.,0.,1.);', 'uniform float u;float g=u;'), 'f1:u=0.75'),
        ('state-global-init-uniform-expr', vs, f('gl_FragColor=vec4(g,0.,0.,1.);', 'uniform vec2 u;vec2 g=u*.5;'), 'f2:u=0.5,1.0'),
        ('state-fn-local-no-carry', vs, f('float a=bump();float b=bump();gl_FragColor=vec4(a,b,0.,1.);', 'float bump(){float x;x+=.25;return x;}'), ''),
        ('state-unwritten-fragcolor', vs, f('if(gl_FragCoord.x<8.)gl_FragColor=vec4(1.,0.,0.,1.);'), ''),
        ('state-uninitialized-local', vs, f('float x;gl_FragColor=vec4(x,0.,0.,1.);'), ''),
        ('state-uninitialized-vec', vs, f('vec3 v;gl_FragColor=vec4(v,1.);'), ''),
        ('state-uninitialized-struct', vs, f('S s;gl_FragColor=vec4(s.a,s.b,0.,1.);', 'struct S{float a;float b;};'), ''),

        # 3. Built-in variables & constants
        ('bi-fragcoord-xy', vs, f('gl_FragColor=vec4(gl_FragCoord.x/16.,gl_FragCoord.y/16.,0.,1.);'), ''),
        ('bi-fragcoord-zw', vs, f('gl_FragColor=vec4(gl_FragCoord.z,gl_FragCoord.w*.5,0.,1.);'), ''),
        ('bi-frontfacing', vs, f('gl_FragColor=vec4(gl_FrontFacing?1.:0.,0.,0.,1.);'), ''),
        ('bi-depthrange', vs, f('gl_FragColor=vec4(gl_DepthRange.near,gl_DepthRange.far*.5,gl_DepthRange.diff*.5,1.);'), ''),
        ('bi-fragdata', vs, f('gl_FragData[0]=vec4(.25,.5,.75,1.);'), ''),
        ('bi-max-attribs', vs, f('gl_FragColor=vec4(float(gl_MaxVertexAttribs)/32.,0.,0.,1.);'), ''),
        ('bi-max-varying', vs, f('gl_FragColor=vec4(float(gl_MaxVaryingVectors)/64.,0.,0.,1.);'), ''),
        ('bi-max-texunits', vs, f('gl_FragColor=vec4(float(gl_MaxTextureImageUnits)/64.,0.,0.,1.);'), ''),
        ('bi-max-drawbuf', vs, f('gl_FragColor=vec4(float(gl_MaxDrawBuffers)*.5,0.,0.,1.);'), ''),
        ('bi-uv-varying', vs, f('gl_FragColor=vec4(uv.x,uv.y,0.,1.);', 'varying highp vec2 uv;'), ''),

        # 4. Short-circuit & control flow
        ('sc-ternary-true-assign', vs, f('float a=.25;float b=true?.5:(a=1.);gl_FragColor=vec4(a,b,0.,1.);'), ''),
        ('sc-ternary-false-assign', vs, f('float a=.25;float b=false?(a=1.):.5;gl_FragColor=vec4(a,b,0.,1.);'), ''),
        ('sc-ternary-discard-untaken', vs, f('float x=true?.5:k();gl_FragColor=vec4(x,0.,0.,1.);', 'float k(){discard;return 1.;}'), ''),
        ('sc-ternary-inout-untaken', vs, f('float a=.25;float x=true?.5:m(a);gl_FragColor=vec4(a,x,0.,1.);', 'float m(inout float v){v=1.;return v;}'), ''),
        ('sc-ternary-nested', vs, f('float x=gl_FragCoord.x<4.?.25:(gl_FragCoord.x<12.?.5:.75);gl_FragColor=vec4(x,0.,0.,1.);'), ''),
        ('sc-and-discard', vs, f('bool b=false&&k();gl_FragColor=vec4(b?1.:.5,0.,0.,1.);', 'bool k(){discard;return true;}'), ''),
        ('sc-or-discard', vs, f('bool b=true||k();gl_FragColor=vec4(b?.5:1.,0.,0.,1.);', 'bool k(){discard;return false;}'), ''),
        ('sc-and-sideeffect', vs, f('float a=.25;bool b=false&&m(a);gl_FragColor=vec4(a,b?1.:0.,0.,1.);', 'bool m(inout float v){v=1.;return true;}'), ''),
        ('sc-or-sideeffect', vs, f('float a=.25;bool b=true||m(a);gl_FragColor=vec4(a,b?1.:0.,0.,1.);', 'bool m(inout float v){v=1.;return true;}'), ''),
        ('cf-if-else', vs, f('vec4 c=vec4(0.,0.,0.,1.);if(gl_FragCoord.x<8.)c.r=.5;else c.g=.5;gl_FragColor=c;'), ''),
        ('cf-if-elseif-else', vs, f('float v=0.;if(gl_FragCoord.y<5.)v=.25;else if(gl_FragCoord.y<11.)v=.5;else v=.75;gl_FragColor=vec4(v,0.,0.,1.);'), ''),
        ('cf-discard-half', vs, f('if(gl_FragCoord.x<8.)discard;gl_FragColor=vec4(0.,1.,0.,1.);'), ''),
        ('cf-return-main', vs, f('gl_FragColor=vec4(.25,0.,0.,1.);if(gl_FragCoord.x<8.)return;gl_FragColor=vec4(.75,0.,0.,1.);'), ''),
        ('cf-return-in-if', vs, f('gl_FragColor=vec4(fn(gl_FragCoord.x),0.,0.,1.);', 'float fn(float x){if(x<8.)return .25;return .75;}'), ''),
        ('cf-void-early-return', vs, f('float a=.25;fn(gl_FragCoord.x,a);gl_FragColor=vec4(a,0.,0.,1.);', 'void fn(float x,inout float a){if(x<8.)return;a=.75;}'), ''),
        ('cf-for-int-asc', vs, f('float s=0.;for(int i=0;i<4;i++)s+=.125;gl_FragColor=vec4(s,0.,0.,1.);'), ''),
        ('cf-for-int-le', vs, f('float s=0.;for(int i=0;i<=3;i++)s+=.125;gl_FragColor=vec4(s,0.,0.,1.);'), ''),
        ('cf-for-int-desc', vs, f('float s=0.;for(int i=4;i>0;i--)s+=.125;gl_FragColor=vec4(s,0.,0.,1.);'), ''),
        ('cf-for-int-ge', vs, f('float s=0.;for(int i=3;i>=0;i--)s+=.125;gl_FragColor=vec4(s,0.,0.,1.);'), ''),
        ('cf-for-int-step2', vs, f('float s=0.;for(int i=0;i<8;i+=2)s+=.125;gl_FragColor=vec4(s,0.,0.,1.);'), ''),
        ('cf-for-int-sub2', vs, f('float s=0.;for(int i=8;i>0;i-=2)s+=.125;gl_FragColor=vec4(s,0.,0.,1.);'), ''),
        ('cf-for-prefix-inc', vs, f('float s=0.;for(int i=0;i<4;++i)s+=.125;gl_FragColor=vec4(s,0.,0.,1.);'), ''),
        ('cf-for-prefix-dec', vs, f('float s=0.;for(int i=4;i>0;--i)s+=.125;gl_FragColor=vec4(s,0.,0.,1.);'), ''),
        ('cf-for-zero-iters', vs, f('float s=.5;for(int i=0;i<0;i++)s=1.;gl_FragColor=vec4(s,0.,0.,1.);'), ''),
        ('cf-for-float', vs, f('float s=0.;for(float i=0.;i<2.;i+=.5)s+=.125;gl_FragColor=vec4(s,0.,0.,1.);'), ''),
        ('cf-for-nested-break-cont', vs, f('float s=0.;for(int i=0;i<4;i++){for(int j=0;j<4;j++){if(j==i)continue;if(j>2)break;s+=.0625;}}gl_FragColor=vec4(s,0.,0.,1.);'), ''),
        ('cf-for-nested-256x256', vs, f('int s=0;for(int i=0;i<64;i++){for(int j=0;j<64;j++){s+=1;}}gl_FragColor=vec4(float(s)/4096.,0.,0.,1.);'), ''),

        # 5. Structs & arrays
        ('st-multi-field', vs, f('S s=S(.25,vec2(.5,.75));gl_FragColor=vec4(s.a,s.b,1.);', 'struct S{float a;vec2 b;};'), ''),
        ('st-copy', vs, f('S a=S(.25,.5);S b=a;a.x=1.;gl_FragColor=vec4(b.x,b.y,0.,1.);', 'struct S{float x;float y;};'), ''),
        ('st-eq-true', vs, f('S a=S(.5,.25);S b=S(.5,.25);gl_FragColor=vec4(a==b?1.:0.,a!=b?1.:0.,0.,1.);', 'struct S{float x;float y;};'), ''),
        ('st-eq-false', vs, f('S a=S(.5,.25);S b=S(.5,.75);gl_FragColor=vec4(a==b?1.:0.,a!=b?1.:0.,0.,1.);', 'struct S{float x;float y;};'), ''),
        ('st-nested-read-write', vs, f('B b=B(A(.25));b.a.x=.75;gl_FragColor=vec4(b.a.x,0.,0.,1.);', 'struct A{float x;};struct B{A a;};'), ''),
        ('st-nested-depth4', vs, f('D d=D(C(B(A(.5))));gl_FragColor=vec4(d.c.b.a.x,0.,0.,1.);', 'struct A{float x;};struct B{A a;};struct C{B b;};struct D{C c;};'), ''),
        ('st-field-swizzle-assign', vs, f('S s=S(vec4(.25));s.v.xy=vec2(.5,.75);gl_FragColor=s.v;', 'struct S{vec4 v;};'), ''),
        ('st-field-compound', vs, f('S s=S(.25);s.a+=.5;gl_FragColor=vec4(s.a,0.,0.,1.);', 'struct S{float a;};'), ''),
        ('st-fn-param-return', vs, f('S s=fn(S(.25));gl_FragColor=vec4(s.a,0.,0.,1.);', 'struct S{float a;};S fn(S x){x.a+=.5;return x;}'), ''),
        ('st-out-param', vs, f('S s=S(0.);fn(s);gl_FragColor=vec4(s.a,0.,0.,1.);', 'struct S{float a;};void fn(out S x){x=S(.75);}'), ''),
        ('st-inout-param', vs, f('S s=S(.25);fn(s);gl_FragColor=vec4(s.a,0.,0.,1.);', 'struct S{float a;};void fn(inout S x){x.a+=.5;}'), ''),
        ('st-local-array', vs, f('S a[2];a[0]=S(.25);a[1]=S(.75);gl_FragColor=vec4(a[0].a,a[1].a,0.,1.);', 'struct S{float a;};'), ''),
        ('st-field-array', vs, f('S s;s.a[0]=.25;s.a[1]=.75;gl_FragColor=vec4(s.a[0],s.a[1],0.,1.);', 'struct S{float a[2];};'), ''),
        ('st-inline-decl', vs, f('gl_FragColor=vec4(s.a,0.,0.,1.);', 'struct S{float a;}s=S(.5);'), ''),
        ('arr-const-idx', vs, f('float a[3];a[0]=.25;a[1]=.5;a[2]=.75;gl_FragColor=vec4(a[0],a[1],a[2],1.);'), ''),
        ('arr-loop-rw', vs, f('float a[4];for(int i=0;i<4;i++)a[i]=float(i)*.25;float s=0.;for(int i=0;i<4;i++)s+=a[i];gl_FragColor=vec4(s/2.,0.,0.,1.);'), ''),
        ('arr-vec-loop', vs, f('vec2 a[2];a[0]=vec2(.25,.5);a[1]=vec2(.5,.25);vec2 s=vec2(0.);for(int i=0;i<2;i++)s+=a[i];gl_FragColor=vec4(s,0.,1.);'), ''),
        ('arr-param', vs, f('float a[2];a[0]=.25;a[1]=.5;gl_FragColor=vec4(sum(a),0.,0.,1.);', 'float sum(float x[2]){return x[0]+x[1];}'), ''),
        ('arr-float-loop-idx', vs, f('float a[4];for(float i=0.;i<4.;i+=1.)a[int(i)]=i*.25;gl_FragColor=vec4(a[1],a[3],0.,1.);'), ''),

        # 6. L-values, swizzles, matrix columns, ++/--
        ('lv-swizzle-assign', vs, f('vec4 v=vec4(0.,0.,0.,1.);v.rg=vec2(.25,.5);gl_FragColor=v;'), ''),
        ('lv-swizzle-compound-mul', vs, f('vec4 v=vec4(.5,.25,.5,1.);v.xy*=2.;gl_FragColor=v;'), ''),
        ('lv-swizzle-compound-vec', vs, f('vec4 v=vec4(.25,.25,.25,1.);v.xy+=vec2(.5,.25);gl_FragColor=v;'), ''),
        ('lv-swizzle-compound-sub', vs, f('vec4 v=vec4(.75,.5,.25,1.);v.xy-=.25;gl_FragColor=v;'), ''),
        ('lv-swizzle-compound-div', vs, f('vec4 v=vec4(.5,.5,.5,1.);v.xy/=2.;gl_FragColor=v;'), ''),
        ('lv-nested-swizzle', vs, f('vec4 v=vec4(.25,.25,.25,1.);v.xy.x=.75;gl_FragColor=v;'), ''),
        ('lv-mat-col-assign', vs, f('mat2 m=mat2(0.);m[0]=vec2(.25,.5);m[1]=vec2(.75,1.);gl_FragColor=vec4(m[0],m[1]);'), ''),
        ('lv-mat-col-swizzle', vs, f('mat2 m=mat2(0.);m[0].x=.5;m[0].y=.25;gl_FragColor=vec4(m[0],0.,1.);'), ''),
        ('lv-mat-elem', vs, f('mat2 m=mat2(0.);m[0][0]=.25;m[0][1]=.75;gl_FragColor=vec4(m[0],0.,1.);'), ''),
        ('lv-vec-index-read', vs, f('vec4 v=vec4(.25,.5,.75,1.);gl_FragColor=vec4(v[2],v[1],v[0],v[3]);'), ''),
        ('lv-vec-index-write', vs, f('vec4 v=vec4(0.,0.,0.,1.);v[0]=.25;v[1]=.5;v[2]=.75;gl_FragColor=v;'), ''),
        ('lv-chained-assign', vs, f('float a;float b;a=b=.5;gl_FragColor=vec4(a,b,0.,1.);'), ''),
        ('lv-preinc-val', vs, f('float a=0.;float b=++a;gl_FragColor=vec4(a*.5,b*.5,0.,1.);'), ''),
        ('lv-postinc-val', vs, f('float a=0.;float b=a++;gl_FragColor=vec4(a*.5,b*.5,0.,1.);'), ''),
        ('lv-predec-val', vs, f('float a=2.;float b=--a;gl_FragColor=vec4(a*.5,b*.5,0.,1.);'), ''),
        ('lv-postdec-val', vs, f('float a=2.;float b=a--;gl_FragColor=vec4(a*.5,b*.5,0.,1.);'), ''),
        ('lv-vec-inc', vs, f('vec2 v=vec2(0.,1.);v++;gl_FragColor=vec4(v*.5,0.,1.);'), ''),
        ('lv-swizzle-inc', vs, f('vec4 v=vec4(0.,0.,0.,1.);v.x++;++v.y;gl_FragColor=vec4(v.xy*.5,0.,1.);'), ''),

        # 7. Exact 32-bit int & ivec & bool/bvec semantics
        ('int-2pow24-plus1', vs, f('int a=u+1-u;gl_FragColor=vec4(float(a)*.5,0.,0.,1.);', 'uniform int u;'), 'i1:u=16777216'),
        ('int-65536-mul', vs, f('int b=u;int c=b*b;gl_FragColor=vec4(float(c),0.,0.,1.);', 'uniform int u;'), 'i1:u=65536'),
        ('int-div-trunc', vs, f('int a=u/2;int b=(-u)/2;gl_FragColor=vec4(float(a)*.25,float(-b)*.25,0.,1.);', 'uniform int u;'), 'i1:u=5'),
        ('int-inc-dec', vs, f('int a=1;int b=++a;int c=a--;gl_FragColor=vec4(float(a)*.25,float(b)*.25,float(c)*.25,1.);'), ''),
        ('int-cmp', vs, f('int a=u;gl_FragColor=vec4(a<10?1.:0.,a<=5?1.:0.,a>4?1.:0.,1.);', 'uniform int u;'), 'i1:u=5'),
        ('ivec-arith', vs, f('ivec2 a=ivec2(1,2);ivec2 b=ivec2(3,1);ivec2 c=a+b*2;gl_FragColor=vec4(vec2(c)*.125,0.,1.);'), ''),
        ('ivec-eq', vs, f('ivec2 a=ivec2(1,2);ivec2 b=ivec2(1,2);ivec2 c=ivec2(1,3);gl_FragColor=vec4(a==b?1.:0.,a!=c?1.:0.,0.,1.);'), ''),
        ('bool-xor', vs, f('gl_FragColor=vec4((true^^false)?1.:0.,(true^^true)?1.:0.,(false^^false)?1.:0.,1.);'), ''),
        ('bvec-any-all-not', vs, f('bvec2 a=bvec2(true,false);bvec2 b=not(a);gl_FragColor=vec4(any(a)?1.:0.,all(a)?1.:0.,b.y?1.:0.,1.);'), ''),
        ('rel-lessthan-vec', vs, f('bvec2 r=lessThan(vec2(.25,.75),vec2(.5,.5));gl_FragColor=vec4(r.x?1.:0.,r.y?1.:0.,0.,1.);'), ''),
        ('rel-lessthan-ivec', vs, f('bvec2 r=lessThan(ivec2(1,3),ivec2(2,2));gl_FragColor=vec4(r.x?1.:0.,r.y?1.:0.,0.,1.);'), ''),
        ('rel-equal-ivec', vs, f('bvec2 r=equal(ivec2(2,3),ivec2(2,4));gl_FragColor=vec4(r.x?1.:0.,r.y?1.:0.,0.,1.);'), ''),
        ('rel-greatereq', vs, f('bvec2 r=greaterThanEqual(vec2(.5,.25),vec2(.5,.5));gl_FragColor=vec4(r.x?1.:0.,r.y?1.:0.,0.,1.);'), ''),
        ('vec-eq-op', vs, f('vec2 a=vec2(.5,.25);vec2 b=vec2(.5,.25);gl_FragColor=vec4(a==b?1.:0.,a!=b?1.:0.,0.,1.);'), ''),

        # 8. Constructors, casts, matrices
        ('ctor-vec-from-int', vs, f('gl_FragColor=vec4(1,0,1,1);'), ''),
        ('ctor-vec-from-bool', vs, f('gl_FragColor=vec4(true,false,true,true);'), ''),
        ('ctor-vec-from-mat2', vs, f('mat2 m=mat2(.25,.5,.75,1.);gl_FragColor=vec4(m);'), ''),
        ('ctor-mat-from-mat', vs, f('mat2 m=mat2(mat4(.5));gl_FragColor=vec4(m[0],m[1]);'), ''),
        ('ctor-mat-upcast', vs, f('mat3 m=mat3(mat2(.5));gl_FragColor=vec4(m[0].x,m[1].y,m[2].z,1.);'), ''),
        ('ctor-cast-int-float', vs, f('int a=int(2.9);int b=int(-2.9);gl_FragColor=vec4(float(a)*.25,float(-b)*.25,0.,1.);'), ''),
        ('ctor-cast-bool', vs, f('bool a=bool(2);bool b=bool(0);bool c=bool(.5);gl_FragColor=vec4(a?1.:0.,b?1.:0.,c?1.:0.,1.);'), ''),
        ('mat-mul-vec2', vs, f('mat2 m=mat2(.5,0.,0.,.25);vec2 v=m*vec2(1.,2.);gl_FragColor=vec4(v,0.,1.);'), ''),
        ('vec2-mul-mat2', vs, f('mat2 m=mat2(.5,.25,0.,.5);vec2 v=vec2(1.,1.)*m;gl_FragColor=vec4(v,0.,1.);'), ''),
        ('mat2-mul-mat2', vs, f('mat2 a=mat2(.5,0.,0.,.5);mat2 b=mat2(.5,1.,0.,1.);mat2 c=a*b;gl_FragColor=vec4(c[0],c[1]);'), ''),
        ('mat-comp-mult', vs, f('mat2 c=matrixCompMult(mat2(.5,.5,.5,.5),mat2(.5,1.,.25,1.));gl_FragColor=vec4(c[0],c[1]);'), ''),
        ('mat-uniform', vs, f('vec2 v=m*vec2(1.,1.);gl_FragColor=vec4(v,0.,1.);', 'uniform mat2 m;'), 'm2:m=0.25,0.5,0.25,0.25'),

        # 9. Built-in math functions (exact / clean values)
        ('fn-abs', vs, f('gl_FragColor=vec4(abs(-.25),abs(.5),abs(vec2(-.75,1.)).x,1.);'), ''),
        ('fn-sign', vs, f('gl_FragColor=vec4(sign(2.)*.5,sign(0.),(sign(-2.)+1.)*.5,1.);'), ''),
        ('fn-floor-ceil', vs, f('gl_FragColor=vec4(floor(1.75)*.25,ceil(1.25)*.25,0.,1.);'), ''),
        ('fn-fract', vs, f('gl_FragColor=vec4(fract(1.25),fract(-0.25),0.,1.);'), ''),
        ('fn-mod', vs, f('gl_FragColor=vec4(mod(1.25,.5),mod(1.75,1.),0.,1.);'), ''),
        ('fn-min-max', vs, f('gl_FragColor=vec4(min(.25,.75),max(.25,.75),0.,1.);'), ''),
        ('fn-clamp', vs, f('gl_FragColor=vec4(clamp(-.5,.25,.75),clamp(1.5,.25,.75),clamp(.5,.25,.75),1.);'), ''),
        ('fn-mix', vs, f('gl_FragColor=vec4(mix(.25,.75,.5),mix(0.,1.,.25),0.,1.);'), ''),
        ('fn-step', vs, f('gl_FragColor=vec4(step(.5,.25),step(.5,.5),step(.5,.75),1.);'), ''),
        ('fn-smoothstep', vs, f('gl_FragColor=vec4(smoothstep(0.,1.,0.),smoothstep(0.,1.,.5),smoothstep(0.,1.,1.),1.);'), ''),
        ('fn-dot', vs, f('gl_FragColor=vec4(dot(vec2(.5,.5),vec2(.5,1.)),0.,0.,1.);'), ''),
        ('fn-length-dist', vs, f('gl_FragColor=vec4(length(vec2(.6,.8))*.5,distance(vec2(0.,0.),vec2(.3,.4)),0.,1.);'), ''),
        ('fn-normalize', vs, f('vec2 n=normalize(vec2(3.,4.));gl_FragColor=vec4(n,0.,1.);'), ''),
        ('fn-cross', vs, f('vec3 c=cross(vec3(1.,0.,0.),vec3(0.,1.,0.));gl_FragColor=vec4(c,1.);'), ''),
        ('fn-reflect', vs, f('vec2 r=reflect(vec2(1.,-1.),vec2(0.,1.));gl_FragColor=vec4(r*.5,0.,1.);'), ''),
        ('fn-faceforward', vs, f('vec2 r=faceforward(vec2(1.,0.),vec2(1.,0.),vec2(1.,0.));gl_FragColor=vec4((r+1.)*.5,0.,1.);'), ''),
        ('fn-sqrt-invsqrt', vs, f('gl_FragColor=vec4(sqrt(.25),inversesqrt(4.),0.,1.);'), ''),
        ('fn-exp2-log2', vs, f('gl_FragColor=vec4(exp2(-1.),log2(2.)*.5,0.,1.);'), ''),
        ('fn-pow', vs, f('gl_FragColor=vec4(pow(.5,2.),pow(4.,.5)*.25,0.,1.);'), ''),
        ('fn-sin-cos-zero', vs, f('gl_FragColor=vec4(sin(0.),cos(0.)*.5,tan(0.),1.);'), ''),
        ('fn-radians-degrees', vs, f('gl_FragColor=vec4(degrees(radians(90.))/180.,0.,0.,1.);'), ''),

        # 10. Textures (2D, Proj, Cube unbound, VS Lod)
        ('tex-2d', vs, f('gl_FragColor=texture2D(image,vec2(.5));', 'uniform sampler2D image;'), ''),
        ('tex-2d-proj3', vs, f('gl_FragColor=texture2DProj(image,vec3(1.,1.,2.));', 'uniform sampler2D image;'), ''),
        ('tex-2d-proj4', vs, f('gl_FragColor=texture2DProj(image,vec4(1.,1.,0.,2.));', 'uniform sampler2D image;'), ''),
        ('tex-cube-unbound', vs, f('gl_FragColor=textureCube(c,vec3(1.,0.,0.));', 'uniform samplerCube c;'), ''),
        ('tex-vs-2dlod',
         'attribute vec2 position;attribute vec2 texcoord;uniform sampler2D image;varying highp vec4 col;void main(){col=texture2DLod(image,texcoord,0.);gl_Position=vec4(position,0.,1.);}',
         f('gl_FragColor=col;', 'varying highp vec4 col;'), ''),
        ('tex-vs-2dprojlod',
         'attribute vec2 position;attribute vec2 texcoord;uniform sampler2D image;varying highp vec4 col;void main(){col=texture2DProjLod(image,vec3(texcoord,1.),0.);gl_Position=vec4(position,0.,1.);}',
         f('gl_FragColor=col;', 'varying highp vec4 col;'), ''),
        ('tex-vs-cubelod-unbound',
         'attribute vec2 position;attribute vec2 texcoord;uniform samplerCube c;varying highp vec4 col;void main(){col=textureCubeLod(c,vec3(1.,0.,0.),0.);gl_Position=vec4(position,0.,1.);}',
         f('gl_FragColor=col;', 'varying highp vec4 col;'), ''),

        # 11. Functions, overloads, scoping, uniforms, const folding
        ('fn-overload-types', vs, f('gl_FragColor=vec4(g(1.),g(1),0.,1.);', 'float g(float x){return x*.25;}float g(int x){return float(x)*.75;}'), ''),
        ('fn-overload-builtin', vs, f('gl_FragColor=vec4(abs(vec2(.25),vec2(.5)),abs(-.25),0.,1.);', 'float abs(vec2 a,vec2 b){return a.x+b.x;}'), ''),
        ('fn-const-in-param', vs, f('gl_FragColor=vec4(g(.5),0.,0.,1.);', 'float g(const in float x){return x*.5;}'), ''),
        ('fn-out-swizzle-arg', vs, f('vec4 v=vec4(0.,0.,0.,1.);g(v.xy);gl_FragColor=v;', 'void g(out vec2 p){p=vec2(.25,.75);}'), ''),
        ('fn-inout-swizzle-arg', vs, f('vec4 v=vec4(.25,.25,0.,1.);g(v.xy);gl_FragColor=v;', 'void g(inout vec2 p){p+=vec2(.5,.25);}'), ''),
        ('fn-out-mat-col', vs, f('mat2 m=mat2(0.);g(m[0]);gl_FragColor=vec4(m[0],0.,1.);', 'void g(out vec2 c){c=vec2(.5,.75);}'), ''),
        ('fn-chain-after-main', vs, 'precision highp float;float a(float x);float b(float x);void main(){gl_FragColor=vec4(a(.25),0.,0.,1.);}float a(float x){return b(x)+.25;}float b(float x){return x*2.;}', ''),
        ('scope-block-shadow', vs, f('float x=.25;{float x=.75;gl_FragColor.r=x;}gl_FragColor.g=x;gl_FragColor.ba=vec2(0.,1.);'), ''),
        ('scope-global-shadow', vs, f('float x=.75;gl_FragColor=vec4(x,get(),0.,1.);', 'float x=.25;float get(){return x;}'), ''),
        ('scope-loop-nested-shadow', vs, f('float s=0.;for(int i=0;i<2;i++){{int i=10;s+=float(i)*.025;}s+=float(i)*.25;}gl_FragColor=vec4(s,0.,0.,1.);'), ''),
        ('uni-f1', vs, f('gl_FragColor=vec4(u,0.,0.,1.);', 'uniform float u;'), 'f1:u=0.5'),
        ('uni-f2', vs, f('gl_FragColor=vec4(u,0.,1.);', 'uniform vec2 u;'), 'f2:u=0.25,0.75'),
        ('uni-f3', vs, f('gl_FragColor=vec4(u,1.);', 'uniform vec3 u;'), 'f3:u=0.25,0.5,0.75'),
        ('uni-f4', vs, f('gl_FragColor=u;', 'uniform vec4 u;'), 'f4:u=0.25,0.5,0.75,1.0'),
        ('uni-i2', vs, f('gl_FragColor=vec4(vec2(u)*.25,0.,1.);', 'uniform ivec2 u;'), 'i2:u=1,3'),
        ('uni-multi', vs, f('gl_FragColor=vec4(a,b,0.,1.);', 'uniform float a;uniform float b;'), 'f1:a=0.25;f1:b=0.75'),
        ('const-fold-swizzle', vs, f('const vec2 v=vec2(.25,.75);gl_FragColor=vec4(v.yx,0.,1.);'), ''),
        ('const-fold-ternary', vs, f('const float x=true?.5:.25;gl_FragColor=vec4(x,0.,0.,1.);'), ''),
        ('const-fold-builtin', vs, f('const float x=abs(-.5)+floor(1.5)*.25;gl_FragColor=vec4(x,0.,0.,1.);'), ''),
        ('multi-decl', vs, f('float a=.25,b=.5,c=.75;gl_FragColor=vec4(a,b,c,1.);'), ''),
        ('local-precision', vs, 'void main(){precision highp float;float x=.5;gl_FragColor=vec4(x,0.,0.,1.);}', ''),
        ('vs-computed-varying',
         'attribute vec2 position;attribute vec2 texcoord;varying highp vec4 col;void main(){col=vec4(texcoord*.5+.25,0.,1.);gl_Position=vec4(position,0.,1.);}',
         f('gl_FragColor=col;', 'varying highp vec4 col;'), ''),
        ('vs-struct-helper',
         'attribute vec2 position;attribute vec2 texcoord;struct S{float a;};varying highp float v;S make(float x){return S(x*.5);}void main(){v=make(texcoord.x).a;gl_Position=vec4(position,0.,1.);}',
         f('gl_FragColor=vec4(v,0.,0.,1.);', 'varying highp float v;'), ''),
        ('vs-loop-varying',
         'attribute vec2 position;attribute vec2 texcoord;varying highp float v;void main(){float s=0.;for(int i=0;i<3;i++)s+=.25;v=s;gl_Position=vec4(position,0.,1.);}',
         f('gl_FragColor=vec4(v,0.,0.,1.);', 'varying highp float v;'), ''),
        ('fs-discard-checker', vs, f('int x=int(gl_FragCoord.x);int y=int(gl_FragCoord.y);if(((x+y)-(x+y)/2*2)==0)discard;gl_FragColor=vec4(.5,.25,1.,1.);'), ''),
        ('fs-out-arg-no-double-eval', vs, f('float a[2];a[0]=.25;a[1]=.75;int k=0;bump(a[0]);gl_FragColor=vec4(a[0],a[1],0.,1.);', 'void bump(inout float x){x+=.25;}'), ''),
        ('fs-invalid-status', vs, f('float x=1;gl_FragColor=vec4(x);'), ''),
        ('vs-invalid-status', 'void main(){float x=1;gl_Position=vec4(x);}', f('gl_FragColor=vec4(1.);'), ''),
        ('link-invalid-status',
         'attribute vec2 position;attribute vec2 texcoord;varying vec2 v;void main(){v=texcoord;gl_Position=vec4(position,0.,1.);}',
         f('gl_FragColor=vec4(v,1.);', 'varying vec3 v;'), ''),
        # Round 3 (r10) seen value cases — every case fails on b33f3e82
        ('r10-attr-custom-vec2',
         'attribute vec2 a_pos;void main(){gl_Position=vec4(a_pos,0.,1.);}',
         f('gl_FragColor=vec4(.25,.5,.75,1.);'), ''),
        ('r10-attr-custom-vec4',
         'attribute vec4 a_pos;void main(){gl_Position=a_pos;}',
         f('gl_FragColor=vec4(.5,.25,.75,1.);'), ''),
        ('r10-attr-two-custom',
         'attribute vec2 a_pos;attribute vec2 a_uv;varying highp vec2 v;void main(){v=a_uv;gl_Position=vec4(a_pos,0.,1.);}',
         f('gl_FragColor=vec4(v,0.,1.);', 'varying highp vec2 v;'), ''),
        ('r10-attr-pos-texcoord',
         'attribute vec2 a_pos;attribute vec2 texcoord;varying highp vec2 v;void main(){v=texcoord;gl_Position=vec4(a_pos,0.,1.);}',
         f('gl_FragColor=vec4(v,0.,1.);', 'varying highp vec2 v;'), ''),
        ('r10-attr-unused-before',
         'attribute vec2 unused_a;attribute vec2 a_pos;void main(){gl_Position=vec4(a_pos,0.,1.);}',
         f('gl_FragColor=vec4(1.,0.,.5,1.);'), ''),
        ('r10-attr-unused-after',
         'attribute vec2 a_pos;attribute vec2 unused_b;void main(){gl_Position=vec4(a_pos,0.,1.);}',
         f('gl_FragColor=vec4(0.,1.,.5,1.);'), ''),
        ('r10-arg-order-inout-side1', vs,
         f('float a=.25;float r=fn(a,a+=.5);gl_FragColor=vec4(a,r,0.,1.);', 'float fn(inout float x,float y){x+=.25;return y;}'), ''),
        ('r10-arg-order-inout-global', vs,
         f('float r=fn(g,bump());gl_FragColor=vec4(g,r,0.,1.);', 'float g=.25;float bump(){g+=.5;return g;}float fn(inout float x,float y){x+=.25;return y;}'), ''),
        ('r10-val-paren-comma', vs,
         f('float a=.25;float b=(a+=.5,a*.5);gl_FragColor=vec4(a,b,0.,1.);'), ''),
        ('r10-val-ternary-assign-t', vs,
         f('float a=.25,b=.5;(true?a:b)=.75;gl_FragColor=vec4(a,b,0.,1.);'), ''),
        ('r10-val-ternary-assign-f', vs,
         f('float a=.25,b=.5;(false?a:b)=.75;gl_FragColor=vec4(a,b,0.,1.);'), ''),
        # Round 4 (r11) seen value cases — every case fails on 20b803ce
        ('r11-arg-plain-assign', vs,
         f('float a=.25;float r=fn(a,a=.5);gl_FragColor=vec4(r,a,0.,1.);', 'float fn(float x,float y){return x-y+.5;}'), ''),
        ('r11-arg-swiz-assign', vs,
         f('vec2 v=vec2(.25,0.);float r=fn(v.x,v.x=.5);gl_FragColor=vec4(r,v.x,0.,1.);', 'float fn(float x,float y){return x-y+.5;}'), ''),
        ('r11-arg-vec-assign', vs,
         f('vec2 v=vec2(.25,0.);float r=fn(v,v=vec2(.5,0.));gl_FragColor=vec4(r,v.x,0.,1.);', 'float fn(vec2 x,vec2 y){return x.x-y.x+.5;}'), ''),
        ('r11-arg-field-assign', vs,
         f('S s=S(.25);float r=fn(s.a,s.a=.5);gl_FragColor=vec4(r,s.a,0.,1.);', 'struct S{float a;};float fn(float x,float y){return x-y+.5;}'), ''),
        ('r11-arg-arr-assign', vs,
         f('float a[2];a[0]=.25;a[1]=0.;float r=fn(a[0],a[0]=.5);gl_FragColor=vec4(r,a[0],0.,1.);', 'float fn(float x,float y){return x-y+.5;}'), ''),
        ('r11-arg-global-fn', vs,
         f('float r=fn(a,g());gl_FragColor=vec4(r,a,0.,1.);', 'float a=.25;float g(){a=.5;return a;}float fn(float x,float y){return x-y+.5;}'), ''),
        ('r11-arg-inout-nested', vs,
         f('float a=.25;float r=fn(a,b(a));gl_FragColor=vec4(r,a,0.,1.);', 'float b(inout float z){z=.5;return z;}float fn(float x,float y){return x-y+.5;}'), ''),
        ('r11-arg-3arg-assign', vs,
         f('float a=0.;float r=fn(a,a=.5,a=1.);gl_FragColor=vec4(r,a,0.,1.);', 'float fn(float x,float y,float z){return x*.25+y*.5+z*.25;}'), ''),
        ('r11-arg-postinc-var', vs,
         f('float a=.25;vec2 r=fn(a,a++);gl_FragColor=vec4(r*.5,a*.25,1.);', 'vec2 fn(float x,float y){return vec2(x,y);}'), ''),
        ('r11-arg-preinc-var', vs,
         f('float a=.25;vec2 r=fn(a,++a);gl_FragColor=vec4(r*.5,a*.25,1.);', 'vec2 fn(float x,float y){return vec2(x,y);}'), ''),
        # Round 6 (r13) seen value cases — every case fails on a3910828
        ('r13-uni-arr-idx', vs,
         f('gl_FragColor=vec4(w[0],w[2],0.,1.);', 'uniform float w[4];'), 'f1:w=0.25;f1:w[2]=0.75'),
        ('r13-uni-struct-field', vs,
         f('gl_FragColor=vec4(m.albedo,m.k);', 'struct M{vec3 albedo;float k;};uniform M m;'), 'f3:m.albedo=0.25,0.5,0.75;f1:m.k=1.0'),
        ('r13-uni-arr-struct', vs,
         f('gl_FragColor=vec4(pal[1].c,1.);', 'struct E{vec3 c;};uniform E pal[2];'), 'f3:pal[1].c=0.75,0.25,0.5'),
        ('r13-uni-int-arr', vs,
         f('gl_FragColor=vec4(float(k)*.25,float(arr[2])*.25,0.,1.);', 'uniform int k;uniform int arr[3];'), 'i1:k=2;i1:arr[2]=3'),
        ('r13-const-struct-basic', vs,
         f('gl_FragColor=vec4(s.a,s.b,sum,1.);', 'struct S{float a;float b;};const S s=S(.25,.5);const float sum=s.a+s.b;'), ''),
        ('r13-const-struct-ternary-mem', vs,
         f('gl_FragColor=vec4(s.a,s.b,x,1.);', 'struct S{float a;float b;};const S s=S(.25,.75);const float x=(s.a<s.b?s.b:s.a);'), ''),
        ('r13-const-struct-nested', vs,
         f('gl_FragColor=vec4(o.i.a,o.c,x,1.);', 'struct I{float a;float b;};struct O{I i;float c;};const O o=O(I(.25,.5),.75);const float x=o.i.a+o.i.b;'), ''),
        # Round 7 (r7) seen value cases
        ('r7-hash-fragcoord', vs,
         f('vec2 p=gl_FragCoord.xy/16.;float h1=fract(sin(dot(p,vec2(12.9898,78.233)))*43758.5453);float h2=fract(sin(p.x*1000.+p.y*123.456)*43758.5453);float h3=fract(sin(dot(p*1000.,vec2(12.9898,78.233)))*43758.5453);gl_FragColor=vec4(h1,h2,h3,1.);'), ''),
        ('r7-math-unary', vs,
         f('vec2 p=gl_FragCoord.xy/16.+.125;gl_FragColor=vec4(fract(sin(p.x*1000.)*43758.5453),fract(cos(p.y*1000.)*43758.5453),fract(pow(p.x,2.3)*100.),fract(exp(p.y)*100.));'), ''),
        ('r7-math-atan', vs,
         f('float y=gl_FragCoord.y/8.-.9;float x=gl_FragCoord.x/8.-.9;float a=atan(y,x);gl_FragColor=vec4(a*.5+.5,fract(asin(y*.9)*100.),fract(acos(x*.9)*100.),1.);'), ''),
        ('r7-math-large-args', vs,
         f('gl_FragColor=vec4(fract(sin(u)*100.),fract(cos(v)*100.),fract(exp2(u*.01)*100.),fract(log2(abs(v))*100.));', 'uniform float u;uniform float v;'), 'f1:u=-1234.5;f1:v=5678.25'),
        ('r7-matdiv', vs,
         f('mat2 m=mat2(1.,2.,3.,4.);mat2 r=m/s;gl_FragColor=vec4(r[0],r[1]);', 'uniform float s;'), 'f1:s=7.'),
        ('r7-nested-lval', vs,
         f('vec2 a[2];a[0]=vec2(0.);a[1]=vec2(.25,.25);for(int i=0;i<2;i++)a[i][1]=.5;mat3 m=mat3(0.);for(int i=0;i<3;i++)m[i][1]=.25;S s[2];for(int i=0;i<2;i++)s[i].v[1]=.75;vec3 b[2];for(int i=0;i<2;i++)f(b[i][2]);gl_FragColor=vec4(a[1].x+a[1].y,m[1][1],s[1].v[1],b[1][2]);', 'struct S{vec2 v;};void f(inout float x){x=.5;}'), ''),
        # Round 8 (r8) seen value cases
        ('r8-V15-nested-64-cube', vs,
         f('float s=0.;for(int i=0;i<64;i++)for(int j=0;j<64;j++)for(int k=0;k<64;k++)s+=1.;gl_FragColor=vec4(s/262144.,0.,0.,1.);'), ''),
        ('r8-mat2-attribute',
         'attribute mat2 position;varying highp vec4 v;void main(){v=vec4(position[0]*.5+.5,position[1]);gl_Position=vec4(position[0],0.,1.);}',
         f('gl_FragColor=v;', 'varying highp vec4 v;'), ''),
        ('r8-mat3-attribute',
         'attribute mat3 position;varying highp vec4 v;void main(){v=vec4(position[0].x*.5+.5,position[1].x,position[2].x*.5+.5,position[1].y);gl_Position=vec4(position[0].xy,0.,1.);}',
         f('gl_FragColor=v;', 'varying highp vec4 v;'), ''),
        ('r8-mat4-attribute',
         'attribute mat4 position;varying highp vec4 v;void main(){v=vec4(position[0].x*.5+.5,position[1].x,position[2].x*.5+.5,position[3].w);gl_Position=vec4(position[0].xy,0.,1.);}',
         f('gl_FragColor=v;', 'varying highp vec4 v;'), ''),
        ('r8-uniform-i1-decimal', vs,
         f('gl_FragColor=vec4(float(u)*.25,0.,0.,1.);', 'uniform int u;'), 'i1:u=3.9'),
        ('r8-uniform-i1-nan', vs,
         f('gl_FragColor=vec4(float(u)*.25,0.,0.,1.);', 'uniform int u;'), 'i1:u=NaN'),
        ('r8-uniform-f1-bool-nan', vs,
         f('gl_FragColor=vec4(u?1.:0.,0.,0.,1.);', 'uniform bool u;'), 'f1:u=NaN'),
        ('r8-loop-257', vs,
         f('int s=0;for(int i=0;i<257;i++){s+=1;}gl_FragColor=vec4(float(s)/1024.,0.,0.,1.);'), ''),
        ('r8-loop-decrement', vs,
         f('int s=0;for(int i=3;i>0;i--){s+=1;}gl_FragColor=vec4(float(s)/4.,0.,0.,1.);'), ''),
        ('r9-loop-float-neq', vs,
         f('float s=0.;for(float i=0.;i!=2.;i+=1.){s+=1.;}gl_FragColor=vec4(s/4.,0.,0.,1.);'), ''),
        ('r9-loop-int-neq-4097', vs,
         f('int s=0;for(int i=0;i!=4097;i++){s+=1;}gl_FragColor=vec4(float(s)/8192.,0.,0.,1.);'), ''),
        ('r9-loop-float-frac-019', vs,
         f('float s=0.;for(float i=0.;i<3.;i+=.019){s+=1.;}gl_FragColor=vec4(s/256.,0.,0.,1.);'), ''),
        ('r9-uniform-i1-hex-huge', vs,
         f('gl_FragColor=vec4(float(u)/64.,0.,0.,1.);', 'uniform int u;'), 'i1:u=0x200000000000011'),
        ('r9-uniform-i1-dec-huge', vs,
         f('gl_FragColor=vec4(float(u)/64.,0.,0.,1.);', 'uniform int u;'), 'i1:u=144115188075855889'),
        ('r9-uniform-i1-hex-32', vs,
         f('gl_FragColor=vec4(float(u)/64.,0.,0.,1.);', 'uniform int u;'), 'i1:u=0x20'),
        ('r9-uniform-i1-octal-32', vs,
         f('gl_FragColor=vec4(float(u)/64.,0.,0.,1.);', 'uniform int u;'), 'i1:u=0o40'),
        ('r9-uniform-i1-exponent-32', vs,
         f('gl_FragColor=vec4(float(u)/64.,0.,0.,1.);', 'uniform int u;'), 'i1:u=3.2e1'),
        ('r9-uniform-i1-leading-zero-32', vs,
         f('gl_FragColor=vec4(float(u)/64.,0.,0.,1.);', 'uniform int u;'), 'i1:u=032'),
    ]
    for name, v, frag, uni in cases:
        yield name, value_request(v, frag, uni)
