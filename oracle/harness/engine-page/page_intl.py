"""Replay the paired main-world Intl observations without an external page."""

from collections import Counter
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

import journey
from journey import capture, renderer_pool, prepare_loopback

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'intl'))
import compare as intl


REFERENCE = '23f368b09bce447f2833cd62b5928a09e1c0740f6adabb0682fcfc144d2233b3'


def read(client: capture.Cdp, url: str) -> list[object]:
    with capture.visit(client, url) as page:
        def evaluate(expression: str) -> object:
            result = client.send('Runtime.evaluate', {'expression': f'JSON.stringify({expression})',
                                                       'returnByValue': True}, session=page, timeout=30)
            value = result.get('result', {}).get('value')
            if 'exceptionDetails' in result or not isinstance(value, str):
                raise ValueError(f'incomplete Intl evaluation {str(result)[:256]}')
            return json.loads(value)

        return intl.observations(evaluate)


def collect(browser: Path, *, hydrogen: bool) -> list[object]:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / 'intl.html').write_text('<!doctype html><title>Intl</title>')
        profile = root / 'profile'
        profile.mkdir()
        with capture.serve(root) as origin:
            if hydrogen:
                print('Hydrogen', capture.verify_browser(browser), flush=True)
                return capture.replay(browser, profile, origin, ['intl.html'], read)['intl.html']
            with renderer_pool.delegated(), journey.connected(browser) as client:
                return read(client, origin + '/intl.html')


def compare(expected: list[object], actual: list[object]) -> None:
    cases = [(split, case) for split, rows in intl.corpus().items() for case in rows]
    if len(expected) != len(cases) + 2 or len(actual) != len(expected):
        raise ValueError('incomplete Intl observations')
    differences = Counter()
    us = differing_us = 0
    for key, left, right in zip(('inventory', 'defaults'), expected[:2], actual[:2], strict=True):
        if left != right:
            differences[key] += 1
    for (split, case), left, right in zip(cases, expected[2:], actual[2:], strict=True):
        kind, locale, seed = case
        if (not isinstance(left, list) or len(left) != 3 or left[:2] != [split, list(case)]
                or not isinstance(right, tuple) or len(right) != 3 or right[:2] != (split, case)):
            raise ValueError(f'unexpected Intl record for {split} {case}')
        us += locale == 'en-US'
        if left[2] != right[2]:
            if not differences[kind]:
                print('first difference', split, kind, locale, seed, flush=True)
            differences[kind] += 1
            differing_us += locale == 'en-US'
    print(f'paired observations {len(expected) - differences.total()}/{len(expected)}, '
          f'explicit en-US cases {us - differing_us}/{us}', flush=True)
    if differences:
        raise ValueError(f'Intl differences from Hydrogen {dict(differences)}')


def checked(data: bytes) -> bytes:
    if hashlib.sha256(data).hexdigest() != REFERENCE:
        raise ValueError('Intl observations differ from the frozen Hydrogen digest')
    return data


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""Run in a loopback namespace on Threadripper under cpu-slot and agent-admit.
Put TMPDIR under the checkout. Use --hydrogen once to record a fresh reference,
then --browser under a separate 384 MiB leaf with the same --rows path.
Ctrl-C closes the browser and exits 130. A second Ctrl-C forces exit.
Restart interrupted runs at the first case. A complete reference is never overwritten.
Exit 1 on a failed comparison or collection, 2 on invalid arguments.

From the repository root with TMPDIR set to a short path to scratch,
use the extracted Hydrogen r2 and static browser executables:

  agent-admit --memory-max 1450M -- cpu-slot run --cpus 1 -- unshare -Urn python3 -B oracle/harness/engine-page/page_intl.py --hydrogen "$TMPDIR/hydrogen/chromium" --rows "$TMPDIR/intl.json"
  cpu-slot run --cpus 2 -- agent-admit --memory-max 384M --pids-max 128 -- unshare -Urn python3 -B oracle/harness/engine-page/page_intl.py --browser "$TMPDIR/engine-static/page/manganese-crabc" --rows "$TMPDIR/intl.json"

{capture.FOOTER}""")
    files = (__file__, intl.__file__, journey.__file__, renderer_pool.__file__, capture.__file__)
    revision = hashlib.sha256(b''.join(Path(file).read_bytes() for file in files)).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version',
                        version=f'%(prog)s 1 (source sha256 {revision})' + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--hydrogen', type=Path, metavar='FILE', help='record observations with frozen Hydrogen')
    mode.add_argument('--browser', type=Path, metavar='FILE', help='compare a static Manganese browser')
    parser.add_argument('--rows', type=Path, required=True, metavar='FILE', help='create or read verified reference data')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('run under cpu-slot with TMPDIR set to checkout scratch')
    prepare_loopback()
    if args.hydrogen:
        data = collect(args.hydrogen.resolve(strict=True), hydrogen=True)
        encoded = checked(json.dumps(data, separators=(',', ':'), ensure_ascii=True).encode('ascii'))
        with tempfile.NamedTemporaryFile(dir=args.rows.parent) as stage:
            stage.write(encoded)
            stage.flush()
            os.link(stage.name, args.rows)
        print('recorded', len(data), 'observations', REFERENCE)
    else:
        with args.rows.open('rb') as source:
            baseline = json.loads(checked(source.read(32 * 1024 * 1024)))
        candidate = collect(args.browser.resolve(strict=True), hydrogen=False)
        compare(baseline, candidate)


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'page_intl.py: {error}')
