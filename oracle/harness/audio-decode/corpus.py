import hashlib
import io
import os
import pathlib
import random
import struct
import subprocess
import sys
import tempfile
import wave
from collections.abc import Iterator

ROOT = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/harness/media-demux'))
import mp3gen

FULL_LOCK = ROOT / 'boxes/audio-decode/full.lock'
SCRATCH = ROOT / '.work/tmp/audio-decode'
ORACLE = SCRATCH / 'oracle'
CANDIDATE = ROOT / '.work/tmp/target/x86_64-unknown-linux-musl/debug/audio-decode'
STORE = pathlib.Path(os.environ.get('MANGANESE_STORE', pathlib.Path.home() / '.local/share/manganese/store')) / 'sha256'
MEDIA = {
    'seen': (
        'flac-1ch-8-8000-576-4', 'flac-2ch-16-44100-4096-12',
        'flac-2ch-24-48000-4608-10', 'flac-6ch-16-48000-1024-15',
        'mp3-long-mpeg1-32k', 'mp3-long-mpeg25-8k', 'fixture-hit-mp3',
        'ogg-vorbis-0', 'ogg-opus-long',
    ),
    'holdout': (
        'flac-1ch-16-44100-4096-10', 'flac-2ch-16-48000-1152-14',
        'flac-2ch-24-96000-4096-11', 'flac-6ch-24-48000-4096-10',
        'mp3-long-mpeg1-32k', 'fixture-mozart-mp3',
        'ogg-vorbis-1', 'ogg-opus-6-16-2-312-1',
    ),
}


def load_blob(digest: str, size: int) -> bytes:
    blob = (STORE / digest).read_bytes()
    if len(blob) != size or hashlib.sha256(blob).hexdigest() != digest:
        raise ValueError(f'invalid blob {digest}')
    return blob


def media(lane: str) -> dict[str, bytes]:
    rows = {}
    with (ROOT / 'goldens.lock').open() as lock:
        for row in lock:
            fields = row.split()
            if len(fields) == 7 and fields[:2] == ['media-demux', lane]:
                rows[fields[2]] = fields[3:5]
    return {name: load_blob(rows[f'{lane}-{name}'][0], int(rows[f'{lane}-{name}'][1])) for name in MEDIA[lane]}


def request(codec: int, rate: int, channels: int, packets: list[bytes], extra: bytes = b'') -> bytes:
    return struct.pack('>BIII', codec, rate, channels, len(extra)) + extra + b''.join(
        struct.pack('>I', len(packet)) + packet for packet in packets)


def opus_head(channels: int) -> bytes:
    return b'OpusHead' + struct.pack('<BBHIhB', 1, channels, 0, 48000, 0, 0)


