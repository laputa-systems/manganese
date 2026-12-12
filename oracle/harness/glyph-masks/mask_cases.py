import hashlib
import pathlib
import struct
import sys
from collections.abc import Iterator, Mapping

SCRATCH = pathlib.Path('.work/tmp/glyph-masks')
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / 'glyph-outlines'))
from corpus import FONT_DIGESTS, collection, glyph_count, glyph_for


def load_fonts() -> dict[str, bytes]:
    fonts = {}
    for name, expected in FONT_DIGESTS.items():
        data = (SCRATCH / 'fonts' / name).read_bytes()
        if hashlib.sha256(data).hexdigest() != expected:
            raise ValueError(f'unexpected frozen source font {name}')
        fonts[name] = data
    return fonts


def request(font: bytes, glyph: int, size: float, style: int, hinting: int = 0,
            x: int = 0, y: int = 0, axes: tuple[tuple[bytes, float], ...] = (),
            face: int = 0) -> bytes:
    return (struct.pack('>BBBBHHfB', style, hinting, x, y, glyph, face, size, len(axes))
            + b''.join(struct.pack('>4sf', tag, value) for tag, value in axes)
            + font)


def cases(fonts: Mapping[str, bytes]) -> Iterator[tuple[str, str, bytes]]:
    characters_by_font = {
        'ahem.ttf': ('Aax ', 'opH'),
        'DejaVuSans.subset.ttf': ('ax', 'H'),
        'Distortable.ttf': ('ab', 'c'),
        'Roboto-Regular.ttf': ('Aax ', 'opH'),
    }
    for font_name, font in fonts.items():
        name = font_name.removesuffix('.ttf').lower().replace('.', '-')
        primary, regression = characters_by_font[font_name]
        for characters, sizes, positions in (
            (primary, (12, 19.75, 32), ((0, 0), (1, 2), (3, 0))),
            (regression, (9.5, 23, 64.125), ((0, 3), (2, 1), (3, 3))),
        ):
            for character in characters:
                glyph = glyph_for(font, character)
                for size_index, (size, (x, y)) in enumerate(zip(sizes, positions, strict=True)):
                    axes = ((b'wght', (0.75, 1.0, 1.5)[size_index]),) if name == 'distortable' else ()
                    for style in range(2):
                        for hinting in (0, 1, 2, 3):
                            key = f'{name}-{ord(character)}-{size_index}-{style}-{hinting}'
                            yield 'seen', key, request(font, glyph, size, style, hinting, x, y, axes)

    ahem = fonts['ahem.ttf']
    roboto = fonts['Roboto-Regular.ttf']
    ttc = collection((ahem, roboto))
    for face, font in enumerate((ahem, roboto)):
        for character, size in (('A', 16), ('a', 21.5)):
            for style in range(2):
                yield 'seen', f'collection-{face}-{ord(character)}-{style}', request(
                    ttc, glyph_for(font, character), size, style, 2, 2, 0, face=face)
    yield 'seen', 'empty-record', b''
    yield 'seen', 'invalid-face', request(ttc, 0, 16, 1, face=2)
    yield 'seen', 'invalid-glyph', request(roboto, glyph_count(roboto), 16, 0)
    yield 'seen', 'invalid-offset', request(roboto, 0, 16, 1, x=4)
    yield 'seen', 'invalid-size', request(roboto, 0, float('inf'), 1)

    for font_name, font in fonts.items():
        name = font_name.removesuffix('.ttf').lower().replace('.', '-')
        count = glyph_count(font)
        glyphs = sorted({0, 1, count // 4, count // 2, 3 * count // 4, count - 1})
        for glyph in glyphs:
            for index, (size, x, y) in enumerate(((6.875, 1, 3), (48.5, 2, 2), (131.25, 3, 1))):
                axes = ((b'wght', (0.55, 1.7, 1.1)[index]),) if name == 'distortable' else ()
                for style in range(2):
                    for hinting in (0, 1, 2, 3):
                        yield 'holdout', f'{name}-reserve-{glyph}-{index}-{style}-{hinting}', request(
                            font, glyph, size, style, hinting, x, y, axes)
    yield 'holdout', 'invalid-font', request(b'not an sfnt', 0, 12, 1)
    yield 'holdout', 'invalid-variation', request(roboto, 0, 12, 1, axes=((b'wght', float('nan')),))
