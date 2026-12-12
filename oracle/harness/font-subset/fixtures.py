import hashlib
import os
import pathlib
import struct
import sys
from collections.abc import Iterator, Mapping, Sequence

ROOT = pathlib.Path(__file__).resolve().parents[3]
SCRATCH = ROOT / '.work/tmp/font-subset'
ORACLE = SCRATCH / 'oracle'
CANDIDATE = ROOT / '.work/tmp/target/x86_64-unknown-linux-musl/debug/font-subset'
STORE = pathlib.Path(os.environ.get('MANGANESE_STORE', pathlib.Path.home() / '.local/share/manganese/store')) / 'sha256'

sys.path[:0] = [str(ROOT / 'oracle/harness/glyph-outlines'), str(ROOT / 'oracle/harness')]
from corpus import FONT_DIGESTS as FONT_DIGESTS, collection as collection, glyph_count as glyph_count, glyph_for


def load_fonts() -> dict[str, bytes]:
    fonts = {}
    for name, digest in FONT_DIGESTS.items():
        data = (SCRATCH / 'fonts' / name).read_bytes()
        if hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f'unexpected source fixture {name}')
        fonts[name] = data
    return fonts


def request(font: bytes, glyphs: Sequence[int] = (), characters: Sequence[str | int] = (), *,
            preserve: bool = False, index: int = 0) -> bytes:
    codepoints = [ord(character) if isinstance(character, str) else character for character in characters]
    return (
        struct.pack('>BHHH', preserve, index, len(glyphs), len(codepoints))
        + struct.pack(f'>{len(glyphs)}H', *glyphs)
        + struct.pack(f'>{len(codepoints)}I', *codepoints)
        + font
    )


def selections(fonts: Mapping[str, bytes]) -> Iterator[tuple[str, str, bytes]]:
    for fixture, font in fonts.items():
        name = fixture.removesuffix('.ttf').lower().replace('.', '-')
        count = glyph_count(font)
        for preserve in (False, True):
            mode = 'preserve' if preserve else 'compact'
            for index, glyphs in enumerate(((0,), (1,), (2,), (count // 5,), (count // 2,),
                                           (count - 1,), (5, 2, 5), (count // 3, 0, 1))):
                yield 'seen', f'{name}-{mode}-g{index}', request(font, glyphs, preserve=preserve)
            for index, glyphs in enumerate(((3,), (count // 4,), (count - 2,), (1, 7, 3),
                                            (0, count - 1, count // 3), (4, 9, 10))):
                yield 'holdout', f'{name}-{mode}-g{index}', request(font, glyphs, preserve=preserve)
            for lane, selections in (('seen', ('Ax', 'ah', 'fi', 'é', 'éÅa', 'Ω€', ' 😀')),
                                     ('holdout', ('AZ', 'ox', 'éf', 'Àï', 'éβz', '🜁\u0378'))):
                for index, characters in enumerate(selections):
                    yield lane, f'{name}-{mode}-u{index}', request(
                        font, (index,), characters, preserve=preserve)
        yield 'seen', f'{name}-empty-selection', request(font)
        yield 'holdout', f'{name}-bad-glyph', request(font, (count,))
        yield 'holdout', f'{name}-bad-face', request(font, (1,), index=1)
        yield 'holdout', f'{name}-bad-scalar', request(font, characters=(0xd800,))
    ahem, roboto = fonts['ahem.ttf'], fonts['Roboto-Regular.ttf']
    ttc = collection((ahem, roboto))
    for index, font in enumerate((ahem, roboto)):
        for preserve in (False, True):
            for lane, characters in (('seen', 'Af'), ('holdout', 'px')):
                glyph = glyph_for(font, characters[-1])
                yield lane, f'collection-{index}-{int(preserve)}-{lane}', request(
                    ttc, (glyph,), characters, preserve=preserve, index=index)
    yield 'holdout', 'invalid-collection-face', request(ttc, (1,), index=2)
    yield 'seen', 'empty-record', b''
    yield 'seen', 'missing-font', request(b'', (1,))
    yield 'holdout', 'invalid-font', request(b'not a font', (1,))
    yield 'holdout', 'missing-selection', b'\0\0\0\0\1\0\1\0\1'


def cases(fonts: Mapping[str, bytes]) -> Iterator[tuple[str, str, bytes]]:
    used = set()
    records = list(selections(fonts))
    for lane in ('seen', 'holdout'):
        for kind, name, payload in records:
            if kind == lane and payload not in used:
                used.add(payload)
                yield lane, f'{lane}-{name}', payload
