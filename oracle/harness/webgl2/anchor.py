import math
from pathlib import Path
import struct
import sys

import corpus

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


def run() -> None:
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

    print(f'anchor {readbacks} exact readbacks, {pixels} RGBA pixels')


if __name__ == '__main__':
    run()
