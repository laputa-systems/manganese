"""Normalize only the random parts of captured WebSocket traffic."""

import struct


def parse_request(raw):
    head, _, rest = raw.partition(b'\r\n\r\n')
    lines = head.split(b'\r\n')
    method, target, _ = lines[0].split(b' ')
    headers = []
    for line in lines[1:]:
        name, _, value = line.partition(b': ')
        headers.append((name.lower(), value))
    return method.decode(), target.decode(), headers, rest


def field(headers, name):
    for key, value in headers:
        if key == name:
            return value
    return b''


def canonical_head(raw):
    head = raw.split(b'\r\n\r\n')[0] + b'\r\n'
    lines = head.split(b'\r\n')
    out = []
    for line in lines:
        key, _, _ = line.partition(b':')
        if key.lower() == b'sec-websocket-key':
            out.append(b'Sec-WebSocket-Key: <redacted>')
        else:
            out.append(line)
    return b'\r\n'.join(out)


def canonical_frames(data):
    lines = []
    position = 0
    while position < len(data):
        if len(data) - position < 2:
            lines.append('badframe short')
            break
        fin = data[position] & 0x80 != 0
        opcode = data[position] & 0x0F
        masked = data[position + 1] & 0x80 != 0
        length = data[position + 1] & 0x7F
        start = position + 2
        if length == 126:
            length = struct.unpack('>H', data[start:start + 2])[0]
            start += 2
            bits = 16
        elif length == 127:
            length = struct.unpack('>Q', data[start:start + 8])[0]
            start += 8
            bits = 64
        else:
            bits = 7
        mask = b'\x00\x00\x00\x00'
        if masked:
            mask = data[start:start + 4]
            start += 4
        payload = bytearray(data[start:start + length])
        for index in range(len(payload)):
            payload[index] ^= mask[index % 4]
        rsv1 = data[position] & 0x40 != 0
        lines.append(f'frame {1 if fin else 0} {opcode} {bits} {1 if masked else 0}{" rsv1" if rsv1 else ""}')
        lines.append(f'payload {len(payload)} {bytes(payload).hex()}')
        position = start + length
    return lines
