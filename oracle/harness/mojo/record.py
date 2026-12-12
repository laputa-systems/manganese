from collections.abc import Iterator
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from urllib.request import urlopen

from corpus import ROOT, SCRATCH, ORACLE, generated, recorded, serialize_request

sys.path.insert(0, str(ROOT / 'oracle/harness'))
from fuzzdriver import Peer
from witness_signals import run_interruptible

LOCK = ROOT / 'goldens.lock'
STORE = Path(os.environ.get('MANGANESE_STORE', Path.home() / '.local/share/manganese/store')) / 'sha256'
ORIGIN = os.environ.get('MANGANESE_BLOB_BASE', 'https://oci-blobs.17166969.xyz/sha256').rstrip('/')


def save(data: bytes) -> tuple[str, int]:
    digest = hashlib.sha256(data).hexdigest()
    path = STORE / digest
    if not path.is_file():
        with tempfile.NamedTemporaryFile(dir=STORE) as output:
            output.write(data)
            output.flush()
            try:
                os.link(output.name, path)
            except FileExistsError:
                pass
    if path.read_bytes() != data:
        raise ValueError(f'corrupt artifact {digest}')
    return digest, len(data)


def locked_rows() -> Iterator[list[str]]:
    for line in LOCK.read_text().splitlines():
        if line.startswith('mojo '):
            yield line.split()


def restore() -> None:
    blobs = {digest: int(size) for row in locked_rows()
             for digest, size in (row[3:5], row[5:7])}
    for digest, size in blobs.items():
        path = STORE / digest
        if not path.is_file():
            with urlopen(f'{ORIGIN}/{digest}', timeout=30) as source:
                data = source.read(size + 1)
            if len(data) != size or hashlib.sha256(data).hexdigest() != digest:
                raise ValueError(f'published Mojo blob does not match its lock: {digest}')
            save(data)
        elif path.stat().st_size != size or hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            raise ValueError(f'local Mojo blob does not match its lock: {digest}')
    print(f'loaded {len(blobs)} pinned Mojo blobs')


def captured() -> Iterator[tuple[str, str, bytes]]:
    capture = SCRATCH / 'corpus'
    for lane in ('seen', 'holdout'):
        paths = sorted((capture / lane).glob('*.bin'))
        if not paths:
            raise ValueError(f'missing {lane} frozen captures under {capture}')
        for path in paths:
            raw = path.read_bytes()
            name = f'capture-{lane}-{path.stem}'
            yield lane, name, b'\0' + raw
            yield lane, f'{name}-serialized', serialize_request(raw)
            if path.name.startswith(('compositorframesink-', 'compositorframesinkclient-')):
                yield lane, f'{name}-typed', b'\2' + raw


def record() -> None:
    oracle = Peer('mojo oracle', ORACLE, 30, 2 << 20)
    rows = []
    inputs = set()
    try:
        oracle.handshake()
        for source in (recorded(), captured(), generated()):
            for lane, name, request in source:
                if request in inputs:
                    raise ValueError(f'duplicate request for {name}')
                inputs.add(request)
                digest, size = save(request)
                result = oracle.ask(request)
                if result == b'\0' and name.startswith(('capture-', 'network-query-version-typed')):
                    raise ValueError(f'Chromium rejected frozen message {name}')
                result_digest, result_size = save(result)
                rows.append(f'mojo {lane} {name} {digest} {size} {result_digest} {result_size}\n')
        oracle.finish()
    finally:
        oracle.stop()
    with tempfile.NamedTemporaryFile(mode='w', dir=LOCK.parent, prefix='.goldens-', delete=False) as temporary:
        replacement = Path(temporary.name)
        try:
            with LOCK.open() as source:
                temporary.writelines(line for line in source if not line.startswith('mojo '))
            temporary.writelines(rows)
            temporary.close()
            replacement.chmod(LOCK.stat().st_mode & 0o777)
            replacement.replace(LOCK)
        finally:
            replacement.unlink(missing_ok=True)
    print(f'recorded {len(rows)} Mojo goldens')


def publish(tag: str) -> None:
    blobs = sorted({digest for row in locked_rows() for digest in (row[3], row[5])})
    if not blobs:
        raise ValueError('no pinned Mojo blobs to publish')
    subprocess.run([str(ROOT / 'scripts/artifact'), 'publish',
                    f'manganese/goldens:{tag}', *(str(STORE / digest) for digest in blobs)],
                   cwd=ROOT, check=True)
    for digest in blobs:
        with urlopen(f'{ORIGIN}/{digest}', timeout=30) as source:
            size = (STORE / digest).stat().st_size
            data = source.read(size + 1)
            if len(data) != size or hashlib.sha256(data).hexdigest() != digest:
                raise ValueError(f'public readback failed for {digest}')
    print(f'verified {len(blobs)} publicly readable Mojo blobs')


def main() -> None:
    commands = {'load': restore, 'record': record, 'publish': publish}
    command, *args = sys.argv[1:] or ['load']
    if command not in commands or len(args) != int(command == 'publish'):
        raise ValueError('usage: record.py [load|record|publish TAG]')
    STORE.mkdir(parents=True, exist_ok=True)
    if command == 'publish':
        publish(args[0])
    else:
        commands[command]()


if __name__ == '__main__':
    run_interruptible(main)
