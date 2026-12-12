import pathlib
import random
import struct
import zlib

FIXTURES = pathlib.Path('.work/tmp/bmp-ico/fixtures')


def pack(fmt, *values):
    return struct.pack('<' + fmt, *values)


def request(kind, data, cuts=()):
    cuts = sorted({cut for cut in cuts if 0 <= cut < len(data)}) + [len(data)]
    return bytes((kind, len(cuts))) + struct.pack(f'>{len(cuts)}I', *cuts) + data


def reply(data):
    pos = 0
    while pos < len(data):
        failed, width, height, count, x, y, complete = struct.unpack_from('>7I', data, pos)
        pos += 28
        frames = []
        for _ in range(complete):
            frame_w, frame_h = struct.unpack_from('>II', data, pos)
            pos += 8
            size = frame_w * frame_h * 4
            frames.append((frame_w, frame_h, data[pos:pos + size]))
            pos += size
        yield (failed, width, height, count, x, y, frames)
    if pos != len(data):
        raise ValueError('short reply')


def palette(count, seed, entries=4):
    return b''.join(bytes(((i * 139 + seed) % 256, (i * 71 + seed) % 256, (i * 37 + seed) % 256, 0))[:entries]
                    for i in range(count))


def packed(values, depth):
    samples = bytearray((len(values) * depth + 7) // 8)
    for x, value in enumerate(values):
        samples[x * depth // 8] |= value << (8 - depth - x * depth % 8)
    return bytes(samples)


def pad(data, alignment=4):
    return data + bytes(-len(data) % alignment)


def rows(width, height, depth, seed, alpha):
    for y in range(height):
        if depth < 16:
            yield pad(packed([(seed + x + y) % (1 << depth) for x in range(width)], depth))
            continue
        row = bytearray()
        for x in range(width):
            r, g, b = ((x * 73 + seed + y) % 256, (y * 79 + seed + x) % 256, (y * 31 + x * 109 + seed) % 256)
            a = {'opaque': 255, 'zero': 0, 'binary': 255 * ((x + y) % 2), 'mixed': (x * 57 + y * 131) % 256}[alpha]
            if depth == 16:
                row += pack('H', ((r >> 3) << 10) | ((g >> 3) << 5) | (b >> 3))
            elif depth == 24:
                row += bytes((b, g, r))
            else:
                row += bytes((b, g, r, a))
        yield pad(row)


def dib(width, height, depth, seed, *, icon=False, top_down=False, header=40,
        compression=0, alpha='opaque', mask=True):
    raster = b''.join(rows(width, height, depth, seed, alpha))
    colors = palette(1 << depth, seed, 3 if header == 12 else 4) if depth < 16 else b''
    if compression in (1, 2):
        row = bytes((width, 0x23 if depth == 4 else 3, 0, 0))
        raster = row * height + bytes((0, 1))
    header_height = height * (2 if icon else 1) * (-1 if top_down else 1)
    if header == 12:
        return pack('I4H', 12, width, header_height, 1, depth) + colors, raster
    info = pack('IiiHHIIiiII', header, width, header_height, 1, depth, compression,
                len(raster), 0, 0, 0, 0)
    if header >= 52:
        if depth == 16:
            info += pack('3I', 0x7c00, 0x03e0, 0x001f)
        else:
            info += pack('3I', 0xff0000, 0x00ff00, 0x0000ff)
        if header >= 56:
            info += pack('I', 0xff000000 if depth == 32 else 0)
    if compression == 3 and header == 40:
        info += pack('3I', 0x7c00, 0x03e0, 0x001f) if depth == 16 else pack('3I', 0xff0000, 0x00ff00, 0x0000ff)
    if icon and mask:
        raster += b''.join(pad(packed([(x + y + seed) % 3 == 0 for x in range(width)], 1))
                           for y in range(height))
    return info.ljust(header, b'\0') + colors, raster


def bmp(width, height, depth, seed, **options):
    info, raster = dib(width, height, depth, seed, **options)
    return b'BM' + pack('III', 14 + len(info) + len(raster), 0, 14 + len(info)) + info + raster


def dib_icon(width, height, depth, seed, **options):
    info, raster = dib(width, height, depth, seed, icon=True, **options)
    return width, height, depth, info + raster


def png_icon(width, height, seed, color=6, depth=8):
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))

    scanlines = bytearray()
    for y in range(height):
        scanlines.append(0)
        for x in range(width):
            r, g, b, a = (x * 97 + seed) % 256, (y * 43 + seed) % 256, (x * 7 + y * 15 + seed) % 256, ((x + y) % 2) * 255
            samples = {0: (r,), 2: (r, g, b), 4: (r, a), 6: (r, g, b, a)}[color]
            scanlines += (b''.join(struct.pack('>H', value * 257) for value in samples)
                          if depth == 16 else bytes(samples))
    header = struct.pack('>IIBBBBB', width, height, depth, color, 0, 0, 0)
    payload = b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', header) + chunk(b'IDAT', zlib.compress(scanlines)) + chunk(b'IEND', b'')
    return width, height, 32, payload


