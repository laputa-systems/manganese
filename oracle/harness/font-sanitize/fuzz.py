#!/usr/bin/env -S python3 -B
import hashlib
import os
import pathlib
import random
import struct
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
import fuzzdriver


def seeds() -> list[bytes]:
    home_store = pathlib.Path.home() / '.local/share/manganese/store'
    store = pathlib.Path(os.environ.get('MANGANESE_STORE', home_store)) / 'sha256'
    accepted = hashlib.sha256(b'\1').hexdigest()
    records = []
    for line in pathlib.Path('goldens.lock').read_text().splitlines():
        fields = line.split()
        if fields[:2] != ['font-sanitize', 'seen']:
            continue
        _box, _lane, _name, digest, size, output, _output_size = fields
        if output != accepted:
            continue
        record = (store / digest).read_bytes()
        if len(record) != int(size) or hashlib.sha256(record).hexdigest() != digest:
            raise ValueError(f'incorrect seen artifact {digest}')
        records.append(record)
    if not records:
        raise ValueError('missing accepted seen seeds')
    return records


def main() -> None:
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)
    records = seeds()

    def generate(_oracle: fuzzdriver.Peer) -> bytes:
        original = rng.choice(records)
        operation = rng.randrange(7)
        if operation == 0:
            return original
        if operation == 1:
            return original[:rng.randrange(len(original))]
        if operation == 2:
            return struct.pack('>BI', 0, rng.randrange(5)) + original[5:]
        mutated = bytearray(original)
        end = min(len(mutated), 125) if operation in (3, 4) else len(mutated)
        for _ in range(1 if operation != 6 else rng.randint(2, 4)):
            offset = rng.randrange(5, end)
            mutated[offset] ^= 1 << rng.randrange(8)
        return bytes(mutated)

    fuzzdriver.run('font-sanitize', seed, cases, generate)


if __name__ == '__main__':
    main()
