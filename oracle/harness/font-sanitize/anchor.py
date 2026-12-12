import base64
from contextlib import closing
import json
import pathlib
import sys
from typing import TypedDict

import fixtures

root = pathlib.Path(__file__).resolve().parents[3]
sys.path[:0] = [str(root / 'oracle/harness'), str(root / 'oracle/launch')]
import launch
from fuzzdriver import Peer


class Case(TypedDict):
    name: str
    text: str
    inputs: list[str]
    accept: bool
    color: bool
    variations: list[str]


def encoded(data: bytes) -> str:
    return base64.b64encode(data).decode('ascii')


def comparisons() -> list[Case]:
    fonts = fixtures.load_fonts()
    descriptions = (
        ('ahem', fonts['ahem.ttf'], 'AXxp', True, False, ['normal']),
        ('dejavu', fonts['DejaVuSans.subset.ttf'], 'Hax', True, False, ['normal']),
        ('roboto', fonts['Roboto-Regular.ttf'], 'AVosé', True, False, ['normal']),
        ('roboto-woff', fixtures.woff(fonts['Roboto-Regular.ttf']), 'AVosé', True, False, ['normal']),
        ('spider-woff', fonts['SpiderSymbol.woff'], '\uf021', True, False, ['normal']),
        ('spider-woff2', fonts['SpiderSymbol.woff2'], '\uf021', True, False, ['normal']),
        ('variable', fonts['Distortable.ttf'], 'abc', True, False, ['"wght" 0.75', '"wght" 1.5']),
        ('color', fonts['planetcolr.ttf'], '\u263f', True, True, ['normal']),
        ('invalid-signature', b'bad!' + fonts['ahem.ttf'][4:], 'AXxp', False, False, []),
        ('truncated-woff2', fonts['SpiderSymbol.woff2'][:-4], '\uf021', False, False, []),
    )
    cases: list[Case] = []
    oracle = Peer('oracle', fixtures.SCRATCH / 'oracle', 30, 1 << 20)
    try:
        candidate = Peer('candidate', fixtures.CANDIDATE, 30, 1 << 20)
        try:
            oracle.handshake()
            candidate.handshake()
            for name, font, label, accept, color, variations in descriptions:
                record = fixtures.request(font, mode=1)
                source = oracle.ask(record)
                rust = candidate.ask(record)
                acceptance = b'\1' if accept else b'\0'
                if source[:1] != acceptance or rust[:1] != acceptance:
                    raise ValueError(f'{name}: expected accepted={accept}, OTS={source[0]}, Rust={rust[0]}')
                inputs = [encoded(font)]
                if accept:
                    inputs.extend((encoded(source[1:]), encoded(rust[1:])))
                cases.append({'name': name, 'text': label, 'inputs': inputs, 'accept': accept,
                              'color': color, 'variations': variations})
            oracle.finish()
            candidate.finish()
        finally:
            candidate.stop()
    finally:
        oracle.stop()
    return cases


def main() -> None:
    cases = comparisons()
    run_dir = launch.new_run_dir('font-sanitize-anchor', 'headless')
    (run_dir / 'inputs.json').write_text(json.dumps(cases))
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, browser = session.start_browser('headless')
        try:
            result = json.loads(session.sidecar(
                ['python3', '-B', '/font-sanitize/anchor-sidecar.py'],
                {root / 'oracle/harness/font-sanitize': '/font-sanitize:ro', run_dir: '/inputs:ro'},
                timeout=120))
            expected = [case['name'] for case in cases]
            if result != expected:
                raise RuntimeError(f'incomplete browser comparison: {result!r}, expected {expected!r}')
            shutdown = session.probe('--close')
            if not shutdown.get('shutdown', {}).get('ok') or browser.wait(timeout=15) != 0:
                raise RuntimeError('frozen browser shutdown failed')
            loaded = sum(case['accept'] for case in cases)
            rejected = len(cases) - loaded
            print(f'anchor {loaded} FontFace loads and {rejected} rejections agree with frozen Hydrogen; '
                  'original, OTS and Rust SFNT match in Canvas TextMetrics and RGBA')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()


if __name__ == '__main__':
    main()
