#!/usr/bin/env -S python3 -B
import pathlib
import random
import struct
import sys

from corpus import FIXTURES, request, collection

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
import fuzzdriver

seed, cases = fuzzdriver.budget()
rng = random.Random(seed)
samples = [
    ('latin', 'Latn', 'en', 'café ToAVofficeèÐ\u0301\u0308\u200c'),
    ('serif', 'Grek', 'el', 'ΑλφάβητοΣς\u0301\u0323'),
    ('arabic', 'Arab', 'ur', 'سلامپاکستانَُِء\u200c\u200d'),
    ('kannada', 'Knda', 'kn', 'ಕನ್ನಡಕೈಕ್ಷ್\u200d\u200c'),
    ('balinese', 'Bali', 'ban', 'ᬓ᭄ᬱ᬴ᬲ᭄ᬢᬶᬩᭂᬳᬶ'),
    ('variable', 'Latn', 'en', 'AVabcßoffice'),
    ('cff', 'Latn', 'en', 'abc'),
    ('vertical', 'Latn', 'en', 'abc'),
    ('aat', 'Latn', 'en', 'abcfi'),
]
specimens = [((FIXTURES / face).read_bytes(), script, language, chars)
             for face, script, language, chars in samples]
ttc = collection(specimens[0][0], specimens[1][0])
specimens.append((ttc, 'Latn', 'en', 'AVébcßoffice'))
emoji = (FIXTURES / 'emoji-subset').read_bytes()
specimens.append((emoji, 'Zyyy', 'en', '❤️❤︎🇺🇳1️⃣👍🏽👩‍💻'))


def mutate_font(font):
    if rng.randrange(3) == 0:
        return font[:rng.randrange(len(font))]
    mutant = bytearray(font)
    magic, tables = struct.unpack_from('>4sH', font)
    if magic != b'ttcf':
        layout = []
        for record in range(12, 12 + 16 * tables, 16):
            tag, _, offset, length = struct.unpack_from('>4sIII', font, record)
            if tag in (b'GSUB', b'GPOS', b'GDEF', b'cmap', b'fvar', b'HVAR', b'VVAR') and length:
                layout.append((offset, offset + length))
    else:
        layout = []
    for _ in range(rng.randint(1, 4)):
        start, end = rng.choice(layout) if layout and rng.randrange(4) else (0, len(font))
        offset = rng.randrange(start, end)
        mutant[offset] ^= 1 << rng.randrange(8)
    return mutant


def generate(_oracle):
    font, script, language, alphabet = rng.choice(specimens)
    direction = 1 if script == 'Arab' else 0
    if rng.randrange(3) == 0:
        direction = rng.randrange(4)
    text = ''.join(rng.choices(alphabet, k=rng.randrange(26)))
    if rng.randrange(6) == 0:
        text += chr(rng.choice([0, 0x20, 0x2067, 0x34f, 0x10ffff, 0xfffd]))
    feature = rng.choice(('liga', 'kern', 'calt', 'rlig', 'locl', 'vert'))
    length = len(text.encode())
    start = rng.randrange(length + 1)
    features = rng.choice([(), ((feature, rng.randrange(2)),),
                          ((feature, rng.randrange(2), start, rng.randrange(start, length + 1)),)])
    axes = ((rng.choice(('wght', 'wdth', 'opsz')), rng.uniform(-50, 1050)),) if rng.randrange(3) == 0 else ()
    index = rng.randrange(3) if font is ttc else 0
    if rng.randrange(5) == 0:
        font = mutate_font(font)
    data = request(font, text, direction, script, language, features, axes, index)
    if rng.randrange(15) == 0:
        return data[:rng.randrange(min(len(data), 64))]
    return data


fuzzdriver.run('shaping', seed, cases, generate)
