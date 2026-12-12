import json
import pathlib
import struct
import sys
from collections.abc import Iterator
from contextlib import ExitStack, closing
from typing import TypedDict

import corpus

root = pathlib.Path(__file__).resolve().parents[3]
sys.path[:0] = [str(root / 'oracle/harness'), str(root / 'oracle/launch')]
import launch
from fuzzdriver import Peer


class Rect(TypedDict):
    x: int
    y: int
    width: int
    height: int


class Layout(TypedDict):
    offset: int
    stride: int


class Fixture(TypedDict):
    name: str
    format: str
    width: int
    height: int
    matrix: str
    fullRange: bool
    layout: list[Layout]
    visibleRect: Rect
    planes: list[int]


def storage(values: Iterator[int], bits: int) -> bytes:
    if bits == 8:
        return bytes(values)
    return b''.join((value << (bits - 8)).to_bytes(2, 'little') for value in values)


def fixtures() -> Iterator[tuple[Fixture, bytes]]:
    for format_name, fmt in (('I420', 0), ('I422', 1), ('I444', 2), ('I420A', 3), ('NV12', 6),
                             ('I420P10', 8), ('I420P12', 11)):
        for matrix, full, code in (('smpte170m', False, 0), ('bt709', True, 3)):
            for rect in ((0, 0, 8, 6), (2, 2, 5, 3)):
                width, height = 8, 6
                sx, sy = corpus.SUBSAMPLING[fmt]
                cx, cy = width // sx, height // sy
                bits = 10 if fmt == 8 else 12 if fmt == 11 else 8
                y = storage((18 + (i * 31 + i // width * 7) % 217 for i in range(width * height)), bits)
                u = storage((118 + i % 5 * 7 for i in range(cx * cy)), bits)
                v = storage((147 - i % 6 * 8 for i in range(cx * cy)), bits)
                unit = 1 if bits == 8 else 2
                strides = [width * unit, cx * unit, cx * unit]
                planes = [y, u, v]
                if fmt == 6:
                    planes = [y, bytes(value for pair in zip(u, v, strict=True) for value in pair)]
                    strides = [width, cx * 2]
                if fmt == 3:
                    planes.append(bytes(255 if i % 3 else 0 for i in range(width * height)))
                    strides.append(width)
                layout: list[Layout] = []
                offset = 0
                for stride, data in zip(strides, planes, strict=True):
                    layout.append({'offset': offset, 'stride': stride})
                    offset += len(data)
                x, y, w, h = rect
                item: Fixture = {
                    'name': f'{format_name}-{matrix}-{int(full)}-{x}',
                    'format': format_name, 'width': width, 'height': height,
                    'matrix': matrix, 'fullRange': full, 'layout': layout,
                    'visibleRect': {'x': x, 'y': y, 'width': w, 'height': h}, 'planes': list(b''.join(planes)),
                }
                request = corpus.conversion(fmt, code, 2, 0, (width, height), rect,
                                            strides + [0] * (4 - len(strides)), w * 4, planes)
                yield item, request


def main() -> None:
    cases, expected = [], []
    with ExitStack() as stack:
        peers = []
        for label, path in [('oracle', corpus.ORACLE), ('candidate', corpus.CANDIDATE)]:
            peer = Peer(label, path, 30, 1 << 20)
            stack.callback(peer.stop)
            peer.handshake()
            peers.append(peer)
        for item, request in fixtures():
            source, candidate = [peer.ask(request) for peer in peers]
            if source != candidate or source[0] != 1:
                raise RuntimeError(f'failed source comparison for {item["name"]}')
            cases.append(item)
            width, height = item['visibleRect']['width'], item['visibleRect']['height']
            scaled_channels = []
            for channel in range(4):
                scale = struct.pack('>B6H', 1, width, height, width, width * 2,
                                    height * 2, width * 2) + candidate[channel + 1::4]
                source_channel, candidate_channel = [peer.ask(scale) for peer in peers]
                if source_channel != candidate_channel or source_channel[0] != 1:
                    raise RuntimeError(f'failed scale comparison for {item["name"]}, channel {channel}')
                scaled_channels.append(candidate_channel[1:])
            scaled = [value for pixel in zip(*scaled_channels, strict=True) for value in pixel]
            expected.append({'copy': list(candidate[1:]), 'canvas': list(candidate[1:]), 'scaled': scaled})
        for peer in peers:
            peer.finish()

    run_dir = launch.new_run_dir('yuv-anchor', 'headless')
    (run_dir / 'inputs.json').write_text(json.dumps(cases))
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, browser = session.start_browser('headless')
        try:
            actual = json.loads(session.sidecar(
                ['python3', '-B', '/yuv/anchor-sidecar.py'],
                {root / 'oracle/harness/yuv': '/yuv:ro', run_dir: '/inputs:ro'}, timeout=120))
            if not isinstance(actual, list):
                raise TypeError('frozen browser response must contain an array of observations')
            errors = []
            for case, result, surfaces in zip(cases, actual, expected, strict=True):
                if not isinstance(result, dict) or result.get('name') != case['name']:
                    raise RuntimeError('wrong frozen browser result order')
                for surface, wanted in surfaces.items():
                    pixels = result.get(surface)
                    if not isinstance(pixels, list):
                        raise TypeError(f'{case["name"]} {surface}: missing browser pixels')
                    if pixels != wanted:
                        first = next((i for i, (a, b) in enumerate(zip(pixels, wanted)) if a != b), None)
                        errors.append(f'{case["name"]} {surface} byte {first}: '
                                      f'browser length {len(pixels)}, source length {len(wanted)}, '
                                      f'browser {pixels[first:first + 4] if first is not None else pixels[:4]}, '
                                      f'source {wanted[first:first + 4] if first is not None else wanted[:4]}')
            if errors:
                raise RuntimeError('\n'.join(errors))
            shutdown = session.probe('--close').get('shutdown')
            if not isinstance(shutdown, dict) or not shutdown.get('ok') or browser.wait(timeout=15) != 0:
                raise RuntimeError('frozen browser shutdown failed')
            print(f'anchor {len(cases)} exact WebCodecs RGBA copies, {len(cases)} canvas readbacks '
                  f'and {len(cases)} doubled nearest-neighbor canvas readbacks')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()


if __name__ == '__main__':
    main()
