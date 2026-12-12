#!/usr/bin/env -S python3 -B
import hashlib
import pathlib
import random
import struct

from fixtures import FONT_DIGESTS, STORE, collection, glyph_count, request
import fuzzdriver


def seen_fonts() -> list[tuple[bytes, int]]:
    expected = set(FONT_DIGESTS.values())
    fonts = {}
    for row in pathlib.Path('goldens.lock').read_text().splitlines():
        fields = row.split()
        if fields[:2] != ['font-subset', 'seen']:
            continue
        payload = (STORE / fields[3]).read_bytes()
        if hashlib.sha256(payload).hexdigest() != fields[3] or len(payload) != int(fields[4]):
            raise ValueError(f'bad seen blob {fields[3]}')
        if len(payload) < 7:
            continue
        _, _, glyphs, characters = struct.unpack_from('>BHHH', payload)
        font = payload[7 + 2 * glyphs + 4 * characters:]
        digest = hashlib.sha256(font).hexdigest()
        if digest in expected:
            fonts[digest] = (font, glyph_count(font))
            expected.remove(digest)
            if not expected:
                return list(fonts.values())
    raise ValueError(f'missing seen fixtures: {sorted(expected)}')


def main() -> None:
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)
    fonts = seen_fonts()
    first, second = fonts[0], fonts[-1]
    ttc = collection((first[0], second[0]))

    def generate(_oracle: fuzzdriver.Peer) -> bytes:
        font, count = rng.choice(fonts)
        index = 0
        if rng.randrange(8) == 0:
            index = rng.randrange(2)
            _, count = (first, second)[index]
            font = ttc
        glyphs = [rng.randrange(count + 1) for _ in range(rng.randrange(12))]
        characters: list[str | int] = [rng.choice('AxepfiéáÅàʃΩβЖ€—⁄√') for _ in range(rng.randrange(8))]
        if rng.randrange(32) == 0:
            index = rng.randrange(2, 65536)
        if rng.randrange(32) == 0:
            characters.append(rng.randrange(0xd800, 0xe000))
        payload = request(font, glyphs, characters, preserve=bool(rng.getrandbits(1)), index=index)
        if rng.randrange(32) == 0:
            return payload[:rng.randrange(7 + 2 * len(glyphs) + 4 * len(characters))]
        if rng.randrange(32) == 0:
            return request(b'\0' * rng.randrange(128), glyphs, characters)
        return payload

    fuzzdriver.run('font-subset', seed, cases, generate)


if __name__ == '__main__':
    main()
