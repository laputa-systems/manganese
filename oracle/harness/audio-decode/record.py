import hashlib
import os
import pathlib
import sys
import tempfile

import corpus

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
from fuzzdriver import Peer


def blob(data: bytes) -> str:
    digest = hashlib.sha256(data).hexdigest()
    path = corpus.STORE / digest
    if not path.exists():
        with tempfile.NamedTemporaryFile(dir=corpus.STORE) as temporary:
            temporary.write(data)
            temporary.flush()
            try:
                os.link(temporary.name, path)
            except FileExistsError:
                pass
    if path.read_bytes() != data:
        raise ValueError(f'incorrect artifact contents for {digest}')
    return f'{digest} {len(data)}'


def qualified(row: str) -> bool:
    _, _, name, digest, size, _, _ = row.split()
    codec = corpus.load_blob(digest, int(size))[0]
    return (codec <= 8 or codec == 10
            or (codec == 9 and ('-ogg-opus-' in name or '-opus-silk-' in name)))


def main() -> None:
    corpus.STORE.mkdir(parents=True, exist_ok=True)
    rows = []
    oracle = Peer('record', corpus.ORACLE, 30, 1 << 26)
    try:
        oracle.handshake()
        for lane in ('seen', 'holdout'):
            for name, request in corpus.cases(lane, corpus.media(lane)):
                result = oracle.ask(request)
                if (result == b'\0') != name.startswith('truncated-'):
                    raise ValueError(f'unexpected oracle status on {lane}/{name}')
                rows.append(f'audio-decode {lane} {lane}-{name} {blob(request)} {blob(result)}\n')
        oracle.finish()
    finally:
        oracle.stop()
    corpus.FULL_LOCK.write_text(''.join(rows))
    lock = corpus.ROOT / 'goldens.lock'
    old_rows = lock.read_text().splitlines(keepends=True)
    first = next((index for index, row in enumerate(old_rows) if row.startswith('audio-decode ')), len(old_rows))
    with tempfile.NamedTemporaryFile(mode='w', dir=lock.parent, prefix='.goldens-', delete=False) as replacement:
        path = pathlib.Path(replacement.name)
        try:
            replacement.writelines(old_rows[:first])
            replacement.writelines(row for row in rows if qualified(row))
            replacement.writelines(row for row in old_rows[first:] if not row.startswith('audio-decode '))
            replacement.close()
            path.chmod(lock.stat().st_mode & 0o777)
            path.replace(lock)
        finally:
            path.unlink(missing_ok=True)
    print(f'recorded {len(rows)} audio decoding goldens')


if __name__ == '__main__':
    main()
