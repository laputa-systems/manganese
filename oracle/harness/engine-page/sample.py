"""Compare the first required test in each pinned web area through browser CDP."""
import argparse
from collections import Counter
from contextlib import nullcontext
from dataclasses import dataclass
from enum import StrEnum
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

import journey
import renderer_pool
from journey import capture
from cdp import CdpError
from references import Basis, Pair, Relation, verdicts


class Protocol(StrEnum):
    TESTHARNESS = 'testharness'
    REFTEST = 'reftest'


class Outcome(StrEnum):
    COMPLETE = 'complete'
    INCOMPLETE = 'incomplete'
    UNSUPPORTED = 'unsupported'
    TIMEOUT = 'timeout'
    FAILED = 'failed'
    DISCONNECTED = 'disconnected'
    CRASH = 'crash'
    MATCH = 'relation met'
    MISS = 'relation missed'


@dataclass(frozen=True)
class Document:
    path: str
    names: dict[str, Basis]


@dataclass(frozen=True)
class Result:
    outcome: Outcome
    passes: int = 0
    details: str = ''
    fingerprint: str = ''


def table(program: str, source: Path, *args: str) -> dict | list:
    return json.loads(subprocess.check_output(
        ['jaq', '-cn', '--from', 'tsv', *args, program, source], timeout=30))


def select(engine: Path, pin: str) -> dict[str, Document | Pair]:
    conf = engine / 'conformance'
    areas: dict[str, Protocol] = {}
    for path, _, protocol, *_ in table('[inputs | select(.[0] != "# WPT path")]', conf / 'web.tsv'):
        if path in areas:
            raise ValueError(f'duplicate web area {path}')
        try:
            areas[path] = Protocol(protocol)
        except ValueError as error:
            raise ValueError(f'unknown protocol {protocol!r} for {path}') from error
    plans: dict[str, Document | Pair] = {}
    for name, protocol in [('wpt', Protocol.TESTHARNESS), ('wpt-ref', Protocol.REFTEST)]:
        source = engine / '.work' / f'{name}.tsv'
        expected = (conf / f'{name}.digest').read_text().strip()
        digest = subprocess.check_output(['git', 'hash-object', '--no-filters', source], text=True, timeout=30).strip()
        if digest != expected:
            raise ValueError(f'wrong target digest for {source}')
        group = {area: kind for area, kind in areas.items() if kind == protocol}
        selection = table(Path(__file__).with_name('sample.jaq').read_text(), source,
                          '--argjson', 'areas', json.dumps(group), '--arg', 'observe', Basis.OBSERVE)
        if selection['source'][:2] != [f'{name}-v1', pin] or selection['entries'].keys() != group.keys():
            raise ValueError(f'wrong pin or missing {name} area')
        paths = {path: area for area, path in selection['entries'].items()}
        # The target is unquoted. Numeric inference loses leading zeros in UTF-16 hex names.
        rows = json.loads(subprocess.check_output([
            'jaq', '-Rcn', '--argjson', 'paths', json.dumps(paths),
            r'[inputs | split("\t") | select($paths[.[0]] != null)]', source], timeout=30))
        for path, basis, *data in rows:
            area = paths[path]
            if protocol == Protocol.TESTHARNESS:
                doc = plans.setdefault(area, Document(path, {}))
                key = bytes.fromhex(data[0]).decode('utf-16-be', errors='surrogatepass')
                if not key or key in doc.names:
                    raise ValueError(f'empty or duplicate case in {path}')
                doc.names[key] = Basis(basis)
            else:
                if area in plans or Basis(basis) == Basis.OBSERVE:
                    raise ValueError(f'unexpected reference in {path}')
                plans[area] = Pair(path, Relation(data[0]), data[1])
    if not plans or plans.keys() != areas.keys():
        raise ValueError('incomplete sample')
    return plans


def grade(doc: Document, report: object) -> Result:
    try:
        cases = capture.results(report)
    except ValueError as error:
        return Result(Outcome.INCOMPLETE, details=str(error))
    if doc.names.keys() != cases.keys():
        return Result(Outcome.INCOMPLETE, details=f'{len(doc.names.keys() ^ cases.keys())} different names')
    digest = hashlib.sha256(json.dumps(cases, sort_keys=True).encode()).hexdigest()
    required = [cases[name] for name, basis in doc.names.items() if basis != Basis.OBSERVE]
    counts = Counter(case.name for case in required)
    return Result(Outcome.COMPLETE, counts['PASS'], json.dumps(counts, sort_keys=True), digest)


def script(client: capture.Cdp, origin: str, doc: Document) -> Result:
    with capture.visit(client, origin + '/' + doc.path) as page:
        state = journey.text(client, page, """
            if (window.__wptResult instanceof Promise) {
                window.__wptResult.then(report => {window.__probeReport = JSON.stringify(report)});
                'waiting'
            } else 'missing'
        """)
        if state != 'waiting':
            return Result(Outcome.INCOMPLETE, details='missing testharness promise')
        deadline = time.monotonic() + 2
        while time.monotonic() < deadline:
            reply = journey.text(client, page, 'String(window.__probeReport)')
            if reply != 'undefined':
                return grade(doc, json.loads(reply))
            time.sleep(0.05)
        return Result(Outcome.TIMEOUT, details='testharness promise pending')


