import base64
import json
import pathlib
import random
import struct
import sys
import zlib
from collections.abc import Iterator, Sequence
from contextlib import ExitStack, closing

import corpus

root = pathlib.Path(__file__).resolve().parents[3]
sys.path[:0] = [str(root / 'oracle/harness'), str(root / 'oracle/launch')]
import launch
from fuzzdriver import Peer


type AnchorCase = tuple[str, bytes, bytes, bytes]


def chunk(kind: bytes, data: bytes) -> bytes:
    return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))


def png(width: int, height: int, pixels: bytes, profile: bytes) -> bytes:
    rows = b''.join(b'\0' + pixels[i:i + width * 3] for i in range(0, len(pixels), width * 3))
    tags = chunk(b'iCCP', b'RGB profile\0\0' + zlib.compress(profile)) if profile else b''
    return (b'\x89PNG\r\n\x1a\n'
            + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0))
            + tags + chunk(b'IDAT', zlib.compress(rows)) + chunk(b'IEND', b''))


def fixtures() -> Iterator[AnchorCase]:
    rng = random.Random(80543)
    trc = corpus.para(4, *corpus.SRGB_TRC)
    cases = {
        'untagged': b'',
        'display-p3': corpus.rgb(corpus.P3, (trc,) * 3),
        'rec2020-primaries': corpus.rgb(corpus.REC2020, (trc,) * 3),
        'display-p3-gamma': corpus.rgb(corpus.P3, (corpus.para(0, 1.75),) * 3),
    }
    for name, profile in cases.items():
        for width, height in ((7, 1), (16, 2), (17, 3)):
            data = bytes([255, 0, 0, 0, 255, 0, 0, 0, 255, 140, 66, 27]) + rng.randbytes(3 * (width * height - 4))
            yield f'{name}-{width}x{height}', png(width, height, data, profile), corpus.request(profile, b'', data, 2, 0), data


def expected_results(cases: Sequence[AnchorCase]) -> list[bytes]:
    expected = []
    with ExitStack() as stack:
        oracle = Peer('color-anchor-oracle', corpus.SCRATCH / 'oracle', 30, 1 << 20)
        stack.callback(oracle.stop)
        candidate = Peer('color-anchor-candidate', corpus.CANDIDATE, 30, 1 << 20)
        stack.callback(candidate.stop)
        oracle.handshake()
        candidate.handshake()
        for name, _, request, raw in cases:
            source = oracle.ask(request)
            actual = candidate.ask(request)
            if source[:1] != b'\1' or source != actual:
                raise RuntimeError(f'{name}: source and candidate RGBA did not agree')
            rgb = bytes(v for i, v in enumerate(source[1:]) if i % 4 != 3)
            if (rgb == raw) != name.startswith('untagged'):
                raise RuntimeError(f'{name}: unexpected identity of the color transform')
            expected.append(source[1:])
        oracle.finish()
        candidate.finish()
    return expected


def main() -> None:
    cases = list(fixtures())
    expected = expected_results(cases)
    run_dir = launch.new_run_dir('color-anchor', 'headless')
    inputs = [base64.b64encode(image).decode() for _, image, _, _ in cases]
    (run_dir / 'inputs.json').write_text(json.dumps(inputs))
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, browser = session.start_browser('headless')
        try:
            outputs = json.loads(session.sidecar(
                ['python3', '-B', '/color/anchor-sidecar.py'],
                {root / 'oracle/harness/color': '/color:ro', run_dir: '/inputs:ro'},
                timeout=120))
            differing_channels = []
            for (name, _, _, _), actual, reference in zip(cases, outputs, expected, strict=True):
                actual = bytes(actual)
                if len(actual) != len(reference):
                    raise RuntimeError(f'{name}: returned {len(actual)} bytes, expected {len(reference)}')
                differences = [(i, value, wanted) for i, (value, wanted) in enumerate(zip(actual, reference, strict=True))
                               if value != wanted]
                if differences:
                    differing_channels.append((name, len(differences), differences[:5]))
            if differing_channels:
                raise RuntimeError(f'Frozen browser canvas pixel differences (case, count, examples): {differing_channels}')
            shutdown = session.probe('--close').get('shutdown')
            if not isinstance(shutdown, dict) or not shutdown.get('ok') or browser.wait(timeout=15) != 0:
                raise RuntimeError('frozen browser shutdown failed')
            print(f'anchor {len(cases)} ICC-tagged and untagged PNGs, '
                  f'{sum(len(x) for x in expected) // 4} exact canvas pixels')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()


if __name__ == '__main__':
    main()
