import hashlib
import itertools
import pathlib
import random
import struct
import zlib
from collections.abc import Iterator, Mapping, Sequence

SCRATCH = pathlib.Path('.work/tmp/color')
CANDIDATE = pathlib.Path('.work/tmp/target/x86_64-unknown-linux-musl/debug/color')
WIDTHS = (4, 4, 3, 3, 1, 2, 6, 8, 6, 8, 12, 16)
CHANNELS = (4, 4, 3, 3, 1, 2, 3, 4, 3, 4, 3, 4)
P3 = ((0.515102, 0.291965, 0.157153), (0.241182, 0.692236, 0.0665819), (-0.0010494, 0.0418818, 0.784378))
REC2020 = ((0.673459, 0.165661, 0.125100), (0.279033, 0.675338, 0.0456288), (-0.0019314, 0.0299794, 0.797162))
D50 = (0.9642, 1., 0.8249)
SRGB_TRC = (2.4, 1 / 1.055, 0.055 / 1.055, 1 / 12.92, 0.04045, 0., 0.)
SKIA_FIXTURES = (
    (
        ('gradient_adobergb.png', 'b37d4957f27f05eec1d011c9aa9f8d54aa429fe19fea3acf403e6ddf20f20bce'),
        ('gradient_displayp3.png', '73b9efcfe6510b5f000500341c919ebf256033d8b5911734412cfe16b5a3265d'),
        ('icc-v2-gbr.jpg', 'd1918e83f8d13b8a4bc1f628b1ca2f05358339d59364885eaa4b04fc19fe1d76'),
    ),
    (
        ('wide-gamut.png', '0545787e922ed900ec639c6b4f708aa241a9308d2e93cf597d673dcf09bb22fb'),
        ('webp-color-profile-lossless.webp', 'bcac5478a1eac17600957055a6cb2c950fef9e9dbed9705713a2f8077ca68176'),
    ),
)


def png_profile(data: bytes) -> bytes:
    offset = 8
    while offset + 12 <= len(data):
        length, kind = struct.unpack_from('>I4s', data, offset)
        if kind == b'iCCP':
            _, separator, payload = data[offset + 8:offset + 8 + length].partition(b'\0')
            if not separator or not payload.startswith(b'\0'):
                break
            return zlib.decompress(payload[1:])
        offset += 12 + length
    raise ValueError('PNG has no iCCP profile')


def jpeg_profile(data: bytes) -> bytes:
    offset = 2
    parts = {}
    count = 0
    while offset + 4 <= len(data):
        marker, length = struct.unpack_from('>HH', data, offset)
        if marker in (0xffda, 0xffd9) or marker >> 8 != 0xff or length < 2:
            break
        segment = data[offset + 4:offset + 2 + length]
        if marker == 0xffe2 and segment.startswith(b'ICC_PROFILE\0') and len(segment) >= 14:
            index, count = segment[12:14]
            parts[index] = segment[14:]
        offset += 2 + length
    if count == 0 or parts.keys() != set(range(1, count + 1)):
        raise ValueError('JPEG has no complete APP2 ICC profile')
    return b''.join(parts[index] for index in range(1, count + 1))


def skia_profiles(holdout: bool) -> Iterator[tuple[str, bytes]]:
    readers = {'.png': png_profile, '.jpg': jpeg_profile, '.webp': webp_profile}
    for name, digest in SKIA_FIXTURES[holdout]:
        path = SCRATCH / 'fixtures' / name
        data = path.read_bytes()
        if hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f'{name}: unexpected revision of Skia color fixture')
        yield path.stem.replace('_', '-'), readers[path.suffix](data)


def webp_profile(data: bytes) -> bytes:
    offset = 12
    while offset + 8 <= len(data):
        kind, length = struct.unpack_from('<4sI', data, offset)
        if kind == b'ICCP':
            return data[offset + 8:offset + 8 + length]
        offset += 8 + length + length % 2
    raise ValueError('WebP has no ICCP profile')


def fixed(*values: float) -> bytes:
    return b''.join(struct.pack('>i', round(value * 65536)) for value in values)


def para(kind: int, *values: float) -> bytes:
    return b'para' + bytes(4) + struct.pack('>HH', kind, 0) + fixed(*values)


def table(*values: int) -> bytes:
    return b'curv' + bytes(4) + struct.pack('>I', len(values)) + struct.pack(f'>{len(values)}H', *values)


def xyz(*values: float) -> bytes:
    return b'XYZ ' + bytes(4) + fixed(*values)


