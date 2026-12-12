#!/usr/bin/env -S python3 -B
import hashlib
import os
import pathlib
import random
import struct
import sys

import corpus

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
import fuzzdriver


def seen_fonts() -> list[tuple[bytes, int, tuple[bytes, ...]]]:
    store = pathlib.Path(os.environ.get('MANGANESE_STORE', pathlib.Path.home() / '.local/share/manganese/store')) / 'sha256'
    digests = set(corpus.FONT_DIGESTS.values())
    fonts = {}
    for row in pathlib.Path('goldens.lock').read_text().splitlines():
        fields = row.split()
        if fields[:2] != ['glyph-outlines', 'seen']:
            continue
        record = (store / fields[3]).read_bytes()
        if hashlib.sha256(record).hexdigest() != fields[3] or len(record) != int(fields[4]):
            raise ValueError(f'incorrect seen artifact {fields[3]}')
        if len(record) < 10:
            continue
        font = record[10 + 8 * record[9]:]
        digest = hashlib.sha256(font).hexdigest()
        if digest in digests:
            designs = (b'wght',) if digest == corpus.FONT_DIGESTS['Distortable.ttf'] else ()
            fonts[digest] = (font, corpus.glyph_count(font), designs)
            digests.remove(digest)
            if not digests:
                return list(fonts.values())
    raise ValueError(f'missing seen fonts: {sorted(digests)}')


def main() -> None:
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)
    fonts = seen_fonts()

    def generate(_oracle: fuzzdriver.Peer) -> bytes:
        font, count, tags = rng.choice(fonts)
        glyph = rng.randrange(count + 2)
        mode = rng.randrange(6)
        pixels = rng.randrange(8, 2049) / 8
        axes = tuple((tag, rng.randrange(0, 33) / 16) for tag in tags)
        record = corpus.request(font, glyph, pixels, mode, axes)
        if rng.randrange(20) == 0:
            return record[:rng.randrange(10 + len(axes) * 8)]
        if rng.randrange(20) == 0:
            return record[:3] + struct.pack('>H', rng.randrange(1, 65536)) + record[5:]
        return record

    fuzzdriver.run('glyph-outlines', seed, cases, generate)


if __name__ == '__main__':
    main()
