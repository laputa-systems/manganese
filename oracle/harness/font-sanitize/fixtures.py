import hashlib
import pathlib
import struct
import sys
import zlib
from collections.abc import Iterator, Mapping

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / 'glyph-outlines'))
from corpus import collection

SCRATCH = pathlib.Path('.work/tmp/font-sanitize')
CANDIDATE = '.work/tmp/target/x86_64-unknown-linux-musl/debug/font-sanitize'
FONT_DIGESTS = {
    'ahem.ttf': 'f0a92cd0cc45735591c9b5b1fa8aecd5194e8dc518895ca22af94a46c23550dc',
    'DejaVuSans.subset.ttf': 'd6ddfa7bd141484d48f8735ebf14b8bcbe3d3526ce0b8afcd4aa763267c9321b',
    'Distortable.ttf': '4784320c43ca2fafca028350ea320de6fa731267a5d8ba015d4f62c5f27f9f55',
    'Roboto-Regular.ttf': '466989fd178ca6ed13641893b7003e5d6ec36e42c2a816dee71f87b775ea097f',
    'SpiderSymbol.ttf': 'a182f982c53aa0b6f651e4f3f8f18a456d4f8528991a383767aa103375a99fa7',
    'SpiderSymbol.woff': '3715c5d8a18a01a71360673a607d4e0b3028f1a8567ceeca3dcd08b388209896',
    'SpiderSymbol.woff2': '8b20041efab1adbeeedb61a3fa85548ceea9f3f70ad30aa3091daaf6763b2b5b',
    'planetcolr.ttf': 'd0483e1209897000e63b60a9bca9d13f1135842717d8881b54471b3827c44bf2',
}


def load_fonts() -> dict[str, bytes]:
    fonts = {}
    for name, digest in FONT_DIGESTS.items():
        font = (SCRATCH / 'fonts' / name).read_bytes()
        if hashlib.sha256(font).hexdigest() != digest:
            raise ValueError(f'unexpected source fixture {name}')
        fonts[name] = font
    return fonts


def request(font: bytes, index: int = 0, mode: int = 0) -> bytes:
    return struct.pack('>BI', mode, index) + font


def woff(font: bytes) -> bytes:
    count = struct.unpack_from('>H', font, 4)[0]
    directory = bytearray()
    tables = bytearray()
    sfnt_size = 12 + 16 * count
    for i in range(count):
        tag, checksum, offset, length = struct.unpack_from('>4sIII', font, 12 + i * 16)
        data = font[offset:offset + length]
        compressed = zlib.compress(data, level=6)
        payload = compressed if len(compressed) < length else data
        directory.extend(struct.pack('>4sIIII', tag, 44 + 20 * count + len(tables), len(payload),
                                     length, checksum))
        tables.extend(payload)
        tables.extend(b'\0' * (-len(payload) % 4))
        sfnt_size += (length + 3) & ~3
    header = struct.pack('>4s4sIHHIHHIIIII', b'wOFF', font[:4], 44 + len(directory) + len(tables),
                         count, 0, sfnt_size, 1, 0, 0, 0, 0, 0, 0)
    return header + directory + tables


def edit(font: bytes, offset: int, replacement: bytes) -> bytes:
    return font[:offset] + replacement + font[offset + len(replacement):]


def cases(fonts: Mapping[str, bytes]) -> Iterator[tuple[str, str, bytes]]:
    seen = {
        'ahem': fonts['ahem.ttf'],
        'variable': fonts['Distortable.ttf'],
        'spider-sfnt': fonts['SpiderSymbol.ttf'],
        'spider-woff': fonts['SpiderSymbol.woff'],
        'spider-woff2': fonts['SpiderSymbol.woff2'],
        'ttc': collection((fonts['ahem.ttf'], fonts['Distortable.ttf'])),
    }
    holdout = {
        'dejavu': fonts['DejaVuSans.subset.ttf'],
        'roboto': fonts['Roboto-Regular.ttf'],
        'color': fonts['planetcolr.ttf'],
        'roboto-woff': woff(fonts['Roboto-Regular.ttf']),
        'ttc-other-order': collection((fonts['Roboto-Regular.ttf'], fonts['DejaVuSans.subset.ttf'])),
    }
    yield 'seen', 'empty-record', b''
    yield 'holdout', 'short-record', b'\0\0\0'
    for lane, group in (('seen', seen), ('holdout', holdout)):
        short_header = 11 if lane == 'seen' else 10
        for name, font in group.items():
            yield lane, name, request(font)
            if font.startswith(b'ttcf'):
                yield lane, f'{name}-face-1', request(font, 1)
                yield lane, f'{name}-missing-face', request(font, 2)
            else:
                yield lane, f'{name}-missing-face', request(font, 1)
            yield lane, f'{name}-bad-signature', request(edit(font, 0, b'bad!'))
            yield lane, f'{name}-short-header', request(font[:short_header])
            yield lane, f'{name}-half-file', request(font[:len(font) // 2])
            if font.startswith((b'wOFF', b'wOF2')):
                yield lane, f'{name}-bad-length', request(edit(font, 8, b'\0\0\0\0'))
                yield lane, f'{name}-bad-decoded-length', request(edit(font, 16, b'\xff' * 4))
            else:
                yield lane, f'{name}-bad-directory', request(edit(font, 12, b'\xff' * 4))
