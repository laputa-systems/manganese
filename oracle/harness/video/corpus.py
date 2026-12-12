import base64
from collections.abc import Iterator
import hashlib
import json
import os
from pathlib import Path
import struct
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
WORK = ROOT / '.work/tmp/video'
STORE = Path(os.environ.get('MANGANESE_STORE', Path.home() / '.local/share/manganese/store')) / 'sha256'
sys.path.insert(0, str(ROOT / 'oracle/harness'))
from fuzzdriver import Peer


def pack(variant: int, packets: list[bytes]) -> bytes:
    return bytes([variant]) + b''.join(struct.pack('>I', len(p)) + p for p in packets)


def unpack(data: bytes) -> list[bytes]:
    offset = 1
    packets = []
    while offset < len(data):
        size, = struct.unpack_from('>I', data, offset)
        offset += 4
        packets.append(data[offset:offset + size])
        offset += size
    if offset != len(data):
        raise ValueError('bad packet size')
    return packets


def seen(box: str) -> Iterator[tuple[str, bytes]]:
    with (ROOT / 'goldens.lock').open() as lock:
        for line in lock:
            if not line.startswith(box + ' seen '):
                continue
            _, _, name, digest, size, _, _ = line.split()
            if name.endswith('-3'):
                data = (STORE / digest).read_bytes()
                if hashlib.sha256(data).hexdigest() != digest or len(data) != int(size):
                    raise ValueError(name)
                yield name.split('-')[1], data


def records(codec: str) -> Iterator[tuple[str, str, bytes]]:
    for stream in json.loads((WORK / 'streams.json').read_text()):
        profile = stream['codec']
        if {'avc1': 'h264', 'vp8': 'vpx', 'vp09': 'vpx', 'av01': 'av1'}[profile.split('.')[0]] != codec:
            continue
        variant = 8 if profile == 'vp8' else 9 if profile.startswith('vp09') else 0
        seed = stream['seed']
        lane = 'seen' if seed % 2 == 0 else 'holdout'
        packets = [base64.b64decode(p, validate=True) for p in stream['packets']]
        for count in range(1, 4):
            yield lane, f'{lane}-{profile.lower().replace(".", "_")}-{seed}-{count}', pack(variant, packets[:count])
        yield lane, f'{lane}-{profile.lower().replace(".", "_")}-{seed}-short', pack(variant, packets)[:-1]


def replace(path: Path, data: bytes) -> None:
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as file:
        tmp = Path(file.name)
        try:
            file.write(data)
            file.close()
            tmp.chmod(0o644)
            tmp.replace(path)
        finally:
            tmp.unlink(missing_ok=True)


def blob(data: bytes) -> str:
    digest = hashlib.sha256(data).hexdigest()
    path = STORE / digest
    if not path.exists():
        replace(path, data)
    if path.read_bytes() != data:
        raise ValueError(digest)
    return f'{digest} {len(data)}'


def record(codec: str) -> list[str]:
    box = f'video-{codec}'
    rows = []
    for trial in range(2):
        peer = Peer('oracle', WORK / f'oracle-{codec}', 15, 32 << 20)
        try:
            peer.handshake()
            current = []
            for lane, name, data in records(codec):
                reply = peer.ask(data)
                if name.endswith('-short'):
                    if reply != bytes(1):
                        raise ValueError(name)
                elif reply[:2] != bytes([1, int(name[-1])]):
                    raise ValueError(f'{name}: missing decoded frames')
                current.append(f'{box} {lane} {name} {blob(data)} {blob(reply)}\n')
            peer.finish()
            if trial and current != rows:
                raise ValueError(f'unstable {box}')
            rows = current
        finally:
            peer.stop()
    print(box, len(rows), 'stable records')
    return rows


if __name__ == '__main__':
    STORE.mkdir(parents=True, exist_ok=True)
    lock = ROOT / 'goldens.lock'
    original = lock.read_text().splitlines(keepends=True)
    for codec in ('av1', 'h264', 'vpx'):
        rows = record(codec)
        existing = [line for line in original if line.startswith(f'video-{codec} ')]
        if existing and existing != rows:
            raise ValueError(f'goldens changed for {codec}')
        if not existing:
            original.extend(rows)
    updated = ''.join(original)
    if updated != lock.read_text():
        replace(lock, updated.encode())
