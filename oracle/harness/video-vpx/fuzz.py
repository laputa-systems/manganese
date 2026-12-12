#!/usr/bin/env -S python3 -B
import pathlib
import random

from corpus import STORE, Peer, packet_record, packets
import fuzzdriver


def main() -> None:
    seed, cases = fuzzdriver.budget()
    rng = random.Random(seed)
    seen = []
    for line in pathlib.Path('goldens.lock').read_text().splitlines():
        if line.startswith('video-vpx seen '):
            _, _, _, digest, *_ = line.split()
            data = (STORE / digest).read_bytes()
            try:
                coded = list(packets(data[1:]))
            except (ValueError, fuzzdriver.struct.error):
                continue
            seen.append((data[0], coded))

    def generate(_oracle: Peer) -> bytes:
        codec, coded = rng.choice(seen)
        choice = rng.randrange(6)
        if choice == 0:
            return bytes([codec]) + packet_record(rng.randbytes(rng.randint(1, 7)))
        if choice == 1:
            return bytes([codec]) + b''.join(map(packet_record, coded))[:-rng.randint(1, 4)]
        next_packets = coded[:rng.randint(1, len(coded))]
        if choice in (2, 3):
            packet = next_packets[-1]
            if choice == 2:
                packet = packet[:rng.randrange(len(packet))]
            elif len(packet) > 12:
                position = rng.randrange(12, len(packet))
                packet = packet[:position] + bytes([packet[position] ^ (1 << rng.randrange(8))]) + packet[position + 1:]
            next_packets[-1] = packet
        return bytes([codec]) + b''.join(map(packet_record, next_packets))

    fuzzdriver.run('video-vpx', seed, cases, generate)


if __name__ == '__main__':
    main()
