#!/usr/bin/env -S python3 -B
import os
import pathlib
import random
import struct
import sys

from corpus import examples, request

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
import fuzzdriver


def main():
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)
    store = pathlib.Path(os.environ.get('MANGANESE_STORE', pathlib.Path.home() / '.local/share/manganese/store')) / 'sha256'
    records = []
    with pathlib.Path('goldens.lock').open() as lock:
        for row in lock:
            fields = row.split()
            if fields[:2] != ['bmp-ico', 'seen']:
                continue
            _, _, name, digest, _, _, _ = fields
            if name.endswith(('-chunks', '-short')):
                continue
            record = (store / digest).read_bytes()
            records.append((record[0], record[2 + 4 * record[1]:]))

    def generate(_oracle):
        if rng.randrange(4) == 0:
            kind, data = rng.choice(records)
        else:
            _, kind, data = rng.choice(list(examples(rng.randrange(256))))
        mode = rng.randrange(8)
        if mode < 2:
            data = data[:rng.randrange(len(data))]
        elif mode == 2:
            data += rng.randbytes(rng.randrange(24))
        elif mode == 3 and kind == 0:
            offset = struct.unpack_from('<I', data, 10)[0] if len(data) >= 14 else len(data)
            if offset < len(data):
                index = rng.randrange(offset, len(data))
                data = data[:index] + bytes([data[index] ^ (1 << rng.randrange(8))]) + data[index + 1:]
        elif mode == 4 and kind == 1 and len(data) >= 6:
            data = data[:2] + struct.pack('<H', rng.randrange(3, 256)) + data[4:]
        cuts = [rng.randrange(len(data) + 1) for _ in range(rng.randrange(5))]
        return request(kind, data, cuts)

    fuzzdriver.run('bmp-ico', seed, cases, generate)


if __name__ == '__main__':
    main()