def opus_encode_request(channels: int, bitrate: int, frames: int, period: int, frame_size: int = 960) -> bytes:
    samples = [((index * (channel + 1)) % period - period // 2) / period
               for index in range(frames * frame_size) for channel in range(channels)]
    return struct.pack('>BII', 11, channels, bitrate) + struct.pack(f'>{len(samples)}f', *samples)


OPUS_FRAME_SIZES = {'silk': (960,), 'hybrid': (960, 480), 'celt': (960, 480, 240, 120)}


def opus_fixture(channels: int, mode: str, lane: str, frame_size: int = 960) -> list[bytes]:
    bitrates = {'silk': (8000, 12000), 'hybrid': (16000, 24000), 'celt': (64000, 96000)}
    if mode == 'hybrid' and frame_size == 480:
        bitrates[mode] = (20000, 20000)
    holdout = lane == 'holdout'
    record = opus_encode_request(channels, bitrates[mode][holdout], 5, 137 if holdout else 101, frame_size)
    return fixture_packets(record, channels, mode, frame_size, 5)


def fixture_packets(record: bytes, channels: int, mode: str, frame_size: int, count: int) -> list[bytes]:
    reply = subprocess.check_output(
        [ORACLE, '--opus-fixture', str(frame_size)], input=b'MGB1' + struct.pack('>I', len(record)) + record, timeout=20,
    )
    if len(reply) < 9 or reply[:4] != b'MGB1' or reply[8] != 1 or int.from_bytes(reply[4:8], 'big') != len(reply) - 8:
        raise ValueError('invalid Opus fixture reply')
    packets: list[bytes] = []
    cursor = 9
    shift = (120, 240, 480, 960).index(frame_size)
    configs = {'silk': (1, 9), 'hybrid': (10 + shift, 12 + shift), 'celt': (28 + shift,)}
    while cursor < len(reply):
        size = struct.unpack_from('>I', reply, cursor)[0]
        cursor += 4
        packet = reply[cursor:cursor + size]
        cursor += size
        if size <= 2 or size != len(packet):
            raise ValueError('invalid Opus fixture packet length')
        if packet[0] >> 3 not in configs[mode] or packet[0] & 7 != (channels - 1) << 2:
            raise ValueError(f'expected a {frame_size}-sample {mode} packet with {channels} encoded channels')
        packets.append(packet)
    if len(packets) != count:
        raise ValueError(f'expected {count} Opus packets, got {len(packets)}')
    return packets


def mp3_single_coefficient() -> bytes:
    side = mp3gen.side_info('2', mp3gen.MONO, [{'part2_3': 5, 'global_gain': 210}])
    # MPEG Layer III count1 table A codes (+1, 0, 0, 0) as 01110.
    return b''.join(mp3gen.stream(random.Random(118), 10, version='2', mode=mp3gen.MONO, side=side, body=b'\x70'))


def mp3_excerpt(data: bytes) -> bytes:
    record = packetize(data, 10)
    cursor = 13 + int.from_bytes(record[9:13], 'big')
    frames = bytearray()
    while cursor < len(record):
        size = struct.unpack_from('>I', record, cursor)[0]
        cursor += 4
        frames.extend(record[cursor:cursor + size])
        cursor += size
    return bytes(frames)


def pcm_bytes(codec: int, samples: int, rng: random.Random) -> bytes:
    if codec == 5:
        edges = (0.0, -0.0, -1.0, 1.0, -0.5, 0.5)
        return b''.join(struct.pack('<f', edges[index] if index < len(edges) else rng.uniform(-1, 1))
                        for index in range(samples))
    width = codec
    extrema = (0, (1 << (8 * width)) - 1, 1 << (8 * width - 1), (1 << (8 * width - 1)) - 1)
    return b''.join((extrema[index] if index < len(extrema) else rng.getrandbits(8 * width)).to_bytes(width, 'little')
                    for index in range(samples))


def wav(rate: int, channels: int, data: bytes) -> bytes:
    buffer = io.BytesIO()
    with wave.open(buffer, 'wb') as output:
        output.setparams((channels, 2, rate, 0, 'NONE', 'not compressed'))
        output.writeframes(data)
    return buffer.getvalue()


def packetize(data: bytes, limit: int) -> bytes:
    with tempfile.NamedTemporaryFile(dir=SCRATCH) as source:
        source.write(data)
        source.flush()
        return subprocess.check_output([ORACLE, '--packetize', source.name, str(limit)], timeout=20)


def aac(rate: int, channels: int, rng: random.Random) -> bytes:
    return subprocess.check_output([
        'ffmpeg', '-nostdin', '-hide_banner', '-loglevel', 'error', '-f', 'wav', '-i', 'pipe:0',
        '-c:a', 'aac', '-threads', '1', '-fflags', '+bitexact', '-flags:a', '+bitexact',
        '-movflags', '+frag_keyframe+empty_moov', '-f', 'mp4', 'pipe:1',
    ], input=wav(rate, channels, pcm_bytes(2, 3072 * channels, rng)), timeout=30)


def cases(lane: str, inputs: dict[str, bytes]) -> Iterator[tuple[str, bytes]]:
    rng = random.Random(132573 if lane == 'seen' else 972152)
    for codec in range(1, 6):
        for channels in (1, 2, 6):
            rate = rng.choice((8000, 22050, 44100, 48000, 96000))
            packets = [pcm_bytes(codec, channels * frames, rng) for frames in (29, 125, 7)]
            yield f'pcm-{codec}-{channels}', request(codec, rate, channels, packets)
    for name, data in inputs.items():
        yield name, packetize(data, 10)
    if lane == 'seen':
        yield 'mp3-single-coefficient', packetize(mp3_single_coefficient(), 10)
    for mode, sizes in OPUS_FRAME_SIZES.items():
        for size in sizes:
            for channels in (1, 2):
                packets = opus_fixture(channels, mode, lane, size)
                name = f'opus-{mode}-{channels}' + (f'-{size}' if size != 960 else '')
                yield name, request(9, 48000, channels, packets, opus_head(channels))
                packets[2] = packets[2][:1]
                yield name + '-loss', request(9, 48000, channels, packets, opus_head(channels))
    burst_rng = random.Random(39 if lane == 'seen' else 137)
    for mode, size, bitrate in [('hybrid', 480, 20000), ('celt', 120, 64000)]:
        samples = [burst_rng.uniform(-0.5, 0.5) if i % (6 * size) < 40 else 0.0 for i in range(20 * size)]
        encoded = struct.pack('>BII', 11, 2, bitrate) + struct.pack(f'>{len(samples)}f', *samples)
        packets = fixture_packets(encoded, 2, mode, size, 10)
        packets[3:6] = [packet[:1] for packet in packets[3:6]]
        yield f'opus-{mode}-burst-loss', request(9, 48000, 2, packets, opus_head(2))
    for channels in (1, 2):
        rate = 44100 if lane == 'seen' else 48000
        yield f'aac-lc-{channels}', packetize(aac(rate, channels, rng), 0)
        period = 131 if lane == 'seen' else 83
        yield f'encode-opus-{channels}', opus_encode_request(channels, 32_000 * channels, 3, period)
    valid = request(2, 48000, 1, [pcm_bytes(2, 16, rng)])
    for length in (1, 8, 15, len(valid) - 1):
        yield f'truncated-{length}', valid[:length] if lane == 'seen' else bytes([5]) + valid[1:length]