def run(client: capture.Cdp, origin: str, item: Document | Pair) -> Result:
    try:
        if isinstance(item, Document):
            return script(client, origin, item)
        frames = {}
        for path in (item.path, item.reference):
            with capture.visit(client, origin + '/' + path) as page:
                frames[path] = journey.screenshot(client, page)
        outcome = Outcome.MATCH if verdicts([item], frames)[item.path] else Outcome.MISS
        return Result(outcome, details=f'{item.relation} {frames[item.path]} {frames[item.reference]}')
    except capture.NavigationError as error:
        if error.cleanup_failed:
            raise
        if error.kind == capture.NavigationFailure.UNSUPPORTED:
            return Result(Outcome.UNSUPPORTED)
        if error.kind == capture.NavigationFailure.DISCONNECTED:
            return Result(Outcome.DISCONNECTED)
        if error.kind == capture.NavigationFailure.TIMEOUT:
            return Result(Outcome.TIMEOUT, details='navigation')
        return Result(Outcome.FAILED, details=error.reason)
    except CdpError as error:
        if error.unsupported_capture and not error.cleanup_failed:
            return Result(Outcome.UNSUPPORTED)
        raise


def main() -> None:
    parser = capture.Parser(allow_abbrev=False, description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter, epilog=f"""Run on Threadripper under agent-admit and cpu-slot (CPU_SLOT_COUNT).
Set TMPDIR to checkout scratch. Vanadium needs both pinned WPT targets and sources.
  unshare -Urn python3 -B oracle/harness/engine-page/sample.py --engine ../vanadium --browser ./manganese

Ctrl-C interrupts the current case and exits by SIGINT (130) after cleanup.
A second Ctrl-C forces exit. Restart the comparison from the beginning.

{capture.FOOTER}""")
    here = Path(__file__).resolve()
    wpt = Path(capture.__file__).parent
    modules = [here, here.with_suffix('.jaq'), Path(journey.__file__), Path(renderer_pool.__file__), wpt / 'capture.py', wpt / 'local.py',
               wpt / 'references.py', wpt / 'resources_linux.py', capture.ROOT / 'oracle/launch/cdp.py']
    revision = hashlib.sha256(b''.join(path.read_bytes() for path in modules)).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version',
                        version=f'%(prog)s 1 (source sha256 {revision})' + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('--pool', action='store_true', help='delegate the private 384 MiB agent-admit leaf for page workers')
    parser.add_argument('--engine', action='append', type=Path, required=True, help='Vanadium checkout (required once)')
    parser.add_argument('--browser', action='append', type=Path, required=True, help='browser executable to test (required once)')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if len(args.browser) != 1 or len(args.engine) != 1:
        parser.error('provide --engine and --browser exactly once')
    try:
        browser = args.browser[0].resolve(strict=True)
        if not browser.is_file() or not os.access(browser, os.X_OK):
            parser.error(f'--browser {browser} must be executable')
    except OSError as error:
        parser.error(f'--browser: {error}')
    try:
        tree, pin = capture.pinned_tree(args.engine[0])
        plans = select(args.engine[0], pin)
        capture.documents(tree, sorted({item.path for item in plans.values()} |
                                       {item.reference for item in plans.values() if isinstance(item, Pair)}))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.error(f'--engine: {error}')
    if not os.getenv('CPU_SLOT_COUNT') or not os.getenv('TMPDIR'):
        parser.error('run under cpu-slot with TMPDIR set')
    journey.prepare_loopback()
    print(f'WPT {pin} browser {browser}', flush=True)

    def trial(origin: str) -> dict[str, Result]:
        rows = {}
        with journey.connected(browser) as client:
            for area, item in plans.items():
                result = run(client, origin, item)
                if any(event.get('method') == 'Inspector.targetCrashed' for event in client.events):
                    result = Result(Outcome.CRASH, details=result.outcome)
                client.events.clear()
                rows[area] = result
                score = '-'
                if isinstance(item, Document):
                    required = sum(basis != Basis.OBSERVE for basis in item.names.values())
                    score = f'{result.passes}/{required}'
                print(area, item.path, result.outcome, score, result.details, result.fingerprint, sep='\t', flush=True)
        return rows

    with (renderer_pool.delegated() if args.pool else nullcontext()), capture.serve(tree) as origin:
        first = trial(origin)
        second = trial(origin)
    if mixed := [area for area in plans if first[area] != second[area]]:
        raise ValueError(f'profiles differed in {mixed}')
    print('both profiles', dict(Counter(row.outcome.value for row in first.values())))


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'sample.py: {error}')
