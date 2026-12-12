import base64
from collections.abc import Mapping, Sequence
from contextlib import closing
import json
import pathlib
import struct
import sys
from typing import TypedDict

from mask_cases import SCRATCH, glyph_for, load_fonts, request

root = pathlib.Path(__file__).resolve().parents[3]
sys.path[:0] = [str(root / 'oracle/harness'), str(root / 'oracle/launch')]
import launch
from fuzzdriver import Peer

CANDIDATE = '.work/tmp/target/x86_64-unknown-linux-musl/debug/glyph-masks'
SURFACE = 128
ORIGIN = (32, 80)
# Chromium 156 Linux uses Skia's default contrast and 6-bit gamma for black Canvas text.
CANVAS_GAMMA = 76 / 64
CANVAS_CONTRAST = 51 / 255


def canvas_alpha(value: int) -> int:
    coverage = value / 255
    contrast = coverage + (1 - coverage) * CANVAS_CONTRAST * coverage
    return int(255 * (1 - (1 - contrast) ** (1 / CANVAS_GAMMA)) + 0.5)


BLACK_TEXT_PREBLEND = bytes(map(canvas_alpha, range(256)))


class AnchorCase(TypedDict):
    font: str
    character: str
    size: int
    origin: tuple[int, int]


def canvas_mask(response: bytes) -> bytes:
    if len(response) < 9 or response[0] != 1:
        raise ValueError('anchor glyph rejected')
    left, top, width, height = struct.unpack_from('>hhHH', response, 1)
    x, y = ORIGIN[0] + left, ORIGIN[1] + top
    if len(response) != 9 + width * height:
        raise ValueError('anchor mask has incorrect length')
    if not (0 <= x <= x + width <= SURFACE and 0 <= y <= y + height <= SURFACE):
        raise ValueError('anchor mask falls outside the canvas')
    pixels = bytearray(SURFACE ** 2)
    for row in range(height):
        src = 9 + row * width
        dst = (y + row) * SURFACE + x
        pixels[dst : dst + width] = response[src : src + width]
    return bytes(pixels).translate(BLACK_TEXT_PREBLEND)


def masks(fonts: Mapping[str, bytes], cases: Sequence[AnchorCase]) -> list[tuple[bytes, bytes]]:
    oracle = Peer('oracle', SCRATCH / 'oracle', 30, 2 << 20)
    candidate = None
    try:
        oracle.handshake()
        candidate = Peer('candidate', CANDIDATE, 30, 2 << 20)
        candidate.handshake()
        results = []
        for case in cases:
            font = fonts[case['font']]
            glyph = glyph_for(font, case['character'])
            if not glyph:
                raise ValueError(f'anchor character maps to .notdef: {case}')
            payload = request(font, glyph, case['size'], style=1)
            results.append((canvas_mask(oracle.ask(payload)), canvas_mask(candidate.ask(payload))))
        oracle.finish()
        candidate.finish()
        return results
    finally:
        if candidate is not None:
            candidate.stop()
        oracle.stop()


def main() -> None:
    fonts = load_fonts()
    fixtures = {
        'ahem.ttf': ('Axp ', (12, 20, 40)),
        'DejaVuSans.subset.ttf': ('Hax', (12, 32)),
        'Roboto-Regular.ttf': ('Aosé ', (12, 32)),
        'Distortable.ttf': ('abc', (16, 32)),
    }
    cases: list[AnchorCase] = [{'font': font, 'character': character, 'size': size, 'origin': ORIGIN}
             for font, (characters, sizes) in fixtures.items()
             for character in characters for size in sizes]
    expected = masks(fonts, cases)
    run_dir = launch.new_run_dir('glyph-masks-anchor', 'headless')
    inputs = {'fonts': {name: base64.b64encode(font).decode() for name, font in fonts.items()},
              'cases': cases, 'surface': SURFACE}
    (run_dir / 'inputs.json').write_text(json.dumps(inputs))
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, browser = session.start_browser('headless')
        try:
            actual = json.loads(session.sidecar(
                ['python3', '-B', '/glyph-masks/anchor-sidecar.py'],
                {root / 'oracle/harness/glyph-masks': '/glyph-masks:ro', run_dir: '/inputs:ro'},
                timeout=120))
            shutdown = session.probe('--close')
            if not shutdown.get('shutdown', {}).get('ok') or browser.wait(timeout=15) != 0:
                raise RuntimeError('frozen browser shutdown failed')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()

    (run_dir / 'canvas-alpha.json').write_text(json.dumps(actual))
    failures = []
    source_matches = 0
    for case, (oracle, candidate), encoded in zip(cases, expected, actual, strict=True):
        frozen = base64.b64decode(encoded, validate=True)
        if len(frozen) != SURFACE ** 2 or bool(any(frozen)) != (case['character'] != ' '):
            raise ValueError(f'unusable Canvas mask for {case}')
        counts = {name: sum(a != b for a, b in zip(frozen, mask, strict=True))
                  for name, mask in (('source', oracle), ('candidate', candidate))}
        source_matches += counts['source'] == 0
        if any(counts.values()):
            failures.append(f"{case['font']} {case['character']!r} {case['size']}px {counts}")
    print(f'anchor source {source_matches}/{len(cases)}, joint {len(cases) - len(failures)}/{len(cases)} exact Canvas alpha images')
    if failures:
        raise RuntimeError('mask pixel mismatches:\n' + '\n'.join(failures))


if __name__ == '__main__':
    main()
