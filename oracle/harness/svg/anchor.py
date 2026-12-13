from base64 import b64decode
from contextlib import closing
import json
from pathlib import Path
import sys

from cases import CANDIDATE, ORACLE, anchors

ROOT = Path(__file__).resolve().parents[3]
HARNESS = Path(__file__).resolve().parent
sys.path[:0] = [str(ROOT / 'oracle/harness'), str(ROOT / 'oracle/launch')]

from fuzzdriver import Peer
import launch


def run_peer(role: str, path: Path, payload: bytes) -> bytes:
    peer = Peer(role, path, 30, 1 << 20)
    try:
        peer.handshake()
        output = peer.ask(payload)
        peer.finish()
    finally:
        peer.stop()
    if output[:1] != b'\x01':
        raise ValueError(f'{role} rejected the anchor')
    return output[1:]


def frozen_images() -> list[bytes]:
    run_dir = launch.new_run_dir('svg-anchor', 'headless')
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, browser = session.start_browser('headless')
        try:
            records: object = json.loads(session.sidecar(
                ['python3', '-B', '/svg/anchor-sidecar.py'],
                {HARNESS: '/svg:ro'}, timeout=120))
            shutdown = session.probe('--close')
            if not shutdown.get('shutdown', {}).get('ok') or browser.wait(timeout=15) != 0:
                raise RuntimeError('frozen browser shutdown failed')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()
    if not isinstance(records, list) or not all(isinstance(entry, str) for entry in records):
        raise ValueError('invalid image response')
    return [b64decode(record, validate=True) for record in records]


def main() -> None:
    frozen = frozen_images()
    for index, ((xml, bound), expected) in enumerate(zip(anchors(), frozen, strict=True)):
        if len(expected) != 1024 or not any(expected):
            raise ValueError(f'empty or malformed canvas image {index}')
        for role, path in [('source', ORACLE), ('candidate', CANDIDATE)]:
            actual = run_peer(role, path, xml)
            limit = 0 if role == "source" else bound
            error = max(abs(x - y) for x, y in zip(actual, expected, strict=True))
            if error > limit:
                raise ValueError(f"{role} image {index} channel delta {error} exceeds {limit}")
            if bound and role == "candidate":
                print(f"image {index} max channel error {error}, limit {bound}")
    print(f"{len(frozen)} Hydrogen SVG drawImage readbacks passed, source exact")


if __name__ == '__main__':
    main()
