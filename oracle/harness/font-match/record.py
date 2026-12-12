import hashlib
import os
import pathlib
import sys
import tempfile

from corpus import ORACLE, ROOT, cases

sys.path.insert(0, str(ROOT / 'oracle/harness'))
from fuzzdriver import Peer


def blob(store: pathlib.Path, data: bytes) -> str:
    digest = hashlib.sha256(data).hexdigest()
    path = store / digest
    if not path.exists():
        with tempfile.NamedTemporaryFile(dir=store) as temporary:
            temporary.write(data)
            temporary.flush()
            try:
                os.link(temporary.name, path)
            except FileExistsError:
                pass
    if path.read_bytes() != data:
        raise ValueError(f'incorrect stored artifact {digest}')
    return f'{digest} {len(data)}'


def main() -> None:
    store = pathlib.Path(os.environ.get('MANGANESE_STORE', pathlib.Path.home() / '.local/share/manganese/store')) / 'sha256'
    store.mkdir(parents=True, exist_ok=True)
    oracle = Peer('font-match-record', ORACLE, 30, 256)
    rows = []
    try:
        oracle.handshake()
        for lane, name, request in cases():
            result = oracle.ask(request)
            rows.append(f'font-match {lane} {name} {blob(store, request)} {blob(store, result)}\n')
        oracle.finish()
    finally:
        oracle.stop()
    lock = ROOT / 'goldens.lock'
    old = lock.read_text().splitlines(keepends=True)
    with tempfile.NamedTemporaryFile(mode='w', dir=lock.parent, prefix='.goldens-', delete=False) as replacement:
        path = pathlib.Path(replacement.name)
        try:
            replacement.writelines(row for row in old if not row.startswith('font-match '))
            replacement.writelines(rows)
            replacement.close()
            path.chmod(lock.stat().st_mode & 0o777)
            path.replace(lock)
        finally:
            path.unlink(missing_ok=True)
    print(f'recorded {len(rows)} font match goldens')


if __name__ == '__main__':
    main()
