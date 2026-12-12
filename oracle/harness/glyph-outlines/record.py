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
    fonts = corpus.load_fonts()
    rows = []
    oracle = Peer('record', corpus.SCRATCH / 'oracle', 30, 1 << 20)
    try:
        oracle.handshake()
        for lane, name, request in corpus.cases(fonts):
            result = oracle.ask(request)
            rows.append(f'glyph-outlines {lane} {name} {blob(store, request)} {blob(store, result)}\n')
        oracle.finish()
    finally:
        oracle.stop()

    lock = pathlib.Path('goldens.lock')
    old_rows = (row for row in lock.read_text().splitlines(keepends=True) if not row.startswith('glyph-outlines '))
    with tempfile.NamedTemporaryFile(mode='w', dir=lock.parent, prefix='.goldens-', delete=False) as replacement:
        name = pathlib.Path(replacement.name)
        try:
            replacement.writelines(old_rows)
            replacement.writelines(rows)
            replacement.close()
            name.chmod(lock.stat().st_mode & 0o777)
            name.replace(lock)
        finally:
            name.unlink(missing_ok=True)
    print(f'recorded {len(rows)} glyph outline goldens')


if __name__ == '__main__':
    main()
