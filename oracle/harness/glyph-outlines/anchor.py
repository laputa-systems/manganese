import base64
from contextlib import closing
import json
import math
import pathlib
import sys
from collections.abc import Mapping
from typing import TypedDict

import corpus

root = pathlib.Path(__file__).resolve().parents[3]
sys.path[:0] = [str(root / 'oracle/harness'), str(root / 'oracle/launch')]
import launch
from fuzzdriver import Peer

CANDIDATE = '.work/tmp/target/x86_64-unknown-linux-musl/debug/glyph-outlines'


class AnchorCase(TypedDict):
    font: str
    character: str
    size: int
    advance: float
    ascent: float
    descent: float
    path: list[list[int | float]] | None


def comparisons(fonts: Mapping[str, bytes]) -> list[AnchorCase]:
    oracle = Peer('oracle', corpus.SCRATCH / 'oracle', 30, 1 << 20)
    candidate = None
    try:
        oracle.handshake()
        candidate = Peer('candidate', CANDIDATE, 30, 1 << 20)
        candidate.handshake()
        fixtures = {
            'ahem.ttf': ('AXxp ', (10, 20, 40)),
            'DejaVuSans.subset.ttf': ('Hax', (12, 32)),
            'Roboto-Regular.ttf': ('Aosé ', (12, 32)),
            'Distortable.ttf': ('abc', (16, 32)),
        }
        results: list[AnchorCase] = []
        for name, (characters, sizes) in fixtures.items():
            font = fonts[name]
            for character in characters:
                glyph = corpus.glyph_for(font, character)
                if not glyph:
                    raise ValueError(f'{name} maps {character!r} to .notdef')
                for size in sizes:
                    request = corpus.request(font, glyph, size)
                    reply = candidate.ask(request)
                    if reply != oracle.ask(request):
                        raise ValueError(f'source/candidate mismatch on {name} {character!r} at {size}px')
                    advance, ascent, descent, segments = corpus.decode_response(reply)
                    results.append({
                        'font': name, 'character': character, 'size': size,
                        'advance': advance, 'ascent': ascent, 'descent': descent,
                        'path': segments if name == 'ahem.ttf' else None,
                    })
        oracle.finish()
        candidate.finish()
        return results
    finally:
        if candidate is not None:
            candidate.stop()
        oracle.stop()


def main() -> None:
    fonts = corpus.load_fonts()
    cases = comparisons(fonts)
    run_dir = launch.new_run_dir('glyph-outlines-anchor', 'headless')
    payload = {'fonts': {name: base64.b64encode(font).decode() for name, font in fonts.items()}, 'cases': cases}
    (run_dir / 'inputs.json').write_text(json.dumps(payload))
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, browser = session.start_browser('headless')
        try:
            result = json.loads(session.sidecar(
                ['python3', '-B', '/glyph-outlines/anchor-sidecar.py'],
                {root / 'oracle/harness/glyph-outlines': '/glyph-outlines:ro', run_dir: '/inputs:ro'},
                timeout=120))
            if len(result) != len(cases):
                raise RuntimeError('missing frozen browser results')
            mismatches = []
            for case, actual in zip(cases, result, strict=True):
                # Blink's FontMetrics::AscentDescentWithHacks rounds normal-sized
                # web fonts without VDMX or subpixel positioning on this route.
                expected = [case['advance'], math.floor(case['ascent'] + 0.5),
                            math.floor(case['descent'] + 0.5), True]
                if actual != expected:
                    mismatches.append(f'{case["font"]} {case["character"]!r} at {case["size"]}px: '
                                      f'browser {actual}, scaler {expected}')
            if mismatches:
                raise RuntimeError(f'{len(mismatches)} mismatches:\n' + '\n'.join(mismatches))
            shutdown = session.probe('--close')
            if not shutdown.get('shutdown', {}).get('ok') or browser.wait(timeout=15) != 0:
                raise RuntimeError('frozen browser shutdown failed')
            paths = sum(case['path'] is not None for case in cases)
            print(f'anchor {len(cases)} Canvas TextMetrics and {paths} exact Ahem canvas path masks agree '
                  'with frozen Hydrogen and the Fontations source harness')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()


if __name__ == '__main__':
    main()
