#!/usr/bin/env -S python3 -B
import pathlib
import random
import sys

from mask_cases import collection, glyph_count, load_fonts, request

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
import fuzzdriver


def main() -> None:
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)
    fonts = load_fonts()
    instances = [(data, glyph_count(data), 0, name == 'Distortable.ttf')
                 for name, data in fonts.items()]
    faces = (fonts['ahem.ttf'], fonts['Roboto-Regular.ttf'])
    combined = collection(faces)
    instances.extend((combined, glyph_count(face), index, False)
                     for index, face in enumerate(faces))

    def generate(_oracle: fuzzdriver.Peer) -> bytes:
        font, count, face, variable = rng.choice(instances)
        axes = ((b'wght', rng.randrange(8, 29) / 16),) if variable else ()
        record = request(font, rng.randrange(count + 2), rng.randrange(8, 2049) / 8,
                         rng.randrange(2), rng.randrange(4), rng.randrange(4),
                         rng.randrange(4), axes, face)
        if rng.randrange(20) == 0:
            return record[:rng.randrange(13 + 8 * len(axes))]
        if rng.randrange(20) == 0:
            return record[:6] + b'\xff\xff' + record[8:]
        return record

    fuzzdriver.run('glyph-masks', seed, cases, generate)


if __name__ == '__main__':
    main()
