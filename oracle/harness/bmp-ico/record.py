import hashlib
import os
import pathlib
import sys

from corpus import partitions

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
from fuzzdriver import Peer


def main() -> None:
    lock = pathlib.Path('goldens.lock')
    with lock.open() as existing:
        if any(line.startswith('bmp-ico ') for line in existing):
            raise SystemExit('BMP and ICO/CUR goldens already recorded')
    store = pathlib.Path(os.environ.get('MANGANESE_STORE', pathlib.Path.home() / '.local/share/manganese/store')) / 'sha256'
    store.mkdir(parents=True, exist_ok=True)
    peer = Peer('record', '.work/tmp/bmp-ico/oracle', timeout=30, max_output=1 << 28)

    def blob(data: bytes) -> str:
        digest = hashlib.sha256(data).hexdigest()
        path = store / digest
        if path.exists() and path.read_bytes() != data:
            raise OSError(f'corrupt store item {digest}')
        if not path.exists():
            path.write_bytes(data)
        return f'{digest} {len(data)}'

    rows = []
    seen_records = set()
    try:
        peer.handshake()
        for lane, name, record in partitions():
            if lane == 'seen':
                seen_records.add(record)
            elif record in seen_records:
                continue
            response = peer.ask(record)
            rows.append(f'bmp-ico {lane} {lane}-{name} {blob(record)} {blob(response)}\n')
        peer.finish()
    finally:
        peer.stop()
    with lock.open('a') as output:
        output.writelines(rows)
    print(f'recorded {len(rows)} BMP and ICO/CUR goldens')


if __name__ == '__main__':
    main()
