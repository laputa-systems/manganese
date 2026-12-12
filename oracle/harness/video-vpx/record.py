import hashlib
import pathlib
from contextlib import ExitStack

from corpus import ORACLE, STORE, Peer, encode_peer, lane_items


def blob(data: bytes) -> tuple[str, int]:
    digest = hashlib.sha256(data).hexdigest()
    path = STORE / digest
    try:
        with path.open('xb') as output:
            output.write(data)
    except FileExistsError:
        if path.read_bytes() != data:
            raise ValueError(f'artifact digest collision at {digest}') from None
    return digest, len(data)


def main() -> None:
    STORE.mkdir(parents=True, exist_ok=True)
    rows = []
    inputs: set[str] = set()
    with ExitStack() as stack:
        encoder = encode_peer()
        stack.callback(encoder.stop)
        oracle = Peer('oracle', ORACLE, 30, 1 << 24)
        stack.callback(oracle.stop)
        encoder.handshake()
        oracle.handshake()
        for lane in ('seen', 'holdout'):
            for name, request in lane_items(encoder, lane):
                source, size = blob(request)
                if source in inputs:
                    continue
                inputs.add(source)
                result, length = blob(oracle.ask(request))
                rows.append(f'video-vpx {lane} {lane}-{name} {source} {size} {result} {length}')
        encoder.finish()
        oracle.finish()
    lock = pathlib.Path('goldens.lock')
    existing = [line for line in lock.read_text().splitlines() if not line.startswith('video-vpx ')]
    lock.write_text('\n'.join(existing + rows) + '\n')
    print(f'recorded {len(rows)} video-vpx goldens')


if __name__ == '__main__':
    main()
