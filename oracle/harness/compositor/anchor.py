from base64 import b64decode
from contextlib import closing
import json
from pathlib import Path
import sys

from cases import CANDIDATE, ORACLE, Color, Frame, Rect, Size, layer, render_pass, request, solid

ROOT = Path(__file__).resolve().parents[3]
HARNESS = Path(__file__).resolve().parent
sys.path[:0] = [str(ROOT / 'oracle/harness'), str(ROOT / 'oracle/launch')]

from fuzzdriver import Peer
import launch

SIZE = (24, 24)


def frame(damage: Rect, scroll: Size, patch: Color) -> Frame:
    offscreen = ((7, 6), [layer(solid((0, 0, 7, 6), (255, 102, 0, 255)))])
    layer_list = [
        layer(solid((0, 0, *SIZE), (255, 255, 255, 255))),
        layer(solid((0, 0, 3, 2), (255, 0, 0, 255)), translate=(7, 2), turns=1, scale=(2, 1)),
        layer('empty', translate=(2, 10), clip=(0, 0, 12, 9), scroll=scroll),
        layer(solid((0, 0, 24, 18), (0, 0, 255, 255)), parent=3),
        layer(solid((6, 2, 5, 9), (0, 255, 0, 255)), parent=3),
        layer(render_pass(0, (0, 0), 'black'), translate=(13, 4), opacity=128),
        layer(solid((17, 15, 3, 3), patch)),
    ]
    return damage, [offscreen, (SIZE, layer_list)]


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


def frozen_screenshots() -> list[bytes]:
    run_dir = launch.new_run_dir('compositor-anchor', 'headless')
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, browser = session.start_browser('headless')
        try:
            records: object = json.loads(session.sidecar(
                ['python3', '-B', '/compositor/anchor-sidecar.py'],
                {HARNESS: '/compositor:ro'}, timeout=120))
            shutdown = session.probe('--close')
            if not shutdown.get('shutdown', {}).get('ok') or browser.wait(timeout=15) != 0:
                raise RuntimeError('frozen browser shutdown failed')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()
    if not isinstance(records, list) or not all(isinstance(entry, str) for entry in records):
        raise ValueError('invalid screenshot response')
    return [b64decode(record, validate=True) for record in records]


def main() -> None:
    viewport = (0, 0, *SIZE)
    cyan = (0, 255, 255, 255)
    frames = [
        frame(viewport, (4, 3), (255, 0, 255, 255)),
        frame((17, 15, 3, 3), (4, 3), cyan),
        frame((2, 10, 12, 9), (8, 6), cyan),
    ]
    payload = request(SIZE, frames)
    frozen = frozen_screenshots()
    expected = b''.join(frozen)
    stride = SIZE[0] * SIZE[1] * 4
    if len(frozen) != len(frames) or any(len(image) != stride for image in frozen):
        raise ValueError('unexpected frozen RGBA dimensions')
    if len(set(frozen)) != len(frames):
        raise ValueError('screenshots did not observe all updates')
    for role, path in (('source', ORACLE), ('candidate', CANDIDATE)):
        actual = run_peer(role, path, payload)
        for index, reference in enumerate(frozen):
            image = actual[index * stride:(index + 1) * stride]
            if image != reference:
                offset = next((i for i, (a, b) in enumerate(zip(image, reference)) if a != b), 0)
                pixel = offset // 4
                raise ValueError(f'{role} frame {index + 1} mismatch at ({pixel % SIZE[0]}, {pixel // SIZE[0]})')
        if actual != expected:
            raise ValueError(f'{role} returned an unexpected screenshot count')
    print(f'{len(frozen)} Hydrogen screenshots matched both peers pixel-for-pixel')
    unchanged = request(SIZE, [frames[0], frame((0, 0, 0, 0), (8, 6), cyan)])
    for role, path in (('source', ORACLE), ('candidate', CANDIDATE)):
        if run_peer(role, path, unchanged) != frozen[0] * 2:
            raise ValueError(f'{role} changed retained pixels on empty damage')
    print('both peers retained the preceding screenshot on empty damage')


if __name__ == '__main__':
    main()
