import hashlib
import os
import pathlib
import sys
import tempfile

import fixtures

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
    home_store = pathlib.Path.home() / '.local/share/manganese/store'
    store = pathlib.Path(os.environ.get('MANGANESE_STORE', home_store)) / 'sha256'
    store.mkdir(parents=True, exist_ok=True)
    rows = []
    oracle = Peer('record', fixtures.SCRATCH / 'oracle', 30, 1)
    try:
        oracle.handshake()
        for lane, name, request in fixtures.cases(fixtures.load_fonts()):
            result = oracle.ask(request)
            if result not in (b'\0', b'\1'):
                raise ValueError(f'invalid oracle result for {name}')
            rows.append(f'font-sanitize {lane} {name} {blob(store, request)} {blob(store, result)}\n')
        oracle.finish()
    finally:
        oracle.stop()

    lock = pathlib.Path('goldens.lock')
    old_rows = (row for row in lock.read_text().splitlines(keepends=True) if not row.startswith('font-sanitize '))
    with tempfile.NamedTemporaryFile(mode='w', dir=lock.parent, prefix='.goldens-', delete=False) as replacement:
        name = pathlib.Path(replacement.name)
        try:
            replacement.writelines(old_rows)
            replacement.writelines(rows)
            replacement.flush()
            os.fchmod(replacement.fileno(), lock.stat().st_mode & 0o777)
            os.fsync(replacement.fileno())
            replacement.close()
            name.replace(lock)
            directory = os.open(lock.parent, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
        finally:
            name.unlink(missing_ok=True)
    print(f'recorded {len(rows)} font sanitizer goldens')


if __name__ == '__main__':
    main()