def icc(tags: Mapping[bytes, bytes], *, version: int = 4, space: bytes = b'RGB ',
        pcs: bytes = b'XYZ ') -> bytes:
    header = bytearray(128)
    header[8:10] = bytes([version, 0x30 if version == 4 else 0x10])
    header[12:24] = b'mntr' + space + pcs
    header[24:36] = struct.pack('>6H', 2026, 12, 12, 0, 0, 0)
    header[36:40] = b'acsp'
    header[68:80] = fixed(*D50)
    table = bytearray(struct.pack('>I', len(tags)))
    body = bytearray()
    start = 132 + 12 * len(tags)
    for name, tag in tags.items():
        table.extend(struct.pack('>4sII', name, start + len(body), len(tag)))
        body.extend(tag)
        body.extend(bytes(-len(body) % 4))
    struct.pack_into('>I', header, 0, start + len(body))
    return bytes(header + table + body)


def rgb(matrix: Sequence[Sequence[float]], curves: Sequence[bytes], *,
        version: int = 4, cicp: int | None = None) -> bytes:
    tags = {b'wtpt': xyz(*D50)}
    for i, letter in enumerate(b'rgb'):
        channel = bytes([letter])
        tags[channel + b'XYZ'] = xyz(*(row[i] for row in matrix))
        tags[channel + b'TRC'] = curves[i]
    if cicp is not None:
        tags[b'cicp'] = b'cicp' + bytes(4) + bytes([9, cicp, 0, 1])
    return icc(tags, version=version)


def samples(dimensions: Sequence[int], outputs: int, levels: int, variant: float) -> list[int]:
    points = []
    for coordinates in itertools.product(*(range(n) for n in dimensions)):
        values = [c / (d - 1) for c, d in zip(coordinates, dimensions, strict=True)]
        for channel in range(outputs):
            main = values[channel % len(values)]
            other = values[(channel + 1) % len(values)]
            points.append(round(levels * (0.68 * main + 0.12 * other + variant)))
    return points


def mft(inputs: int, outputs: int, grid: int, precision: int, variant: float) -> bytes:
    kind = b'mft1' if precision == 1 else b'mft2'
    header = kind + bytes(4) + bytes([inputs, outputs, grid, 0])
    header += fixed(1, 0, 0, 0, 1, 0, 0, 0, 1)
    levels = 255 if precision == 1 else 65535
    entries = 256 if precision == 1 else 6
    if precision == 2:
        header += struct.pack('>HH', entries, entries)
    curves = [round(levels * i / (entries - 1)) for i in range(entries)]
    values = curves * inputs + samples([grid] * inputs, outputs, levels, variant) + curves * outputs
    return header + struct.pack(f'>{len(values)}{"B" if precision == 1 else "H"}', *values)


def mab(inputs: int, outputs: int, grid: Sequence[int] | None, precision: int, variant: float, *,
        reverse: bool = False, matrix: bool = True) -> bytes:
    kind = b'mBA ' if reverse else b'mAB '
    tag = bytearray(kind + bytes(4) + bytes([inputs, outputs, 0, 0]) + bytes(20))

    def append(slot: int, payload: bytes) -> None:
        struct.pack_into('>I', tag, slot, len(tag))
        tag.extend(payload)
        tag.extend(bytes(-len(tag) % 4))

    append(12, para(0, 1.125) * 3)
    if matrix:
        append(16, fixed(0.72, 0.02, 0.03, 0.03, 0.80, 0.05, 0.06, 0.05, 0.68, 0.01, 0.02, 0.03))
        append(20, para(0, 0.875) * 3)
    if grid:
        points = samples(grid, outputs, 255 if precision == 1 else 65535, variant)
        clut = bytes(grid) + bytes(16 - len(grid)) + bytes([precision, 0, 0, 0])
        clut += struct.pack(f'>{len(points)}{"B" if precision == 1 else "H"}', *points)
        append(24, clut)
        append(28, para(0, 1) * (outputs if reverse else inputs))
    return bytes(tag)


def profiles(holdout: bool = False) -> dict[str, bytes]:
    variant = 0.09375 if holdout else 0.03125
    matrix = REC2020 if holdout else P3
    parametric = para(4, *SRGB_TRC)
    sampled = table(*(round((i / 32) ** (2 + variant) * 65535) for i in range(33)))
    gamma = table(560 if holdout else 464)
    rgb_matrix = rgb(matrix, (parametric,) * 3)
    lab_mft = icc({b'A2B0': mft(3, 3, 3, 1, variant), b'B2A0': mft(3, 3, 2, 2, variant)}, version=2, pcs=b'Lab ')
    xyz_mab = icc({b'A2B0': mab(3, 3, [2, 3, 4], 2, variant),
                   b'B2A0': mab(3, 3, [4, 2, 3], 1, variant, reverse=True)})
    cmyk = icc({b'A2B0': mft(4, 3, 3, 2, variant),
                b'B2A0': mab(3, 4, [2, 3, 2], 2, variant, reverse=True)}, space=b'CMYK', pcs=b'Lab ')
    intent = icc({b'A2B1': mab(3, 3, None, 1, variant),
                  b'A2B2': mft(3, 3, 2, 2, variant),
                  b'B2A1': mab(3, 3, None, 2, variant, reverse=True),
                  b'B2A2': mft(3, 3, 3, 1, variant)}, pcs=b'Lab ')
    return {
        'srgb': b'', 'gamut': rgb_matrix, 'sampled': rgb(matrix, (sampled, gamma, parametric), version=2),
        'gray': icc({b'kTRC': gamma}, version=2, space=b'GRAY'),
        'linear': rgb(matrix, (table(),) * 3),
        'pq': rgb(REC2020, (table(),) * 3, cicp=16),
        'hlg': rgb(REC2020, (table(),) * 3, cicp=18),
        'lab-mft': lab_mft, 'xyz-mab': xyz_mab, 'cmyk': cmyk, 'intent': intent,
        'bad-signature': rgb_matrix[:36] + b'bad!' + rgb_matrix[40:],
        'short': rgb_matrix[:-1],
    }


