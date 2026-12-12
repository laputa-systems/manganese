import pathlib
import struct

WORK = pathlib.Path('.work/tmp/shaping')
FIXTURES = WORK / 'fonts'
ORACLE = WORK / 'oracle'
CANDIDATE = pathlib.Path('.work/tmp/target/x86_64-unknown-linux-musl/debug/shaping')

SKIA = 'third_party/skia'
HB = 'third_party/harfbuzz/src/test'
FONTS = {
    'latin': f'{SKIA}/resources/fonts/Roboto-Regular.ttf',
    'serif': f'{SKIA}/modules/canvaskit/tests/assets/NotoSerif-Regular.ttf',
    'noto': f'{HB}/api/fonts/NotoSans-Bold.ttf',
    'arabic': f'{HB}/api/fonts/NotoNastaliqUrdu-Regular.ttf',
    'kannada': f'{HB}/shape/data/text-rendering-tests/fonts/NotoSansKannada-Regular.ttf',
    'balinese': f'{HB}/shape/data/text-rendering-tests/fonts/NotoSansBalinese-Regular.ttf',
    'variable': f'{SKIA}/modules/canvaskit/tests/assets/RobotoSlab-VariableFont_wght.ttf',
    'emoji': f'{SKIA}/modules/canvaskit/tests/assets/NotoColorEmoji.ttf',
    'cff': f'{HB}/api/fonts/SourceSansVariable-Roman.abc.ttf',
    'vertical': f'{HB}/api/fonts/SourceSerifVariable-Roman-VVAR.abc.ttf',
    'aat': f'{HB}/api/fonts/aat-feat.ttf',
}

# name, face, run, CSS/shape direction, ISO 15924 script, language, features, axes
ANCHOR = [
    ('office', 'latin', 'office affinity', 0, 'Latn', 'en', (), ()),
    ('office-no-liga', 'latin', 'office affinity', 0, 'Latn', 'en', (('liga', 0),), ()),
    ('kerning', 'serif', 'AVATAR To Wa', 0, 'Latn', 'en', (), ()),
    ('no-kerning', 'serif', 'AVATAR To Wa', 0, 'Latn', 'en', (('kern', 0),), ()),
    ('accent-composed', 'latin', 'café Ångström', 0, 'Latn', 'en', (), ()),
    ('accent-decomposed', 'latin', 'cafe\u0301 A\u030angstro\u0308m', 0, 'Latn', 'en', (), ()),
    ('greek', 'noto', 'Ελληνικά', 0, 'Grek', 'el', (), ()),
    ('cyrillic', 'noto', 'Кириллица', 0, 'Cyrl', 'ru', (), ()),
    ('serbian', 'noto', 'бгдпт', 0, 'Cyrl', 'sr', (), ()),
    ('arabic-joining', 'arabic', 'سلام', 1, 'Arab', 'ur', (), ()),
    ('arabic-marks', 'arabic', 'سَلَام', 1, 'Arab', 'ur', (), ()),
    ('arabic-zwnj', 'arabic', 'سل\u200cام', 1, 'Arab', 'ur', (), ()),
    ('kannada', 'kannada', 'ಕನ್ನಡ', 0, 'Knda', 'kn', (), ()),
    ('kannada-marks', 'kannada', 'ಕೈ ಕೀ', 0, 'Knda', 'kn', (), ()),
    ('balinese', 'balinese', 'ᬩᬮᬶ', 0, 'Bali', 'ban', (), ()),
    ('emoji-zwj', 'emoji', '👩\u200d💻', 0, 'Zyyy', 'en', (), ()),
    ('emoji-modifier', 'emoji', '👍🏽', 0, 'Zyyy', 'en', (), ()),
    ('variable-light', 'variable', 'Catalog', 0, 'Latn', 'en', (), (('wght', 100),)),
    ('variable-heavy', 'variable', 'Catalog', 0, 'Latn', 'en', (), (('wght', 900),)),
    ('cff', 'cff', 'abc', 0, 'Latn', 'en', (), (('wght', 389.34425354003906),)),
]


def load_fonts():
    return {name: (FIXTURES / name).read_bytes() for name in FONTS}


def request(font, text, direction=0, script='', language='', features=(), axes=(), index=0):
    locale = language.encode('ascii')
    run = text.encode()
    result = struct.pack('>IB4sI', index, direction, script.encode('ascii'), len(locale)) + locale
    result += struct.pack('>I', len(run)) + run
    result += bytes([len(features)])
    for name, value, *bounds in features:
        start, end = bounds or (0, 0xffffffff)
        result += struct.pack('>4sIII', name.encode('ascii'), value, start, end)
    result += bytes([len(axes)])
    for name, value in axes:
        result += struct.pack('>4sf', name.encode('ascii'), value)
    return result + struct.pack('>I', len(font)) + font


