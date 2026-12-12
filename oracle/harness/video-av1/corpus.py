import base64
import hashlib
import struct
import subprocess
from pathlib import Path
from tempfile import NamedTemporaryFile
from urllib.request import urlopen

ROOT = Path(__file__).resolve().parents[3]
SCRATCH = ROOT / '.work/tmp/video-av1'
CHROMIUM_DATA = 'https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/media/test/data'
FRAME_HEADER = struct.Struct('>qIIBB')


def fixtures() -> dict[str, bytes]:
    directory = SCRATCH / 'fixtures'
    directory.mkdir(parents=True, exist_ok=True)
    inputs = {}
    for row in Path(__file__).with_name('fixtures.sha256').read_text().splitlines():
        digest, name = row.split()
        path = directory / name
        if path.exists():
            data = path.read_bytes()
        else:
            with urlopen(f'{CHROMIUM_DATA}/{name}?format=TEXT', timeout=60) as response:
                data = base64.b64decode(response.read())
        if hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f'wrong SHA-256 for {name}')
        if not path.exists():
            with NamedTemporaryFile(dir=directory, delete=False) as temporary:
                replacement = Path(temporary.name)
                try:
                    temporary.write(data)
                    temporary.close()
                    replacement.replace(path)
                finally:
                    replacement.unlink(missing_ok=True)
        inputs[name] = data
    return inputs


def ivf(data: bytes, count: int) -> list[bytes]:
    if data[:4] != b'DKIF' or data[8:12] != b'AV01':
        raise ValueError('expected AV1 IVF')
    offset, = struct.unpack_from('<H', data, 6)
    packets = []
    while offset < len(data) and len(packets) < count:
        length, = struct.unpack_from('<I', data, offset)
        offset += 12
        packet = data[offset:offset + length]
        if len(packet) != length:
            raise ValueError('truncated IVF')
        packets.append(packet)
        offset += length
    return packets


def generated(mode: str) -> list[bytes]:
    data = subprocess.run([SCRATCH / 'generate', mode], check=True, stdout=subprocess.PIPE, timeout=30).stdout
    packets = []
    while data:
        size, = struct.unpack_from('>I', data)
        packet, data = data[4:4 + size], data[4 + size:]
        if len(packet) != size:
            raise ValueError('truncated generated packet')
        packets.append(packet)
    if len(packets) != 4:
        raise ValueError(f'expected four generated packets for {mode}')
    return packets


def record(packets: list[bytes], grain: bool = True, operating_point: int = 0) -> bytes:
    return bytes((grain, operating_point)) + b''.join(
        struct.pack('>I', len(packet)) + packet for packet in packets)


def frames(reply: bytes) -> list[tuple[int, int, int, int, int, bytes]]:
    if not reply.startswith(b'\x01'):
        raise ValueError('decoder rejected fixture')
    count = reply[1]
    offset = 2
    result = []
    for _ in range(count):
        timestamp, width, height, layout, depth = FRAME_HEADER.unpack_from(reply, offset)
        offset += FRAME_HEADER.size
        chroma_width = (width + 1) // 2 if layout in (1, 2) else width
        chroma_height = (height + 1) // 2 if layout == 1 else height
        samples = width * height + (2 * chroma_width * chroma_height if layout else 0)
        length = samples * (1 if depth == 8 else 2)
        pixels = reply[offset:offset + length]
        if len(pixels) != length:
            raise ValueError('truncated decoded pixels')
        result.append((timestamp, width, height, layout, depth, pixels))
        offset += length
    if offset != len(reply):
        raise ValueError('trailing decoded pixels')
    return result


def cases() -> list[tuple[str, str, bytes, bool]]:
    inputs = fixtures()
    streams = {mode: generated(mode) for mode in 'abcd'}
    rows = []
    for cohort, mode, name in (
        ('seen', 'a', 'odd-420'), ('seen', 'b', 'tiled-420'),
        ('holdout', 'c', 'odd-422'), ('holdout', 'd', 'alternate-420'),
    ):
        for count in range(1, 5):
            rows.append((cohort, f'{name}-{count}', record(streams[mode][:count]), True))

    for cohort, name, filename, count in (
        ('seen', 'allintra', 'av1-1-b8-02-allintra.ivf', 3),
        ('seen', 'grain', 'av1-film_grain.ivf', 4),
        ('holdout', 'show-existing', 'av1-show_existing_frame.ivf', 8),
        ('seen', 'temporal-svc', 'av1-svc-L1T2.ivf', 4),
        ('holdout', 'spatial-svc', 'av1-svc-L2T2.ivf', 4),
        ('holdout', 'yuv444-10bit', 'bear_av1_720p_444_10bit.ivf', 2),
        ('seen', 'yuv444-8bit', 'blackwhite_yuv444p-frame.av1.ivf', 1),
        ('holdout', 'inter', 'test-25fps.av1.ivf', 4),
    ):
        packets = ivf(inputs[filename], count)
        rows.append((cohort, name, record(packets), True))
        if name == 'grain':
            rows.append((cohort, 'grain-disabled', record(packets, grain=False), True))
        if name.endswith('svc'):
            for point in (1, 2):
                rows.append((cohort, f'{name}-op{point}', record(packets, operating_point=point), True))

    for depth, cohort in ((8, 'seen'), (10, 'seen'), (12, 'holdout')):
        packet = inputs[f'av1-monochrome-I-frame-320x240-{depth}bpp']
        rows.append((cohort, f'monochrome-{depth}', record([packet]), True))
    rows.extend([
        ('seen', 'empty', b'', False),
        ('seen', 'bad-grain-flag', b'\x02' + record(streams['a'][:1])[1:], False),
        ('seen', 'empty-packet', record([b'']), False),
        ('holdout', 'short-packet', record(streams['d'][:1])[:-1], False),
        ('holdout', 'short-obu', record([streams['d'][0][:3]]), False),
        ('holdout', 'bad-operating-point', record(streams['d'][:1], operating_point=32), False),
    ])
    return rows
