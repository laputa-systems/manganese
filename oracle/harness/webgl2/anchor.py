import math
from pathlib import Path
import struct
import sys

import corpus
import seam

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from fuzzdriver import Peer


def q15(value: float) -> int:
    return int(math.floor(min(max(value, 0.0), 1.0) * 15.0 + 0.5)) * 17


def floats(values):
    return struct.pack(f'<{len(values)}f', *values)


def request(read, clear, topology, instances, vertex_count, index_type, indices,
            layouts, buffer, uniform_spec, vs, fs):
    data = bytearray([1, *read, *clear, instances, topology, vertex_count,
                      len(indices), index_type, len(layouts)])
    for layout in layouts:
        data.extend(layout)
    data.extend(struct.pack('<H', len(buffer)))
    data.extend(buffer)
    for item in (uniform_spec, vs, fs):
        encoded = item.encode('ascii')
        data.extend(struct.pack('<H', len(encoded)))
        data.extend(encoded)
    if indices:
        if index_type == 0:
            data.extend(bytes(indices))
        else:
            for index in indices:
                data.extend(struct.pack('<H', index))
    assert len(data) <= 4096
    return bytes(data)


def attr(location, size, stride, offset, divisor):
    return bytes([location, size, stride, offset, divisor])


def check(peers, name, payload, expected):
    for peer in peers:
        actual = peer.ask(payload)
        if actual != expected:
            index = next((i for i, (a, b) in enumerate(zip(actual, expected)) if a != b), None)
            window = slice(max(0, (index or 0) - 3), (index or 0) + 5)
            raise ValueError(f'{peer.role} differs on {name} at byte {index}: {actual[window]!r} != {expected[window]!r}')


class _peers:
    def __enter__(self):
        self.items = []
        for role, path in [('browser', corpus.SCRATCH / 'oracle'), ('rust', corpus.CANDIDATE)]:
            peer = Peer(role, path, 30, 1025)
            self.items.append(peer)
        for peer in self.items:
            peer.handshake()
        return self.items

    def __exit__(self, exc_type, exc, tb):
        for peer in self.items:
            if exc_type is None:
                peer.finish()
            peer.stop()
        return False


def check_parser_limits() -> None:
    source = '#version 300 es\nprecision highp float;\nout vec4 colorOut;\nvoid main(){colorOut=vec4(%s1.0%s,0.0,0.0,1.0);}'
    seam.parse_source(source % ('(' * 2048, ')' * 2048))
    try:
        seam.parse_source(source % ('(' * 2049, ')' * 2049))
    except seam.Unknown:
        pass
    else:
        raise ValueError('guard accepted parenthesis depth 2049')
    vs = '''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
%s'''
    fs = '''#version 300 es
precision highp float;
out vec4 colorOut;
%s'''
    main = '\nvoid main(){gl_Position=vec4(a_pos,0.0,1.0);}'
    frag_main = '\nvoid main(){colorOut=vec4(1.0,0.0,0.0,1.0);}'
    buffer = bytes(24)
    for shader_vs, shader_fs in [
        (vs % '', fs % frag_main),
        (vs % main, fs % 'float f(float x){return f(x);}'),
        (vs % main, fs % 'float f(float x){return g(x);} float g(float x){return f(x);}'),
    ]:
        request = corpus.make_request([0, 0, 16, 16], [17, 34, 51, 68], 4, 1, 3, 0, [],
                                      [(0, 2, 8, 0, 0)], buffer, '', shader_vs, shader_fs)
        if not seam.declared_refusal(request):
            raise ValueError('guard accepted missing main or recursive call')