def glyph_run(reply):
    if not reply or reply[0] != 0:
        raise ValueError(f'shaping error: {reply.hex()}')
    upem, count = struct.unpack_from('>HI', reply, 1)
    glyphs = list(struct.iter_unpack('>IIiiiiIIII', reply[7:]))
    if count != len(glyphs):
        raise ValueError('invalid glyph count')
    return upem, glyphs


def collection(*fonts):
    base = 12 + 4 * len(fonts)
    offsets = []
    faces = []
    for font in fonts:
        face = bytearray(font)
        for index in range(struct.unpack_from('>H', font, 4)[0]):
            record = 12 + 16 * index
            offset = struct.unpack_from('>I', font, record + 8)[0]
            struct.pack_into('>I', face, record + 8, offset + base)
        offsets.append(base)
        face.extend(bytes(-len(face) % 4))
        faces.append(face)
        base += len(face)
    return struct.pack(f'>4sII{len(fonts)}I', b'ttcf', 0x10000, len(fonts), *offsets) + b''.join(faces)


def records(fonts):
    for name, font, text, direction, script, language, features, axes in ANCHOR:
        yield 'seen', name, request(fonts[font], text, direction, script, language, features, axes)

    for font, script, language, samples in (
        ('latin', 'Latn', 'en', ('fi ffi ffl', 'AV To', 'é\u0323', 'ſt', '🦄', '')),
        ('serif', 'Latn', 'tr', ('office', 'Iİıi', 'A\u034fV', 's\u0307', 'o\u0308\u0301', 'a\u00a0b')),
        ('arabic', 'Arab', 'ur', ('پاکستان', 'لَا', 'لا', 'س\u200dلام', 'سـلام', 'نستعلیق')),
        ('kannada', 'Knda', 'kn', ('ಕ್ಷ', 'ಕ್ರಮ', 'ಓಂ', 'ಶ್ರೀ', 'ಧ್ವನಿ', 'ಕ್')),
        ('balinese', 'Bali', 'ban', ('ᬩᬮᬶ', 'ᬓ᭄ᬱ', 'ᬓᬶ', 'ᬩᭂ', 'ᬲ᭄ᬢᬶ', 'ᬳᬶ')),
        ('emoji', 'Zyyy', 'en', ('❤️', '❤︎', '🏳️\u200d🌈', '1️⃣', '🇺🇳', '👨‍👩‍👧‍👦')),
    ):
        for index, sample in enumerate(samples):
            lane = 'seen' if index % 2 == 0 else 'holdout'
            direction = int(font == 'arabic')
            yield lane, f'{font}-text-{index}', request(fonts[font], sample, direction, script, language)
            yield lane, f'{font}-explicit-{index}', request(
                fonts[font], sample, direction, script, language, (('liga', 0, 1, len(sample.encode())),)
            )

    for font in ('variable', 'cff', 'vertical'):
        for index, weight in enumerate((100, 250, 400, 525, 700, 900, -10, 1200)):
            direction = 2 + index % 2 if font == 'vertical' else 0
            yield ('seen' if index % 2 == 0 else 'holdout'), f'{font}-weight-{index}', request(
                fonts[font], 'abc', direction, 'Latn', 'en', axes=(('wght', weight),)
            )

    for index, direction in enumerate(range(4)):
        yield ('seen' if index % 2 == 0 else 'holdout'), f'aat-{index}', request(fonts['aat'], 'abcfi', direction)
    ttc = collection(fonts['latin'], fonts['serif'])
    for index in range(3):
        yield 'seen', f'ttc-face-{index}', request(ttc, 'office AV', index=index)
        yield 'holdout', f'ttc-face-{index}-accented', request(ttc, 'café AV', index=index)
    yield 'holdout', 'single-face-one', request(fonts['cff'], 'abc', index=1)
    yield 'seen', 'non-finite-axis', request(fonts['variable'], 'abc', axes=(('wght', float('nan')),))
    yield 'seen', 'invalid-wire', b''
    yield 'holdout', 'invalid-trailing-wire', request(b'', '') + b'x'
    for index, size in enumerate((0, 3, 12, 40, 128, 500, 2000, 8000)):
        yield ('seen' if index % 2 == 0 else 'holdout'), f'truncated-{size}', request(fonts['latin'][:size], 'office')