def request(src: bytes, dst: bytes, pixels: bytes, src_format: int = 0, dst_format: int = 0,
            src_alpha: int = 1, dst_alpha: int = 1, intent: int = 0) -> bytes:
    return struct.pack('>5BII', src_format, dst_format, src_alpha, dst_alpha, intent, len(src), len(dst)) + src + dst + pixels


def pixels(rng: random.Random, layout: int, count: int) -> bytes:
    channels = CHANNELS[layout]
    if layout < 6:
        return rng.randbytes(count * WIDTHS[layout])
    if layout < 10:
        endian = '<' if layout in (6, 7) else '>'
        return struct.pack(f'{endian}{channels * count}H', *(rng.randrange(65536) for _ in range(channels * count)))
    values = []
    for _ in range(count):
        values.extend(rng.randrange(-32, 193) / 128 for _ in range(3))
        if channels == 4:
            values.append(rng.randrange(129) / 128)
    return struct.pack(f'<{len(values)}f', *values)


def cases(holdout: bool = False) -> Iterator[tuple[str, str, bytes]]:
    lane = 'holdout' if holdout else 'seen'
    group = 'alternate' if holdout else 'baseline'
    available = profiles(holdout)
    rng = random.Random(4821 if holdout else 1193)
    pairs = [('srgb', 'srgb'), ('gamut', 'srgb'), ('srgb', 'gamut'), ('sampled', 'srgb'),
             ('srgb', 'sampled'), ('gray', 'gamut'), ('gamut', 'gray'), ('linear', 'gamut'),
             ('pq', 'srgb'), ('hlg', 'srgb'), ('srgb', 'hlg'), ('hlg', 'pq'), ('pq', 'hlg'),
             ('hlg', 'hlg'), ('lab-mft', 'srgb'), ('srgb', 'lab-mft'), ('xyz-mab', 'gamut'),
             ('gamut', 'xyz-mab'), ('lab-mft', 'xyz-mab'), ('cmyk', 'srgb'), ('gamut', 'cmyk'),
             ('cmyk', 'cmyk'), ('intent', 'srgb'), ('srgb', 'intent'), ('bad-signature', 'srgb'),
             ('srgb', 'short')]
    layouts = [(i, (i + (7 if holdout else 3)) % 12) for i in range(12)]
    layouts.extend([(0, 0), (0, 11), (11, 11)] if holdout else [(0, 1), (10, 10), (11, 0)])
    for src, dst in pairs:
        for i, (sf, df) in enumerate(layouts):
            intent = (0, 2, 3, 1)[i % 4] if 'intent' in (src, dst) else 0
            count = (0, 1, 3, 7, 15, 16, 17, 33)[i % 8]
            data = request(available[src], available[dst], pixels(rng, sf, count),
                           sf, df, (i + int(holdout)) % 3, (2 * i + 1) % 3, intent)
            yield lane, f'{group}-{src}-to-{dst}-{sf}-{df}', data
    yield lane, f'{group}-partial-pixel', request(b'', b'', b'\x08' * (7 if holdout else 3))
    yield lane, f'{group}-empty-header', b'x' if holdout else b''
    yield lane, f'{group}-truncated-icc', request(b'bad profile', b'', b'')[:-(2 if holdout else 1)]
    for name, profile in skia_profiles(holdout):
        for sf, df in ((0, 0), (0, 8), (2, 1), (9, 7), (11, 11)):
            for src, dst, direction in ((profile, b'', 'from'), (b'', profile, 'to')):
                data = request(src, dst, pixels(rng, sf, 19), sf, df)
                yield lane, f'{group}-{direction}-{name}-{sf}-{df}', data
    if not holdout:
        red = b'\xff\x00\x00'
        yield lane, 'gray8-stores-green', request(b'', b'', red, 2, 4)
        yield lane, 'gray-alpha8-stores-luminance', request(b'', b'', red, 2, 5)
