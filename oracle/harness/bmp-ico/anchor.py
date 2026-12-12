import base64
import json
import pathlib
import struct
import sys

from corpus import bmp, dib_icon, icon, png_icon, reply, request

HARNESS = pathlib.Path(__file__).resolve().parent
ROOT = HARNESS.parents[2]
sys.path[:0] = [str(ROOT / 'oracle/launch'), str(HARNESS.parent)]
import launch
from fuzzdriver import Peer


def b64(data: bytes | bytearray) -> str:
    return base64.b64encode(data).decode('ascii')


def main() -> None:
    mono = dib_icon(9, 4, 1, 41)
    rgba = dib_icon(8, 5, 32, 37, alpha='binary', mask=False)
    png = png_icon(12, 6, 29)
    wide = bmp(8, 6, 24, 19)
    images = [
        ('bmp-bottom-up', 0, wide),
        ('bmp-top-down', 0, bmp(7, 3, 24, 17, top_down=True)),
        ('bmp-core-palette', 0, bmp(8, 5, 4, 77, header=12)),
        ('bmp-rle8', 0, bmp(9, 4, 8, 63, compression=1)),
        ('bmp-bitfields', 0, bmp(9, 5, 16, 37, compression=3)),
        ('bmp-alpha', 0, bmp(5, 3, 32, 19, header=108, alpha='binary')),
        ('ico-and-mask', 1, icon([mono])),
        ('ico-alpha', 1, icon([rgba])),
        ('ico-png', 1, icon([png])),
        ('ico-ranked', 1, icon([rgba, png, mono])),
        ('cursor', 1, icon([mono], cursor=True, hotspot=(4, 2))),
        ('bmp-short-header', 0, wide[:17]),
        ('ico-short-directory', 1, icon([mono])[:13]),
    ]
    oracle = Peer('anchor', str(ROOT / '.work/tmp/bmp-ico/oracle'), timeout=30, max_output=1 << 22)
    expected: list[tuple[bool, int, int, str | None]] = []
    try:
        oracle.handshake()
        for name, kind, data in images:
            [(failed, width, height, _, _, _, frames)] = reply(oracle.ask(request(kind, data)))
            if name.endswith(('-header', '-directory')):
                if not failed or frames:
                    raise ValueError(f'{name}: expected decoder failure')
                expected.append((True, 0, 0, None))
                continue
            if failed or not frames or frames[0][:2] != (width, height):
                raise ValueError(f'{name}: expected complete first frame at natural size')
            pixels = bytearray()
            for blue, green, red, alpha in struct.iter_unpack('4B', frames[0][2]):
                if alpha not in (0, 255):
                    raise ValueError(f'{name}: canvas anchor requires binary alpha')
                pixels.extend((red, green, blue, alpha))
            expected.append((False, width, height, b64(pixels)))
        oracle.finish()
    finally:
        oracle.stop()

    run_dir = launch.new_run_dir('bmp-ico-anchor', 'headless')
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    session = launch.open_session(run_dir, archive)
    browser = None
    try:
        _, browser = session.start_browser('headless')
        payload = [[kind, b64(data)] for _, kind, data in images]
        actual = json.loads(session.sidecar(
            ['python3', '-B', '/bmp-ico/anchor-sidecar.py', json.dumps(payload)],
            {HARNESS: '/bmp-ico:ro'}, timeout=120))
        if len(actual) != len(expected):
            raise ValueError(f'frozen browser returned {len(actual)} of {len(expected)} results')
        for (name, _, _), wanted, observed in zip(images, expected, actual, strict=True):
            if list(wanted) != observed:
                raise ValueError(f'{name}: harness {wanted[:3]} and browser {observed[:3]} differ; RGBA matches={wanted[3] == observed[3]}')
        print(f'frozen browser agrees on {len(images)} cases: {sum(not row[0] for row in expected)} complete canvas frames and {sum(row[0] for row in expected)} rejections', flush=True)
        shutdown = session.probe('--close')
        shutdown_result = shutdown.get('shutdown')
        if not isinstance(shutdown_result, dict) or shutdown_result.get('ok') is not True or browser.wait(timeout=15) != 0:
            raise RuntimeError('frozen browser shutdown failed')
    finally:
        if browser is not None and browser.poll() is None:
            browser.kill()
            browser.wait()
        session.close()


if __name__ == '__main__':
    main()
