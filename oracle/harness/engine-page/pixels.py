"""Decode the static browser's 800 by 600 RGBA screenshots outside the renderer."""
import hashlib
from pathlib import Path
import struct
import sys
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'png'))
from corpus import SIGNATURE, chunk, paeth

WIDTH, HEIGHT = 800, 600
HEADER = SIGNATURE + chunk(b'IHDR', struct.pack('>IIBBBBB', WIDTH, HEIGHT, 8, 6, 0, 0, 0))
END = chunk(b'IEND', b'')


def digest(data: bytes) -> str:
    if not data.startswith(HEADER) or not data.endswith(END):
        raise ValueError('expected an 800 by 600 RGBA8 PNG')
    pos = len(HEADER)
    limit = len(data) - len(END)
    packed = bytearray()
    while pos < limit:
        if limit - pos < 12:
            raise ValueError('short PNG chunk')
        size, kind = struct.unpack_from('>I4s', data, pos)
        end = pos + 12 + size
        body = data[pos + 8:end - 4]
        if kind != b'IDAT' or end > limit or data[pos:end] != chunk(kind, body):
            raise ValueError('unexpected or corrupt screenshot chunk')
        packed.extend(body)
        pos = end
    stride = 4 * WIDTH + 1
    expected = stride * HEIGHT
    decoder = zlib.decompressobj()
    try:
        scanlines = decoder.decompress(packed, expected + 1)
    except zlib.error as error:
        raise ValueError('invalid screenshot compression') from error
    if not decoder.eof or decoder.unused_data or len(scanlines) != expected:
        raise ValueError('wrong screenshot data length')
    prior = bytes(stride - 1)
    result = hashlib.sha256()
    for line in range(0, expected, stride):
        mode = scanlines[line]
        row = scanlines[line + 1:line + stride]
        if mode == 2:
            row = bytes((a + b) & 255 for a, b in zip(row, prior, strict=True))
        elif mode in (1, 3, 4):
            values = bytearray(row)
            for i, value in enumerate(row):
                left = values[i - 4] if i >= 4 else 0
                above = prior[i]
                diagonal = prior[i - 4] if i >= 4 else 0
                match mode:
                    case 1: prediction = left
                    case 3: prediction = (left + above) // 2
                    case 4: prediction = paeth(left, above, diagonal)
                values[i] = (value + prediction) & 255
            row = bytes(values)
        elif mode != 0:
            raise ValueError('invalid screenshot filter')
        result.update(row)
        prior = row
    return result.hexdigest()
