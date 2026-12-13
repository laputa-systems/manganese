from hashlib import sha256
import os
from pathlib import Path
import sys
from tempfile import NamedTemporaryFile

from cases import ORACLE, corpus

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from fuzzdriver import Peer


def store_blob(store: Path, data: bytes) -> str:
    digest = sha256(data).hexdigest()
    path = store / digest
    if not path.exists():
        with NamedTemporaryFile(dir=store) as temporary:
            temporary.write(data)
            temporary.flush()
            try:
                os.link(temporary.name, path)
            except FileExistsError:
                pass
    if path.read_bytes() != data:
        raise ValueError(f'incorrect artifact contents for {digest}')
    return f'{digest} {len(data)}'


def main() -> None:
    default = Path.home() / '.local/share/manganese/store'
    store = Path(os.environ.get('MANGANESE_STORE', default)) / 'sha256'
    store.mkdir(parents=True, exist_ok=True)
    rows = []
    oracle = Peer('record', ORACLE, 30, 2 << 20)
    try:
        oracle.handshake()
        for lane, name, payload in corpus():
            result = oracle.ask(payload)
            expected_status = 0 if name.startswith('invalid-') else 1
            if result[:1] != bytes([expected_status]):
                raise ValueError(f'{lane} {name} returned status {result[:1].hex()}')
            rows.append(f'compositor {lane} {name} {store_blob(store, payload)} {store_blob(store, result)}\n')
        oracle.finish()
    finally:
        oracle.stop()

    lock = Path('goldens.lock')
    with NamedTemporaryFile(mode='w', dir=lock.parent, prefix='.goldens-', delete=False) as file:
        replacement = Path(file.name)
        try:
            with lock.open() as existing:
                file.writelines(line for line in existing if not line.startswith('compositor '))
            file.writelines(rows)
            file.flush()
            os.fsync(file.fileno())
            replacement.chmod(lock.stat().st_mode & 0o777)
            replacement.replace(lock)
        finally:
            replacement.unlink(missing_ok=True)
    print(f'recorded {len(rows)} compositor goldens')


if __name__ == '__main__':
    main()
