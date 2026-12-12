import base64
import contextlib
import json
import math
import pathlib
import struct
import sys

from corpus import ANCHOR, CANDIDATE, ORACLE, glyph_run, load_fonts, request

import fuzzdriver

root = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root / 'oracle/launch'))
import launch

fonts = load_fonts()
cases = []
expected = {}
if len(ANCHOR) != 20 or len({case[0] for case in ANCHOR}) != len(ANCHOR):
    raise ValueError('expected 20 distinct named anchor cases')
with contextlib.ExitStack() as stack:
    oracle = fuzzdriver.Peer('oracle', str(ORACLE.resolve()), 30, 4 * 1024 * 1024)
    stack.callback(oracle.stop)
    candidate = fuzzdriver.Peer('candidate', str(CANDIDATE.resolve()), 30, 4 * 1024 * 1024)
    stack.callback(candidate.stop)
    oracle.handshake()
    candidate.handshake()
    for name, font, text, direction, script, language, features, axes in ANCHOR:
        record = request(fonts[font], text, direction, script, language, features, axes)
        reply = oracle.ask(record)
        if candidate.ask(record) != reply:
            raise ValueError(f'{name}: candidate glyph record differs from the source harness')
        upem, glyphs = glyph_run(reply)
        if not glyphs or any(glyph[0] == 0 for glyph in glyphs):
            raise ValueError(f'{name}: the chosen webfont lacks a shaped glyph')
        size = 64
        if font == 'emoji':
            bitmap_advances = [glyph[9] for glyph in glyphs]
            if any(value == 0xffffffff for value in bitmap_advances):
                raise ValueError(f'{name}: missing embedded bitmap advance')
            expected[name] = sum(struct.unpack('>f', struct.pack('>I', value))[0]
                                 for value in bitmap_advances) * size
        else:
            expected[name] = sum(glyph[2] for glyph in glyphs) * size / upem
        cases.append(dict(font=font, text=text, direction='rtl' if direction else 'ltr', language=language,
                          features=features, axes=axes, size=size))
    oracle.finish()
    candidate.finish()
    print(f'anchor: {len(cases)} candidate glyph records match the live source harness', flush=True)

run_dir = launch.new_run_dir('shaping-anchor', 'headless')
used = {case['font'] for case in cases}
inputs = dict(fonts={name: base64.b64encode(fonts[name]).decode() for name in sorted(used)}, cases=cases)
(run_dir / 'inputs.json').write_text(json.dumps(inputs))
archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
session = launch.open_session(run_dir, archive)
browser = None
try:
    _, browser = session.start_browser('headless')
    result = json.loads(session.sidecar(
        ['python3', '-B', '/shaping/anchor-sidecar.py'],
        {root / 'oracle/harness/shaping': '/shaping:ro', run_dir: '/inputs:ro'}, timeout=180))
    if len(result) != len(expected):
        raise ValueError(f'expected {len(expected)} browser widths, received {len(result)}')
    browser_widths = dict(zip(expected, result, strict=True))
    mismatches = []
    for name, want in expected.items():
        actual = browser_widths[name]
        print(f'{name}: browser {actual:g}px candidate {want:g}px', flush=True)
        if not math.isfinite(actual) or not math.isfinite(want) or abs(actual - want) > 1 / 64:
            mismatches.append(name)
    if mismatches:
        raise ValueError('width mismatch: ' + ', '.join(mismatches))
    for first, second in (('office', 'office-no-liga'), ('kerning', 'no-kerning'), ('variable-light', 'variable-heavy')):
        if abs(browser_widths[first] - browser_widths[second]) <= 1 / 64:
            raise ValueError(f'browser control did not change width: {first}/{second}')
    shutdown = session.probe('--close')
    if not shutdown.get('shutdown', {}).get('ok') or browser.wait(timeout=15):
        raise RuntimeError('browser shutdown failed')
    print(f'anchor: {len(result)} widths agree within one layout unit; 3 controls changed their widths')
finally:
    if browser is not None and browser.poll() is None:
        browser.kill()
        browser.wait()
    session.close()
