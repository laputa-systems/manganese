import base64
import json
import struct
import sys
from contextlib import ExitStack, closing
from pathlib import Path

from corpus import CANDIDATE, FIXTURES, MAX_OUTPUT, ORACLE, WORK

root = Path(__file__).resolve().parents[3]
sys.path[:0] = [str(root / 'oracle/harness'), str(root / 'oracle/launch')]
import launch
from fuzzdriver import Peer


def encode(data: bytes) -> str:
    return base64.b64encode(data).decode('ascii')


def main() -> None:
    names = ('white_1x1', 'white_2x2', 'red-full-ranged-8bpc', 'alpha_premultiplied')
    inputs = [(name, (FIXTURES / f'{name}.avif').read_bytes()) for name in names]
    inputs.append(('truncated', inputs[0][1][:13]))
    rgba = WORK.resolve() / 'rgba'
    expected = []
    with ExitStack() as stack:
        rgba.write_text(f'#!/bin/sh\nexec "{ORACLE.resolve()}" --rgba\n')
        rgba.chmod(0o700)
        stack.callback(rgba.unlink)
        peers = []
        for name, path in [('oracle', ORACLE), ('candidate', CANDIDATE), ('rgba', rgba)]:
            peer = Peer(name, path, timeout=30, max_output=MAX_OUTPUT)
            stack.callback(peer.stop)
            peer.handshake()
            peers.append(peer)
        for name, data in inputs:
            source_image, candidate_image, pixels = [peer.ask(data) for peer in peers]
            if source_image != candidate_image or bool(source_image) != (name != 'truncated'):
                raise RuntimeError(f'{name}: planar result does not match the pinned oracle')
            if source_image:
                width, height = struct.unpack('>II', pixels[:8])
                expected.append([name, width, height, encode(pixels[8:])])
            else:
                if pixels:
                    raise RuntimeError(f'{name}: oracle RGBA decoder accepted rejected input')
                expected.append([name, 0, 0, ''])
        for peer in peers:
            peer.finish()

    run_dir = launch.new_run_dir('avif-anchor', 'headless')
    (run_dir / 'cases.json').write_text(json.dumps([(name, encode(data)) for name, data in inputs]))
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, browser = session.start_browser('headless')
        try:
            observed = json.loads(session.sidecar(
                ['python3', '-B', '/avif/anchor-sidecar.py'],
                {root / 'oracle/harness/avif': '/avif:ro', run_dir: '/inputs:ro'}, timeout=120))
            if not isinstance(observed, list):
                raise TypeError('expected an array of frozen browser observations')
            for actual, wanted in zip(observed, expected, strict=True):
                if not isinstance(actual, list) or actual[:3] != wanted[:3]:
                    raise RuntimeError(f'{wanted[0]}: frozen browser dimensions or decode status differ')
                actual_pixels = base64.b64decode(actual[3], validate=True)
                expected_pixels = base64.b64decode(wanted[3], validate=True)
                if wanted[0] == 'alpha_premultiplied':
                    actual_pixels, expected_pixels = actual_pixels[3::4], expected_pixels[3::4]
                if actual_pixels != expected_pixels:
                    raise RuntimeError(f'{wanted[0]}: frozen browser canvas pixels differ')
            shutdown = session.probe('--close').get('shutdown')
            if not isinstance(shutdown, dict) or not shutdown.get('ok') or browser.wait(timeout=15) != 0:
                raise RuntimeError('frozen browser shutdown failed')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()
    print('anchor 3 exact frozen Canvas RGBA readbacks, 1 exact alpha readback, 1 rejected truncation')


if __name__ == '__main__':
    main()
