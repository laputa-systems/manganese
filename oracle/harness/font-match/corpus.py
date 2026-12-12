import pathlib
import struct
from collections.abc import Iterator

ROOT = pathlib.Path(__file__).resolve().parents[3]
ORACLE = ROOT / '.work/tmp/font-match/oracle'
CANDIDATE = ROOT / '.work/tmp/target/x86_64-unknown-linux-musl/debug/font-match'

SEEN_FAMILIES = (
    '', 'sans', 'sans-serif', 'serif', 'monospace', 'system-ui', 'math', 'emoji',
    'Noto Sans', 'Noto Serif', 'Noto Sans Mono', 'Noto Serif Display',
    'Noto Sans Math', 'Noto Sans Symbols', 'Noto Sans Symbols2',
    'Arial', 'Helvetica', 'Times New Roman', 'Courier New', 'Family unavailable',
)
SEEN_SCALARS = (
    'A', 'é', 'Ʃ', 'ϑ', 'Я', 'א', 'م', 'क', 'ก', '日', '한', 'あ',
    '😀', '👪', '♥', '∑', '∫', '⟰', '⭑', '𝔸', '🜁', '߷', '\ufffd', '\x00',
)
SEEN_LANGS = ('', 'en', 'en-US', 'ja', 'zh-CN', 'ko', 'ar', 'und-zsye', 'und-zmth', 'ru')


def family(name: str, weight: int = 400, slant: int = 0) -> bytes:
    return struct.pack('>BBBH', 0, 0, slant, weight) + name.encode('ascii')


def fallback(code: str | int, locale: str = '') -> bytes:
    return struct.pack('>BI', 1, ord(code) if isinstance(code, str) else code) + locale.encode('ascii')


def face_name(response: bytes) -> str | None:
    if response == b'\0':
        return None
    if len(response) < 6 or response[:5] != b'\x01\0\0\0\0':
        raise ValueError(f'invalid face identity: {response!r}')
    return response[5:].decode('ascii')


def cases() -> Iterator[tuple[str, str, bytes]]:
    for index, name in enumerate(SEEN_FAMILIES):
        for weight, slant in ((400, 0), (700, 0), (400, 1), (700, 1), (600, 2)):
            yield 'seen', f'family-{index}-{weight}-{slant}', family(name, weight, slant)
    for index, name in enumerate(SEEN_FAMILIES):
        for weight, slant in ((100, 0), (586, 1), (900, 2)):
            yield 'holdout', f'family-{index}-{weight}-{slant}', family(name, weight, slant)
    for index, name in enumerate(('nOtO sAnS', 'NotoSans', 'Noto Sans Symbols ExtraLight',
                                  'Courier', 'Verdana', 'ui-monospace', 'fantasy', 'cursive', 'Noto Color Emoji')):
        for weight in (350, 800):
            yield 'holdout', f'alias-{index}-{weight}', family(name, weight)
    for index, scalar in enumerate(SEEN_SCALARS):
        for locale_index, locale in enumerate(('', SEEN_LANGS[1 + index % (len(SEEN_LANGS) - 1)])):
            yield 'seen', f'scalar-{ord(scalar):x}-{locale_index}', fallback(scalar, locale)
    for index, scalar in enumerate(('Ł', 'ω', 'Ж', 'ם', 'ش', 'ळ', 'ข', '汉', '語', '한', '😃',
                                     '𠀋', '⌚', '⚙', '☃', '🦄', '∬', '⊔', '𝒜', '⠿', '🜙', '\U0010ffff')):
        for locale_index, locale in enumerate(('fr-CA', ('el', 'he', 'fa', 'ja-JP', 'zh-TW')[index % 5])):
            yield 'holdout', f'held-scalar-{ord(scalar):x}-{locale_index}', fallback(scalar, locale)
    yield 'seen', 'short-family', family('')[:3]
    yield 'seen', 'invalid-style', family('sans-serif', slant=3)
    yield 'holdout', 'invalid-weight', family('serif', 0)
    yield 'holdout', 'invalid-scalar', fallback(0xd800, 'ja')
