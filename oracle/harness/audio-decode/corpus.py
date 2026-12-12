import hashlib
import io
import os
import pathlib
import random
import struct
import subprocess
import tempfile
import wave
from collections.abc import Iterator

ROOT = pathlib.Path(__file__).resolve().parents[3]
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


def opus_encode_request(channels: int, bitrate: int, frames: int, period: int) -> bytes:
    samples = [((index * (channel + 1)) % period - period // 2) / period
               for index in range(frames * 960) for channel in range(channels)]
    return struct.pack('>BII', 11, channels, bitrate) + struct.pack(f'>{len(samples)}f', *samples)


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
    for channels in (1, 2):
        rate = 44100 if lane == 'seen' else 48000
        yield f'aac-lc-{channels}', packetize(aac(rate, channels, rng), 0)
        period = 131 if lane == 'seen' else 83
        yield f'encode-opus-{channels}', opus_encode_request(channels, 32_000 * channels, 3, period)
    valid = request(2, 48000, 1, [pcm_bytes(2, 16, rng)])
    for length in (1, 8, 15, len(valid) - 1):
        yield f'truncated-{length}', valid[:length] if lane == 'seen' else bytes([5]) + valid[1:length]