def icon(entries, cursor=False, hotspot=(3, 2)):
    parts = [pack('3H', 0, 2 if cursor else 1, len(entries))]
    offset = 6 + 16 * len(entries)
    for width, height, depth, payload in entries:
        a, b = hotspot if cursor else (1, depth)
        parts.append(pack('4B2H2I', width % 256, height % 256, 0, 0, a, b, len(payload), offset))
        offset += len(payload)
    return b''.join(parts + [entry[3] for entry in entries])


def examples(seed):
    width = 3 + seed % 11
    height = 2 + seed % 7
    for depth in (1, 2, 4, 8, 16, 24, 32):
        for top_down in (False, True):
            name = f'rgb{depth}-top{int(top_down)}'
            yield name, 0, bmp(width, height, depth, seed, top_down=top_down, alpha='mixed')
            yield f'dib-{name}', 1, icon([dib_icon(width, height, depth, seed, top_down=top_down, alpha='mixed')])
    for depth in (1, 4, 8, 24):
        yield f'core{depth}', 0, bmp(width, height, depth, seed, header=12)
    for depth, compression in ((4, 2), (8, 1), (16, 3), (32, 3)):
        for header in (40, 108):
            yield f'compression{depth}-header{header}', 0, bmp(width, height, depth, seed, header=header, compression=compression)
            yield f'dib-compression{depth}-header{header}', 1, icon([dib_icon(width, height, depth, seed, header=header, compression=compression)])
    for alpha in ('zero', 'binary', 'mixed', 'opaque'):
        yield f'alpha-{alpha}', 0, bmp(width, height, 32, seed, header=108, alpha=alpha)
        yield f'alpha-icon-{alpha}', 1, icon([dib_icon(width, height, 32, seed, alpha=alpha)])
    for color in (0, 2, 4, 6):
        for depth in (8, 16):
            yield f'png-{color}-{depth}', 1, icon([png_icon(width, height, seed, color, depth)])
    entries = [dib_icon(width, height, 8, seed), png_icon(width + 1, height + 2, seed), dib_icon(1, 1, 32, seed)]
    yield 'multi', 1, icon(entries)
    yield 'cursor-multi', 1, icon(entries, cursor=True, hotspot=(width - 1, height - 1))
    yield '256px', 1, icon([dib_icon(256, height, 24, seed)])


def partitions():
    for lane, seed in (('seen', 13), ('holdout', 83)):
        rng = random.Random(seed)
        for name, kind, data in examples(seed):
            yield lane, name, request(kind, data)
            cuts = (0, 2, 6, 22, 54, len(data) // 2, len(data) - 1)
            yield lane, f'{name}-chunks', request(kind, data, cuts)
            limit = rng.randrange(1, len(data))
            yield lane, f'{name}-short', request(kind, data[:limit], (limit // 2,))

    for index, path in enumerate(sorted(FIXTURES.glob('*/*'))):
        if not path.is_file():
            continue
        kind = int(path.suffix != '.bmp')
        data = path.read_bytes()
        lane = 'holdout' if index % 3 == 2 else 'seen'
        yield lane, 'fixture-' + path.parent.name + '-' + path.stem.lower(), request(kind, data, (6, 22, len(data) // 2))
