import hashlib
import pathlib
import struct
from collections.abc import Iterator, Mapping

SCRATCH = pathlib.Path('.work/tmp/glyph-outlines')
FONT_DIGESTS = {
    'ahem.ttf': 'f0a92cd0cc45735591c9b5b1fa8aecd5194e8dc518895ca22af94a46c23550dc',
    'DejaVuSans.subset.ttf': 'd6ddfa7bd141484d48f8735ebf14b8bcbe3d3526ce0b8afcd4aa763267c9321b',
    'Distortable.ttf': '4784320c43ca2fafca028350ea320de6fa731267a5d8ba015d4f62c5f27f9f55',
    'Roboto-Regular.ttf': '466989fd178ca6ed13641893b7003e5d6ec36e42c2a816dee71f87b775ea097f',
}


def load_fonts() -> dict[str, bytes]:
    fonts = {}
    for name, digest in FONT_DIGESTS.items():
        data = (SCRATCH / 'fonts' / name).read_bytes()
        if hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f'unexpected source fixture {name}')
        fonts[name] = data
    return fonts


def table(font: bytes, tag: bytes) -> bytes:
    count = struct.unpack_from('>H', font, 4)[0]
    for entry in range(count):
        name, _checksum, offset, length = struct.unpack_from('>4sIII', font, 12 + entry * 16)
        if name == tag:
            return font[offset:offset + length]
    raise ValueError(f'missing font table {tag!r}')


def glyph_count(font: bytes) -> int:
    return struct.unpack_from('>H', table(font, b'maxp'), 4)[0]


def glyph_for(font: bytes, character: str) -> int:
    cmap = table(font, b'cmap')
    for index in range(struct.unpack_from('>H', cmap, 2)[0]):
        platform, encoding, offset = struct.unpack_from('>HHI', cmap, 4 + 8 * index)
        if (platform == 0 or (platform, encoding) == (3, 1)) and cmap[offset:offset + 2] == b'\0\4':
            break
    else:
        raise ValueError('fixture has no Unicode format 4 cmap')
    count = struct.unpack_from('>H', cmap, offset + 6)[0] // 2
    tails = offset + 14
    starts = tails + 2 * count + 2
    deltas = starts + 2 * count
    ranges = deltas + 2 * count
    code = ord(character)
    for index in range(count):
        end = struct.unpack_from('>H', cmap, tails + index * 2)[0]
        start = struct.unpack_from('>H', cmap, starts + index * 2)[0]
        if start <= code <= end:
            delta = struct.unpack_from('>h', cmap, deltas + index * 2)[0]
            address = ranges + index * 2
            relative = struct.unpack_from('>H', cmap, address)[0]
            if relative == 0:
                return (code + delta) & 0xffff
            glyph = struct.unpack_from('>H', cmap, address + relative + 2 * (code - start))[0]
            return (glyph + delta) & 0xffff if glyph else 0
    raise ValueError(f'fixture does not map {character!r}')


def request(font: bytes, glyph: int, pixels: float, mode: int = 0,
            axes: tuple[tuple[bytes, float], ...] = (), index: int = 0) -> bytes:
    coordinates = b''.join(struct.pack('>4sf', tag, value) for tag, value in axes)
    return struct.pack('>BHHfB', mode, glyph, index, pixels, len(axes)) + coordinates + font


def collection(fonts: tuple[bytes, bytes]) -> bytes:
    output = bytearray(struct.pack('>4sIIII', b'ttcf', 0x00010000, 2, 0, 0))
    for index, font in enumerate(fonts):
        start = len(output)
        struct.pack_into('>I', output, 12 + index * 4, start)
        output.extend(font)
        tables = struct.unpack_from('>H', font, 4)[0]
        for entry in range(tables):
            address = start + 12 + 16 * entry + 8
            relative = struct.unpack_from('>I', output, address)[0]
            struct.pack_into('>I', output, address, start + relative)
        output.extend(b'\0' * (-len(output) % 4))
    return bytes(output)


def cases(fonts: Mapping[str, bytes]) -> Iterator[tuple[str, str, bytes]]:
    for fixture, font in fonts.items():
        name = fixture.removesuffix('.ttf').lower().replace('.', '-')
        count = glyph_count(font)
        seen = sorted({0, 1, count // 3, 2 * count // 3, count - 1})
        holdout = sorted(set(range(min(count, 8))) - set(seen)) or [1]
        seen_sizes = (7, 11.75, 20, 64.125)
        holdout_sizes = (9.5, 23.125, 72.75)
        for lane, glyphs, sizes in (('seen', seen, seen_sizes), ('holdout', holdout, holdout_sizes)):
            for glyph in glyphs:
                for size_index, pixels in enumerate(sizes):
                    for mode in range(6):
                        axes = ((b'wght', (0.75, 1.0, 1.5, 1.25)[size_index]),) if name == 'distortable' else ()
                        key = f'{name}-{glyph}-{pixels:g}-{mode}'.replace('.', '-')
                        yield lane, key, request(font, glyph, pixels, mode, axes)
        yield 'seen', f'{name}-bad-face', request(font, 0, 12, index=1)
        yield 'holdout', f'{name}-bad-glyph', request(font, count, 15)
    first, second = fonts['ahem.ttf'], fonts['Roboto-Regular.ttf']
    ttc = collection((first, second))
    for index, font in enumerate((first, second)):
        for lane, character in (('seen', 'A'), ('holdout', 'p')):
            for mode in range(6):
                glyph = glyph_for(font, character)
                yield lane, f'collection-{index}-{character.lower()}-{mode}', request(ttc, glyph, 15.5, mode, index=index)
    yield 'holdout', 'collection-bad-face', request(ttc, 1, 12, index=2)
    yield 'seen', 'empty-record', b''
    yield 'seen', 'bad-mode', request(b'', 0, 12, mode=6)
    yield 'holdout', 'missing-axis', request(b'', 0, 12, axes=((b'wght', 1.0),))[:-1]
    yield 'holdout', 'invalid-size', request(b'', 0, float('inf'))


def decode_response(data: bytes) -> tuple[float, float, float, list[list[int | float]]]:
    if len(data) < 23 or data[0] != 1:
        raise ValueError(f'glyph draw failed with {data.hex()}')
    linear, _adjusted, ascent, descent, _leading = struct.unpack_from('>5f', data, 3)
    counts = {0: 1, 1: 1, 2: 2, 4: 3, 5: 0}
    segments = []
    start = 23
    while start < len(data):
        verb = data[start]
        count = counts[verb] * 2
        segments.append([verb, *struct.unpack_from(f'>{count}f', data, start + 1)])
        start += 1 + count * 4
    return linear, ascent, -descent, segments
