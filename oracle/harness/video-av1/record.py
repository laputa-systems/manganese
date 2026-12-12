import hashlib
import os
import sys
from pathlib import Path
from tempfile import NamedTemporaryFile

from corpus import ROOT, SCRATCH, cases, frames

sys.path.insert(0, str(ROOT / 'oracle/harness'))
from fuzzdriver import Peer


def blob(store: Path, data: bytes) -> str:
    digest = hashlib.sha256(data).hexdigest()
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
    store = Path(os.environ.get('MANGANESE_STORE', Path.home() / '.local/share/manganese/store')) / 'sha256'
    store.mkdir(parents=True, exist_ok=True)
    requests = cases()
    rows = []
    oracle = Peer('record', SCRATCH / 'oracle', 30, 1 << 26)
    try:
        oracle.handshake()
        for lane, name, request, valid in requests:
            reply = oracle.ask(request)
            if valid and not frames(reply):
                raise ValueError(f'{name} emitted no frames')
            if not valid and reply != b'\x00':
                raise ValueError(f'{name} was not rejected')
            rows.append(f'video-av1 {lane} {name} {blob(store, request)} {blob(store, reply)}\n')
        oracle.finish()
    finally:
        oracle.stop()

    lock = ROOT / 'goldens.lock'
    previous = lock.read_text().splitlines(keepends=True)
    with NamedTemporaryFile(mode='w', dir=lock.parent, prefix='.goldens-', delete=False) as temporary:
        replacement = Path(temporary.name)
        try:
            temporary.writelines(row for row in previous if not row.startswith('video-av1 '))
            temporary.writelines(rows)
            temporary.close()
            replacement.chmod(lock.stat().st_mode & 0o777)
            replacement.replace(lock)
        finally:
            replacement.unlink(missing_ok=True)
    print(f'recorded {len(rows)} AV1 goldens')


if __name__ == '__main__':
    main()
