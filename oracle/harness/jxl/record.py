import hashlib
import os
from pathlib import Path
import struct
import sys

from fixtures import directory, holdout, read, seen

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from fuzzdriver import Peer

store = Path(os.environ.get('MANGANESE_STORE', Path.home() / '.local/share/manganese/store')) / 'sha256'
store.mkdir(parents=True, exist_ok=True)


def blob(data: bytes) -> str:
    digest = hashlib.sha256(data).hexdigest()
    path = store / digest
    if not path.exists():
        temporary = store / f'.jxl-{os.getpid()}'
        try:
            temporary.write_bytes(data)
            temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)
    if path.read_bytes() != data:
        raise ValueError(f'corrupt artifact {digest}')
    return f'{digest} {len(data)}'


rows = []
inputs = set()
oracle = Peer('oracle', directory / 'oracle', 30, 1 << 25)
try:
    oracle.handshake()
    for lane, names in [('seen', seen), ('holdout', holdout)]:
        for name in names:
            data = read(name)
            for suffix, request in [('', data), ('-prefix', data[:len(data)//2]), ('-short', data[:-1])]:
                source = blob(request)
                if source in inputs:
                    continue
                inputs.add(source)
                result = oracle.ask(request)
                if result:
                    w, h, orientation, loops, alpha, icc = struct.unpack_from('>6I', result)
                    print(name + suffix, w, h, struct.unpack_from('>IQ', result, 24+icc))
                else:
                    print(name + suffix, 'rejected')
                rows.append(f'jxl {lane} {lane}-{name}{suffix} {source} {blob(result)}')
    oracle.finish()
finally:
    oracle.stop()

lock = Path('goldens.lock')
existing = [row for row in lock.read_text().splitlines() if not row.startswith('jxl ')]
temporary = directory / 'goldens.lock'
temporary.write_text('\n'.join(existing + rows) + '\n')
temporary.replace(lock)
