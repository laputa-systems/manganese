import base64
from collections.abc import Sequence
from contextlib import closing
import json
import pathlib
import struct
import subprocess
import sys
from typing import TypedDict

from fixtures import CANDIDATE, ORACLE, ROOT, collection, load_fonts, request

sys.path.insert(0, str(ROOT / 'oracle/launch'))
import launch


class BrowserCase(TypedDict):
    name: str
    fonts: list[str]
    text: str
    absent: str
    variable: bool


def subsets(binary: pathlib.Path, requests: Sequence[bytes]) -> list[bytes]:
    wire = b'MGB1' + b''.join(struct.pack('>I', len(payload)) + payload for payload in requests)
    result = subprocess.run([binary, '--sfnt'], input=wire, capture_output=True, check=True, timeout=30)
    if result.stdout[:4] != b'MGB1':
        raise ValueError(f'{binary}: invalid handshake')
    offset = 4
    fonts = []
    for _ in requests:
        length = struct.unpack_from('>I', result.stdout, offset)[0]
        offset += 4
        font = result.stdout[offset:offset + length]
        offset += length
        if not (12 <= len(font) == length and font[:4] == b'\0\1\0\0'):
            raise ValueError(f'{binary}: missing TrueType subset')
        padding = b'\0' * (-length % 4)
        checksum = sum(value for (value,) in struct.iter_unpack('>I', font + padding))
        if checksum & 0xffffffff != 0xb1b0afba:
            raise ValueError(f'{binary}: invalid SFNT checksum')
        fonts.append(font)
    if offset != len(result.stdout):
        raise ValueError(f'{binary}: unexpected bytes after the final response')
    return fonts


def main() -> None:
    fonts = load_fonts()
    ahem = fonts['ahem.ttf']
    dejavu = fonts['DejaVuSans.subset.ttf']
    roboto = fonts['Roboto-Regular.ttf']
    distortable = fonts['Distortable.ttf']
    ttc = collection((ahem, roboto))
    fixtures = (
        ('Ahem compact', ahem, 'Axp ', 'M', False, ahem, 0, False),
        ('Roboto retained IDs', roboto, 'éÅa ', 'M', False, roboto, 0, True),
        ('DejaVu compact', dejavu, 'Hx', '', False, dejavu, 0, False),
        ('Distortable variable', distortable, 'ab', 'c', True, distortable, 0, False),
        ('TTC face 0 retained IDs', ahem, 'Aé ', 'M', False, ttc, 0, True),
        ('TTC face 1 compact', roboto, 'péf', 'M', False, ttc, 1, False),
    )
    requests = [
        request(source, characters=text, index=index, preserve=preserve)
        for _, _, text, _, _, source, index, preserve in fixtures
    ]
    original_and_subsets = zip(fixtures, subsets(ORACLE, requests), subsets(CANDIDATE, requests), strict=True)
    cases: list[BrowserCase] = []
    for ((name, original, text, absent, variable, *_), oracle, candidate) in original_and_subsets:
        if len(candidate) >= len(original):
            raise ValueError(f'{name}: subset failed to remove unused data')
        cases.append({
            'name': name,
            'fonts': [base64.b64encode(font).decode() for font in (original, oracle, candidate)],
            'text': text,
            'absent': absent,
            'variable': variable,
        })

    run_dir = launch.new_run_dir('font-subset-anchor', 'headless')
    (run_dir / 'inputs.json').write_text(json.dumps(cases))
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, browser = session.start_browser('headless')
        try:
            result = json.loads(session.sidecar(
                ['python3', '-B', '/font-subset/anchor-sidecar.py'],
                {ROOT / 'oracle/harness/font-subset': '/font-subset:ro', run_dir: '/inputs:ro'},
                timeout=120))
            (run_dir / 'result.json').write_text(json.dumps(result, indent=2))
            expected = [
                [case['name'], len(case['text']) * (6 if case['variable'] else 3), bool(case['absent'])]
                for case in cases
            ]
            if [row[:3] for row in result] != expected:
                raise RuntimeError(f'incomplete frozen browser evidence: expected {expected}, got {result}')
            if result[0][3] or result[2][3]:
                raise RuntimeError('Ahem and DejaVu compact controls must preserve original pixels and bounds')
            shutdown = session.probe('--close')
            if not shutdown.get('shutdown', {}).get('ok') or browser.wait(timeout=15) != 0:
                raise RuntimeError('frozen browser shutdown failed')
            print(f'anchor {len(expected)} FontFace triplets, '
                  f'{sum(count for _, count, _ in expected)} exact Canvas TextMetrics and pixel comparisons, '
                  f'{sum(removed for _, _, removed in expected)} removed-glyph controls; '
                  f'{sum(len(row[3]) for row in result)} shared raster differences from original fonts')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()


if __name__ == '__main__':
    main()
