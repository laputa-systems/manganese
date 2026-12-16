import hashlib
import os
import pathlib
import sys
import tempfile

import corpus

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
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
        raise ValueError(f'incorrect artifact contents for {digest}')
    return f'{digest} {len(data)}'


def main() -> None:
    store = pathlib.Path(os.environ.get('MANGANESE_STORE', pathlib.Path.home() / '.local/share/manganese/store')) / 'sha256'
    store.mkdir(parents=True, exist_ok=True)
    rows = []
    oracle = Peer('webgl2-record', corpus.SCRATCH / 'oracle', 30, 1025)
    try:
        oracle.handshake()
        for holdout in (False, True):
            for lane, name, request in corpus.cases(holdout):
                result = oracle.ask(request)
                if (result == b'\x00') != name.startswith('reject-'):
                    raise ValueError(f'unexpected draw outcome for {lane}-{name}')
                rows.append(f'webgl2 {lane} {lane}-{name} {blob(store, request)} {blob(store, result)}\n')
        oracle.finish()
    finally:
        oracle.stop()

    lock = pathlib.Path('goldens.lock')
    with tempfile.NamedTemporaryFile(mode='w', dir=lock.parent, prefix='.goldens-', delete=False) as replacement:
        name = pathlib.Path(replacement.name)
        try:
            with lock.open() as old:
                replacement.writelines(row for row in old if not row.startswith('webgl2 '))
            replacement.writelines(rows)
            replacement.flush()
            os.fsync(replacement.fileno())
            replacement.close()
            name.chmod(lock.stat().st_mode & 0o777)
            name.replace(lock)
        finally:
            name.unlink(missing_ok=True)
    print(f'recorded {len(rows)} webgl2 goldens')


if __name__ == '__main__':
    main()
