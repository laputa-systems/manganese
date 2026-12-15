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
        ]
    for name, vs, fs in pairs:
        yield name, shader_request(vs, fs)