def run() -> None:
    check_parser_limits()
    with _peers() as peers:
        readbacks = 0
        pixels = 0

        clear = [17, 34, 51, 68]
        vs1 = '''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
out float v_id;
void main() {
  v_id = float(gl_InstanceID);
  gl_Position = vec4(a_pos.x * 0.25 + (float(gl_InstanceID) * 0.5 - 0.75), a_pos.y * 0.5, 0.0, 1.0);
}'''
        fs1 = '''#version 300 es
precision highp float;
in float v_id;
uniform vec4 u_tint;
out vec4 colorOut;
float q15(float x) { return floor(clamp(x, 0.0, 1.0) * 15.0 + 0.5) / 15.0; }
void main() { colorOut = vec4(q15(v_id * 0.25), q15(u_tint.g), q15(0.5), 1.0); }'''
        quad = [-1., -1., 1., -1., -1., 1., 1., -1., 1., 1., -1., 1.]
        buffer = floats(quad)
        payload = request([0, 0, 16, 16], clear, 4, 4, 6, 0, [], [attr(0, 2, 8, 0, 0)],
                          buffer, 'f4:u_tint=0.0,0.25,0.0,1.0', vs1, fs1)
        expected = bytearray([1])
        for y in range(16):
            for x in range(16):
                if 4 <= y < 12:
                    tile = x // 4
                    expected.extend([q15(tile * 0.25), q15(0.25), q15(0.5), 255])
                else:
                    expected.extend(clear)
        check(peers, 'arrays-instance-id', payload, bytes(expected))
        readbacks += 1
        pixels += 256

        clear2 = [9, 8, 7, 6]
        vs2 = '''#version 300 es
precision highp float;
layout(location = 3) in vec2 a_pos;
layout(location = 1) in vec4 a_color;
out vec4 v_color;
void main() {
  v_color = vec4(a_color.r, a_color.g + float(gl_InstanceID) * 0.25, a_color.b, 1.0);
  gl_Position = vec4(a_pos.x * 0.25 + (float(gl_InstanceID) * 0.5 - 0.25), a_pos.y * 0.5, 0.0, 1.0);
}'''
        fs2 = '''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 result;
float q15(float x) { return floor(clamp(x, 0.0, 1.0) * 15.0 + 0.5) / 15.0; }
void main() { result = vec4(q15(v_color.r), q15(v_color.g), q15(v_color.b), 1.0); }'''
        rows = []
        indexed_quad = [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]]
        for position in indexed_quad:
            row = bytearray(b'\xaa\xbb\xcc\xdd' + floats(position) + floats([1., 0., 0., 1.]))
            assert len(row) == 28
            rows.append(bytes(row))
        buffer2 = b''.join(rows)
        indices2 = [0, 1, 2, 0, 2, 3]
        payload2 = request([0, 0, 16, 16], clear2, 4, 2, 4, 1, indices2,
                           [attr(3, 2, 28, 4, 0), attr(1, 4, 28, 12, 0)],
                           buffer2, '', vs2, fs2)
        expected2 = bytearray([1])
        for y in range(16):
            for x in range(16):
                if 4 <= y < 12 and 4 <= x < 12:
                    tile = 0 if x < 8 else 1
                    expected2.extend([q15(1.0), q15(tile * 0.25), q15(0.0), 255])
                else:
                    expected2.extend(clear2)
        check(peers, 'elements-short-stride-offset', payload2, bytes(expected2))
        readbacks += 1
        pixels += 256

        clear3 = [5, 6, 7, 8]
        vs3 = '''#version 300 es
precision highp float;
layout(location = 2) in vec2 a_pos;
out float v_id;
void main() {
  v_id = float(gl_InstanceID);
  gl_Position = vec4(a_pos.x * 0.25 + (float(gl_InstanceID) * 0.5 - 0.25), a_pos.y * 0.5, 0.0, 1.0);
}'''
        fs3 = '''#version 300 es
precision highp float;
in float v_id;
out vec4 f_color;
float q15(float x) { return floor(clamp(x, 0.0, 1.0) * 15.0 + 0.5) / 15.0; }
void main() { f_color = vec4(q15(v_id * 0.5), 0.0, q15(0.5), 1.0); }'''
        indices3 = [0, 1, 2, 0, 2, 3]
        buffer3 = b''.join(floats(position) for position in indexed_quad)
        payload3 = request([2, 3, 10, 8], clear3, 4, 2, 4, 0, indices3,
                           [attr(2, 2, 8, 0, 0)], buffer3, '', vs3, fs3)
        expected3 = bytearray([1])
        for y in range(3, 11):
            for x in range(2, 12):
                if 4 <= y < 12 and 4 <= x < 12:
                    tile = 0 if x < 8 else 1
                    expected3.extend([q15(tile * 0.5), 0, q15(0.5), 255])
                else:
                    expected3.extend(clear3)
        check(peers, 'elements-byte-partial', payload3, bytes(expected3))
        readbacks += 1
        pixels += 10 * 8

        clear4 = [1, 2, 3, 4]
        vs4 = '''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
layout(location = 2) in vec4 a_tint;
out vec4 v_color;
void main() {
  v_color = a_tint;
  gl_Position = vec4(a_pos.x * 0.25 + (float(gl_InstanceID) * 0.5 - 0.75), a_pos.y * 0.5, 0.0, 1.0);
}'''
        fs4 = '''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 colorOut;
float q15(float x) { return floor(clamp(x, 0.0, 1.0) * 15.0 + 0.5) / 15.0; }
void main() { colorOut = vec4(q15(v_color.r), q15(v_color.g), q15(v_color.b), 1.0); }'''
        tints = [[0.25, 0., 0., 1.], [0., 0.25, 0., 1.], [0., 0., 0.25, 1.], [0.25, 0.25, 0.25, 1.]]
        buffer4 = bytearray(floats(quad))
        offset4 = len(buffer4)
        for tint in tints:
            buffer4.extend(floats(tint))
        payload4 = request([0, 0, 16, 16], clear4, 4, 4, 6, 0, [],
                           [attr(0, 2, 8, 0, 0), attr(2, 4, 16, offset4, 1)],
                           bytes(buffer4), '', vs4, fs4)
        expected4 = bytearray([1])
        for y in range(16):
            for x in range(16):
                if 4 <= y < 12:
                    tile = x // 4
                    tint = tints[tile]
                    expected4.extend([q15(tint[0]), q15(tint[1]), q15(tint[2]), 255])
                else:
                    expected4.extend(clear4)
        check(peers, 'divisor-one-tint', payload4, bytes(expected4))
        readbacks += 1
        pixels += 256

        clear5 = [7, 5, 3, 1]
        vs5 = '''#version 300 es
precision highp float;
layout(location = 4) in vec2 a_pos;
out float v_id;
void main() {
  v_id = float(gl_InstanceID);
  gl_Position = vec4(a_pos.x * 0.25, a_pos.y * 0.25, 0.0, 1.0);
}'''
        fs5 = '''#version 300 es
precision highp float;
in float v_id;
out vec4 colorOut;
float q15(float x) { return floor(clamp(x, 0.0, 1.0) * 15.0 + 0.5) / 15.0; }
void main() { colorOut = vec4(q15(v_id * 0.25), 0.0, 0.0, 1.0); }'''
        strip = [-1., -1., 1., -1., -1., 1., 1., 1.]
        payload5 = request([0, 0, 16, 16], clear5, 5, 2, 4, 0, [],
                           [attr(4, 2, 8, 0, 0)], floats(strip), '', vs5, fs5)
        expected5 = bytearray([1])
        for y in range(16):
            for x in range(16):
                if 6 <= x < 10 and 6 <= y < 10:
                    expected5.extend([q15(0.25), 0, 0, 255])
                else:
                    expected5.extend(clear5)
        check(peers, 'strip-overlap-order', payload5, bytes(expected5))
        readbacks += 1
        pixels += 256


        clear6 = [3, 5, 7, 9]
        vs6 = """#version 300 es
precision highp float;
layout(location = 0) in vec2 a_0;
layout(location = 1) in vec2 a_1;
layout(location = 2) in vec2 a_2;
layout(location = 3) in vec2 a_3;
layout(location = 4) in vec2 a_4;
layout(location = 5) in vec2 a_5;
layout(location = 6) in vec2 a_6;
layout(location = 7) in vec2 a_7;
out vec4 v_color;
void main() {
  vec2 s = a_1 + a_2 + a_3 + a_4 + a_5 + a_6 + a_7;
  v_color = vec4(s.x * 0.125 + float(gl_InstanceID) * 0.0625, s.y * 0.125, 0.5, 1.0);
  gl_Position = vec4(a_0, 0.0, 1.0);
}"""
        fs6 = """#version 300 es
precision highp float;
in vec4 v_color;
out vec4 colorOut;
float q15(float x) { return floor(clamp(x, 0.0, 1.0) * 15.0 + 0.5) / 15.0; }
void main() { colorOut = vec4(q15(v_color.r), q15(v_color.g), q15(v_color.b), 1.0); }"""
        positions6 = [(-1.,-1.), (1.,-1.), (-1.,1.), (1.,-1.), (1.,1.), (-1.,1.)]
        constants6 = [(0.25,0.125), (0.5,0.25), (0.125,0.5), (0.25,0.25),
                      (0.375,0.125), (0.125,0.375), (0.25,0.5)]
        buffer6 = bytearray()
        for px, py in positions6:
            row = [px, py]
            for cx, cy in constants6:
                row.extend([cx, cy])
            buffer6.extend(floats(row))
        layouts6 = [attr(i, 2, 64, i * 8, 0) for i in range(8)]
        payload6 = request([0,0,16,16], clear6, 4, 5, 6, 0, [], layouts6, bytes(buffer6), '', vs6, fs6)
        sx = sum(c[0] for c in constants6)
        sy = sum(c[1] for c in constants6)
        expected6 = bytearray([1])
        for _ in range(256):
            expected6.extend([q15(sx * 0.125 + 4 * 0.0625), q15(sy * 0.125), q15(0.5), 255])
        check(peers, 'eight-attributes-five-instances', payload6, bytes(expected6))
        readbacks += 1
        pixels += 256

        clear7 = [11, 13, 15, 17]
        vs7 = """#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
layout(location = 1) in vec4 a_color;
layout(location = 2) in vec4 a_tint2;
layout(location = 4) in vec4 a_tint3;
layout(location = 5) in vec4 a_missing;
uniform mat2 u_mat;
uniform ivec2 u_i2;
uniform ivec3 u_i3;
uniform ivec4 u_i4;
out vec4 v_color;
void main() {
  vec2 mp = u_mat * vec2(0.5, 0.25);
  int k = u_i2.x + u_i3.y + u_i4.w;
  float red = a_color.r * 0.5 + a_tint2.g * 0.25 + a_tint3.g * 0.125 + a_missing.a * 0.25 + mp.x * 0.125;
  float green = a_color.g * 0.5 + a_tint2.b * 0.25 + a_tint3.b * 0.125 + a_color.a * 0.25 + mp.y * 0.125;
  float blue = float(k) * 0.0625 + float(gl_InstanceID) * 0.0625;
  v_color = vec4(red, green, blue, 1.0);
  gl_Position = vec4(a_pos, 0.0, 1.0);
}"""
        fs7 = fs6.replace('colorOut', 'result7')
        buffer7 = bytearray()
        for px, py in positions6:
            buffer7.extend(floats([px, py]))
        offset_color = len(buffer7)
        for _ in positions6:
            buffer7.extend(floats([0.25, 0.5]))
        offset_tint2 = len(buffer7)
        for row in ([0.,0.,0.,1.], [0.25,0.5,0.25,1.], [0.5,0.125,0.5,1.]):
            buffer7.extend(floats(row))
        offset_tint3 = len(buffer7)
        for row in ([0.,0.,0.,1.], [0.25,0.5,0.25,1.]):
            buffer7.extend(floats(row))
        layouts7 = [attr(0, 2, 8, 0, 0), attr(1, 2, 8, offset_color, 0),
                    attr(2, 4, 16, offset_tint2, 2), attr(4, 4, 16, offset_tint3, 3)]
        spec7 = 'm2:u_mat=0.5,0.25,0.25,0.5;i2:u_i2=1,2;i3:u_i3=3,4,5;i4:u_i4=6,7,8,9'
        payload7 = request([0,0,16,16], clear7, 4, 5, 6, 0, [], layouts7, bytes(buffer7), spec7, vs7, fs7)
        expected7 = bytearray([1])
        for _ in range(256):
            expected7.extend([q15(0.5078125), q15(0.6875), q15(1.125), 255])
        check(peers, 'divisor-defaults-uniforms', payload7, bytes(expected7))
        readbacks += 1
        pixels += 256

        clear8 = [23, 29, 31, 37]
        vs8 = """#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
void main() { gl_Position = vec4(a_pos, 0.0, 1.0); }"""
        fs8 = """#version 300 es
precision highp float;
out vec4 colorOut;
void main() { colorOut = vec4(1.0, 0.0, 0.0, 1.0); }"""
        tri = [(-1.,-1.), (3.,-1.), (-1.,3.)]
        payload8 = request([0,0,16,16], clear8, 4, 1, 3, 0, [0,1,2,255,0,1,2],
                           [attr(0, 2, 8, 0, 0)], floats([v for p in tri for v in p]), '', vs8, fs8)
        expected8 = bytearray([1])
        for _ in range(256):
            expected8.extend([255, 0, 0, 255])
        check(peers, 'restart-ubyte-triangles', payload8, bytes(expected8))
        readbacks += 1
        pixels += 256

        clear9 = [41, 43, 47, 53]
        high_rows = bytearray()
        for i in range(303):
            pos = (-1.,-1.) if i == 300 else (3.,-1.) if i == 301 else (-1.,3.) if i == 302 else (2.,2.)
            high_rows.extend(floats(list(pos)))
        payload9 = request([0,0,16,16], clear9, 4, 2, 3, 1,
                           [300,301,302,65535,300,301,302],
                           [attr(0, 2, 8, 0, 0)], bytes(high_rows), '', vs8, fs8)
        expected9 = bytearray([1])
        for _ in range(256):
            expected9.extend([255, 0, 0, 255])
        check(peers, 'restart-ushort-high-index', payload9, bytes(expected9))
        readbacks += 1
        pixels += 256

        white = bytes([255, 255, 255, 255])
        clear10 = [61, 67, 71, 73]
        fs10 = '''#version 300 es
precision highp float;
out vec4 colorOut;
void main() {
  int c0 = gl_MaxVertexAttribs - 16;
  int c1 = gl_MaxVertexUniformVectors - 4096;
  int c2 = gl_MaxVertexOutputVectors - 32;
  int c3 = gl_MaxVertexTextureImageUnits - 32;
  int c4 = gl_MaxCombinedTextureImageUnits - 64;
  int c5 = gl_MaxTextureImageUnits - 32;
  int c6 = gl_MaxFragmentUniformVectors - 4096;
  int c7 = gl_MaxFragmentInputVectors - 32;
  int c8 = gl_MaxDrawBuffers - 8;
  int c9 = gl_MinProgramTexelOffset + 8;
  int c10 = gl_MaxProgramTexelOffset - 7;
  int ok = (c0 == 0 ? 1 : 0) * (c1 == 0 ? 1 : 0) * (c2 == 0 ? 1 : 0)
         * (c3 == 0 ? 1 : 0) * (c4 == 0 ? 1 : 0) * (c5 == 0 ? 1 : 0)
         * (c6 == 0 ? 1 : 0) * (c7 == 0 ? 1 : 0) * (c8 == 0 ? 1 : 0)
         * (c9 == 0 ? 1 : 0) * (c10 == 0 ? 1 : 0);
  colorOut = vec4(float(ok), float(ok), float(ok), 1.0);
}'''
        payload10 = request([0, 0, 16, 16], clear10, 4, 1, 3, 0, [], [attr(0, 2, 8, 0, 0)],
                            floats([v for p in tri for v in p]), '', vs8, fs10)
        check(peers, 'builtin-constants', payload10, bytes([1]) + white * 256)
        readbacks += 1
        pixels += 256

        clear11 = [79, 83, 89, 97]
        fs11 = """#version 300 es
precision highp float;
uniform int u_a;
uniform int u_b;
uniform int u_c;
out vec4 colorOut;
void main() {
  int la = u_a;
  int lb = u_b;
  int m = la % lb;
  int d = (-la) / lb;
  ivec2 v = ivec2(la, 16) << ivec2(u_c, 2);
  ivec2 q = ivec2(15, 9) % ivec2(4, 2);
  int x = la;
  x %= 4;
  x <<= 2;
  int ok = (m == 3 ? 1 : 0) * (d == -1 ? 1 : 0) * (v.x == 56 ? 1 : 0)
         * (v.y == 64 ? 1 : 0) * (q.x == 3 ? 1 : 0) * (q.y == 1 ? 1 : 0)
         * (x == 12 ? 1 : 0);
  colorOut = vec4(float(ok), float(ok), float(ok), 1.0);
}"""
        spec11 = 'i1:u_a=7;i1:u_b=4;i1:u_c=3'
        payload11 = request([0, 0, 16, 16], clear11, 4, 1, 3, 0, [], [attr(0, 2, 8, 0, 0)],
                            floats([v for p in tri for v in p]), spec11, vs8, fs11)
        check(peers, 'integer-in-seam', payload11, bytes([1]) + white * 256)
        readbacks += 1
        pixels += 256

        clear12 = [101, 103, 107, 109]
        fs12 = """#version 300 es
precision highp float;
out vec4 colorOut;
void main() {
  int m1 = (-7) % 4;
  int d1 = (-2147483647 - 1) / (-1);
  int s1 = 1 << 32;
  int ok = (m1 + d1 + s1) & 1;
  colorOut = vec4(float(ok), 0.0, 0.0, 1.0);
}"""
        payload12 = request([0, 0, 16, 16], clear12, 4, 1, 3, 0, [], [attr(0, 2, 8, 0, 0)],
                            floats([v for p in tri for v in p]), '', vs8, fs12)
        check(peers, 'integer-seam-refusal', payload12, bytes([0]))
        readbacks += 1

        clear12b = [107, 109, 113, 127]
        vs12b = """#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
void main() { gl_Position = vec4(a_pos, 0.0, 1.0); }"""
        fs12b = """#version 300 es
precision highp float;
out vec4 colorOut;
void main() {
  float x = 1.0 / 3.4028234663852886e38;
  colorOut = vec4(x, 0.0, 0.0, 1.0);
}"""
        payload12b = request([0, 0, 16, 16], clear12b, 4, 1, 3, 0, [], [attr(0, 2, 8, 0, 0)],
                             floats([v for p in tri for v in p]), '', vs12b, fs12b)
        check(peers, 'float-subnormal-result-refusal', payload12b, bytes([0]))
        readbacks += 1

        clear13 = [113, 127, 131, 137]
        vs13 = '''#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
out vec4 v_color;
void main() {
  vec2 s = a_pos * 1.0e38;
  v_color = vec4((s.x > 0.0) ? 1.0 : 0.0, (s.y > 0.0) ? 1.0 : 0.0, 0.0, 1.0);
  gl_Position = vec4(-0.9375, -0.9375, 0.0, 1.0);
  gl_PointSize = 1.0;
}'''
        fs13 = '''#version 300 es
precision highp float;
in vec4 v_color;
out vec4 colorOut;
void main() { colorOut = v_color; }'''
        payload13 = request([0, 0, 16, 16], clear13, 0, 1, 1, 0, [], [attr(0, 2, 8, 0, 0)],
                            bytes([0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x80]), '', vs13, fs13)
        expected13 = bytearray([1, 255, 255, 0, 255])
        for _ in range(255):
            expected13.extend(clear13)
        check(peers, 'partial-attribute-zero-extend', payload13, bytes(expected13))
        readbacks += 1
        pixels += 256

        clear14 = [139, 149, 151, 157]
        payload14 = request([0, 0, 16, 16], clear14, 0, 1, 1, 0, [], [attr(0, 1, 4, 0, 0)],
                            bytes([0x01, 0x00, 0x00, 0x80]), '', vs13, fs13)
        check(peers, 'denormal-attribute-refusal', payload14, bytes([0]))
        readbacks += 1

        fs15 = """#version 300 es
precision highp float;
out vec4 colorOut;
void main() {
  int n = 0;
  for (float z = 2.0e-38; z > 0.0; z -= 1.5e-38) { n++; }
  colorOut = vec4(float(n) / 4.0, 0.0, 0.0, 1.0);
}"""
        payload15 = request([0, 0, 16, 16], [167, 173, 179, 181], 4, 1, 3, 0, [], [attr(0, 2, 8, 0, 0)],
                            floats([v for p in tri for v in p]), '', vs8, fs15)
        check(peers, 'float-loop-step-refusal', payload15, bytes([0]))
        readbacks += 1

        vs16 = """#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
layout(location = 1) in float a_val;
out float v_val;
void main() { v_val = a_val; gl_Position = vec4(a_pos, 0.0, 1.0); }"""
        fs16 = """#version 300 es
precision highp float;
in float v_val;
out vec4 colorOut;
void main() { colorOut = vec4((v_val > 0.0) ? 1.0 : 0.0, 0.0, 0.0, 1.0); }"""
        min_normal = 1.17549435e-38
        vary_buffer = floats([-1.0, -1.0, min_normal, 3.0, -1.0, -min_normal, -1.0, 3.0, min_normal])
        payload16 = request([0, 0, 16, 16], [191, 193, 197, 199], 4, 1, 3, 0, [],
                            [attr(0, 2, 12, 0, 0), attr(1, 1, 12, 8, 0)], vary_buffer, '', vs16, fs16)
        check(peers, 'float-varying-interpolation-refusal', payload16, bytes([0]))
        readbacks += 1

        fs17 = """#version 300 es
precision highp float;
uniform float u;
out vec4 colorOut;
void main() { colorOut = vec4(u, 0.0, 0.0, 1.0); }"""
        payload17 = request([0, 0, 16, 16], [211, 223, 227, 229], 4, 1, 3, 0, [], [attr(0, 2, 8, 0, 0)],
                            floats([v for p in tri for v in p]), 'i1:u=1', vs8, fs17)
        check(peers, 'uniform-type-mismatch-refusal', payload17, bytes([0]))
        readbacks += 1

        vs18 = """#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
uniform vec4 u;
void main() { gl_Position = vec4(a_pos + u.xy, 0.0, 1.0); }"""
        payload18 = request([0, 0, 16, 16], [233, 239, 241, 251], 4, 1, 6, 0, [], [attr(0, 2, 8, 0, 0)],
                            floats(quad), 'f4:u=NaN,0.0,0.0,0.0', vs18, fs8)
        check(peers, 'nonfinite-clip-refusal', payload18, bytes([0]))
        readbacks += 1

        fs19 = """#version 300 es
precision highp float;
/* comment \\
   continued */
out vec4 colorOut;
void main() { colorOut = vec4(0.0, 1.0, 0.0, 1.0); }"""
        payload19 = request([0, 0, 16, 16], [3, 5, 7, 11], 4, 1, 3, 0, [], [attr(0, 2, 8, 0, 0)],
                            floats([v for p in tri for v in p]), '', vs8, fs19)
        check(peers, 'line-continuation-comment-refusal', payload19, bytes([0]))
        readbacks += 1

        fs20 = """#version 300 es
precision highp float;
uniform float u_a;
uniform float u_b;
uniform float u_c;
out vec4 colorOut;
void main() {
  float x = u_a * u_b * u_c;
  colorOut = vec4(x, 0.0, 0.0, 1.0);
}"""
        payload20 = request([0, 0, 16, 16], [131, 137, 139, 149], 4, 1, 3, 0,
                            [], [attr(0, 2, 8, 0, 0)],
                            floats([v for p in tri for v in p]),
                            'f1:u_a=1.0e-14;f1:u_b=1.0e-14;f1:u_c=1.0e-14', vs8, fs20)
        check(peers, 'normal-subnormal-fragment-chain-refusal', payload20, bytes([0]))
        readbacks += 1

        vs21 = """#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
uniform float u_a;
out float v_x;
void main() {
  float x = u_a * 1.0e-14 * 1.0e-14;
  v_x = x;
  gl_Position = vec4(a_pos, 0.0, 1.0);
}"""
        fs21 = """#version 300 es
precision highp float;
in float v_x;
out vec4 colorOut;
void main() { colorOut = vec4(v_x, 0.0, 0.0, 1.0); }"""
        payload21 = request([0, 0, 16, 16], [151, 157, 163, 167], 4, 1, 3, 0,
                            [], [attr(0, 2, 8, 0, 0)],
                            floats([v for p in tri for v in p]), 'f1:u_a=1.0e-14', vs21, fs21)
        check(peers, 'normal-subnormal-vertex-varying-chain-refusal', payload21, bytes([0]))
        readbacks += 1

        fs22 = """#version 300 es
precision highp float;
struct S { float x; };
out vec4 colorOut;
void main() {
  S s = S(1.17549435e-38 * 0.5);
  colorOut = vec4(s.x, 0.0, 0.0, 1.0);
}"""
        payload22 = request([0, 0, 16, 16], [173, 179, 181, 191], 4, 1, 3, 0,
                            [], [attr(0, 2, 8, 0, 0)],
                            floats([v for p in tri for v in p]), '', vs8, fs22)
        check(peers, 'struct-constructor-subnormal-refusal', payload22, bytes([0]))
        readbacks += 1

        vs23 = """#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
uniform float u;
void main() { gl_Position = vec4(sqrt(u), a_pos.y, 0.0, 1.0); }"""
        payload23 = request([0, 0, 16, 16], [193, 197, 199, 211], 4, 1, 3, 0,
                            [], [attr(0, 2, 8, 0, 0)],
                            floats([v for p in tri for v in p]), 'f1:u=-1.0', vs23, fs8)
        check(peers, 'nonfinite-clip-builtin-sqrt-refusal', payload23, bytes([0]))
        readbacks += 1

        vs24 = """#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
void main() {
  gl_Position = vec4(1.0e14 * 1.0e14 * 1.0e14 * 1.0e14, a_pos.y, 0.0, 1.0);
}"""
        payload24 = request([0, 0, 16, 16], [223, 227, 229, 233], 4, 1, 3, 0,
                            [], [attr(0, 2, 8, 0, 0)],
                            floats([v for p in tri for v in p]), '', vs24, fs8)
        check(peers, 'nonfinite-clip-overflow-const-refusal', payload24, bytes([0]))
        readbacks += 1

        vs25 = """#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
float loopy() {
  float x = 1.0;
  for (int i = 0; i < 3; i++) { x *= 1.0e14; }
  return x;
}
void main() { gl_Position = vec4(loopy(), a_pos.y, 0.0, 1.0); }"""
        payload25 = request([0, 0, 16, 16], [239, 241, 251, 253], 4, 1, 3, 0,
                            [], [attr(0, 2, 8, 0, 0)],
                            floats([v for p in tri for v in p]), '', vs25, fs8)
        check(peers, 'nonfinite-clip-overflow-loop-refusal', payload25, bytes([0]))
        readbacks += 1

        vs26 = """#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
uniform float ua[3];
uniform int ui;
out float v_val;
void main() { v_val = ua[ui]; gl_Position = vec4(a_pos, 0.0, 1.0); }"""
        fs26 = """#version 300 es
precision highp float;
in float v_val;
out vec4 colorOut;
void main() { colorOut = vec4(v_val, 0.0, 0.0, 1.0); }"""
        payload26 = request([0, 0, 16, 16], [0, 0, 0, 0], 4, 1, 3, 0,
                            [], [attr(0, 2, 8, 0, 0)],
                            floats([v for p in tri for v in p]), 'i1:ui=5', vs26, fs26)
        check(peers, 'vertex-uniform-array-index-clamp', payload26, bytes([1]) + bytes([0, 0, 0, 255]) * 256)
        readbacks += 1
        pixels += 256

    print(f'anchor {readbacks} exact readbacks, {pixels} RGBA pixels')


if __name__ == '__main__':
    run()
