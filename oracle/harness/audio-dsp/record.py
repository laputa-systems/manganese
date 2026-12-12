import hashlib
import os
import pathlib
import sys
import tempfile

from corpus import ORACLE, partitions

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
from fuzzdriver import Peer


def atomic_write(path: pathlib.Path, data: bytes, *, staging: pathlib.Path, mode: int) -> None:
    with tempfile.NamedTemporaryFile(dir=staging, delete=False) as stream:
        temp = pathlib.Path(stream.name)
        try:
            stream.write(data)
            stream.close()
            temp.chmod(mode)
            temp.replace(path)
        finally:
            temp.unlink(missing_ok=True)


def main() -> None:
    lock = pathlib.Path('goldens.lock')
    original = lock.read_text()
    retained = [line for line in original.splitlines(keepends=True) if not line.startswith('audio-dsp ')]
    store = pathlib.Path(os.environ.get(
        'MANGANESE_STORE', pathlib.Path.home() / '.local/share/manganese/store')) / 'sha256'
    store.mkdir(parents=True, exist_ok=True)

    def blob(data: bytes) -> str:
        digest = hashlib.sha256(data).hexdigest()
        path = store / digest
        if path.exists():
            if path.read_bytes() != data:
                raise OSError(f'corrupt store item {digest}')
        else:
            atomic_write(path, data, staging=store, mode=0o644)
        return f'{digest} {len(data)}'

    peer = Peer('record', ORACLE, timeout=30, max_output=1 << 20)
    rows = []
    seen = set()
    try:
        peer.handshake()
        for lane, name, record in partitions():
            if lane == 'seen':
                seen.add(record)
            elif record in seen:
                raise ValueError(f'holdout repeats seen input: {name}')
            response = peer.ask(record)
            rows.append(f'audio-dsp {lane} {lane}-{name} {blob(record)} {blob(response)}\n')
        peer.finish()
    finally:
        peer.stop()

    expected = ''.join(retained + rows)
    if original != ''.join(retained) and original != expected:
        raise ValueError('regenerated audio DSP records differ from goldens.lock')
    if original != expected:
        atomic_write(lock, expected.encode(), staging=pathlib.Path('.work/tmp/audio-dsp'),
                     mode=lock.stat().st_mode & 0o777)
    print(f'verified or recorded {len(rows)} audio DSP goldens')


if __name__ == '__main__':
    main()
