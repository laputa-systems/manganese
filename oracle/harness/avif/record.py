import hashlib
import os
import sys
import tempfile
from contextlib import ExitStack
from pathlib import Path

from corpus import MAX_OUTPUT, ORACLE, WORK, corpus

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from fuzzdriver import Peer


def atomic_write(path: Path, data: bytes, staging: Path, mode: int) -> None:
    with tempfile.NamedTemporaryFile(dir=staging, delete=False) as stream:
        temporary = Path(stream.name)
        try:
            stream.write(data)
            stream.close()
            temporary.chmod(mode)
            temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)


def store_blob(store: Path, data: bytes) -> tuple[str, int]:
    digest = hashlib.sha256(data).hexdigest()
    destination = store / digest
    if not destination.exists():
        atomic_write(destination, data, store, 0o644)
    elif destination.read_bytes() != data:
        raise OSError(f'corrupt artifact {digest}')
    return digest, len(data)


def main() -> None:
    store = Path(os.environ.get('MANGANESE_STORE', Path.home() / '.local/share/manganese/store')) / 'sha256'
    store.mkdir(parents=True, exist_ok=True)
    lock = Path('goldens.lock')
    original = lock.read_text()
    base = ''.join(line for line in original.splitlines(keepends=True) if not line.startswith('avif '))
    rows = []
    with ExitStack() as stack:
        oracle = Peer('record', ORACLE, timeout=30, max_output=MAX_OUTPUT)
        stack.callback(oracle.stop)
        oracle.handshake()
        inputs: dict[bytes, str] = {}
        for lane, name, data in corpus():
            if data in inputs:
                continue
            inputs[data] = name
            request, request_size = store_blob(store, data)
            response, response_size = store_blob(store, oracle.ask(data))
            rows.append(f'avif {lane} {name} {request} {request_size} {response} {response_size}\n')
        oracle.finish()
    expected = base + ''.join(rows)
    if original not in (base, expected):
        raise RuntimeError('regenerated AVIF records differ from goldens.lock')
    if original != expected:
        atomic_write(lock, expected.encode(), WORK, lock.stat().st_mode & 0o777)
    print(f'verified or recorded {len(rows)} AVIF goldens')


if __name__ == '__main__':
    main()
