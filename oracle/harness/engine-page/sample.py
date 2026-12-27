"""Compare pinned WPT samples, whole areas or protected web contracts through browser CDP."""
import argparse
from collections import Counter
from dataclasses import dataclass
from enum import Enum, StrEnum, auto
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


class Scope(Enum):
    SAMPLE = auto()
    CONTRACTS = auto()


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

    @property
    def required(self) -> int:
        return sum(basis != Basis.OBSERVE for basis in self.names.values())


@dataclass(frozen=True, slots=True)
class Reference(Pair):
    basis: Basis

    @property
    def required(self) -> int:
        return int(self.basis != Basis.OBSERVE)


@dataclass(frozen=True)
class Result:
    outcome: Outcome
    passes: int = 0
    details: str = ''
    fingerprint: str = ''


def table(program: str, source: Path, *args: str) -> dict | list:
    return json.loads(subprocess.check_output(
        ['jaq', '-cn', '--from', 'tsv', *args, program, source], timeout=30))


def protected_paths(source: Path) -> dict[str, Protocol]:
    header, *rows = table('[inputs]', source)
    if header != ['# protocol', 'WPT document'] or not rows:
        raise ValueError(f'expected nonempty web contracts in {source}')
    paths = {}
    for protocol, path in rows:
        if path in paths:
            raise ValueError(f'duplicate contract {path}')
        paths[path] = Protocol(protocol)
    return paths


def select(engine: Path, pin: str, scope: str | Scope = Scope.SAMPLE) -> dict[tuple[str, str], Document | Reference]:
    area = scope if isinstance(scope, str) else None
    conf = engine / 'conformance'
    areas: dict[str, Protocol] = {}
    for path, _, protocol, *_ in table('[inputs | select(.[0] != "# WPT path")]', conf / 'web.tsv'):
        if path in areas:
            raise ValueError(f'duplicate web area {path}')
        try:
            areas[path] = Protocol(protocol)
        except ValueError as error:
            raise ValueError(f'unknown protocol {protocol!r} for {path}') from error
    if area is not None and area not in areas:
        raise ValueError(f'unknown web area {area!r}, see {conf / "web.tsv"}')
    protected = protected_paths(conf / 'web-contracts.tsv') if scope is Scope.CONTRACTS else None
    plans: dict[tuple[str, str], Document | Reference] = {}
    for name, protocol in [('wpt', Protocol.TESTHARNESS), ('wpt-ref', Protocol.REFTEST)]:
        source = engine / '.work' / f'{name}.tsv'
        expected = (conf / f'{name}.digest').read_text().strip()
        digest = subprocess.check_output(['git', 'hash-object', '--no-filters', source], text=True, timeout=30).strip()
        if digest != expected:
            raise ValueError(f'wrong target digest for {source}')
        group = {owner: kind for owner, kind in areas.items() if kind == protocol}
        selection = table(Path(__file__).with_name('sample.jaq').read_text(), source,
                          '--argjson', 'areas', json.dumps(group), '--arg', 'observe', Basis.OBSERVE)
        if selection['source'][:2] != [f'{name}-v1', pin] or selection['entries'].keys() != group.keys():
            raise ValueError(f'wrong pin or missing {name} area')
        if area is not None:
            paths = {path: owner for path, owner in selection['owners'].items() if owner == area}
        elif protected is not None:
            paths = {path: owner for path, owner in selection['owners'].items() if protected.get(path) == protocol}
        else:
            paths = {path: owner for owner, path in selection['entries'].items()}
        if not paths:
            continue
        # The target is unquoted. Numeric inference loses leading zeros in UTF-16 hex names.
        rows = json.loads(subprocess.check_output([
            'jaq', '-Rcn', '--argjson', 'paths', json.dumps(paths),
            r'[inputs | split("\t") | select($paths[.[0]] != null)]', source], timeout=30))
        for path, basis, *data in rows:
            key = (paths[path], path)
            if protocol == Protocol.TESTHARNESS:
                doc = plans.setdefault(key, Document(path, {}))
                case = bytes.fromhex(data[0]).decode('utf-16-be', errors='surrogatepass')
                if not case or case in doc.names:
                    raise ValueError(f'empty or duplicate case in {path}')
                doc.names[case] = Basis(basis)
            else:
                if key in plans or (area is None and Basis(basis) == Basis.OBSERVE):
                    raise ValueError(f'unexpected reference in {path}')
                plans[key] = Reference(path, Relation(data[0]), data[1], Basis(basis))
    if protected is not None:
        found = {item.path for item in plans.values() if item.required}
        if missing := protected.keys() - found:
            raise ValueError(f'no required cases for contracts {sorted(missing)}')
    elif not plans or {name for name, _ in plans} != (areas.keys() if area is None else {area}):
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


def required_passes(item: Document | Reference, result: Result) -> int:
    if isinstance(item, Document):
        return result.passes if result.outcome == Outcome.COMPLETE else 0
    return int(item.required and result.outcome == Outcome.MATCH)


def summary(area: str, plans: dict[tuple[str, str], Document | Reference],
            results: dict[tuple[str, str], Result]) -> str:
    passes = required = observed = 0
    for key, item in plans.items():
        required += item.required
        passes += required_passes(item, results[key])
        observed += (len(item.names) if isinstance(item, Document) else 1) - item.required
    return f'{area} both profiles {len(plans)} documents, {passes}/{required} required, observations {observed}'


def compare(browser: Path, origin: str,
            plans: dict[tuple[str, str], Document | Reference]) -> dict[tuple[str, str], Result]:
    def trial() -> dict[tuple[str, str], Result]:
        rows = {}
        with journey.connected(browser) as client:
            for key, item in plans.items():
                try:
                    result = run(client, origin, item)
                except (CdpError, TimeoutError) as error:
                    raise RuntimeError(f'{item.path}: {error}') from error
                if any(event.get('method') == 'Inspector.targetCrashed' for event in client.events):
                    result = Result(Outcome.CRASH, details=result.outcome)
                client.events.clear()
                rows[key] = result
                score = '-' if item.required else 'observe'
                if isinstance(item, Document) and item.required:
                    score = f'{result.passes}/{item.required}'
                print(key[0], item.path, result.outcome, score, result.details, result.fingerprint, sep='\t', flush=True)
        return rows

    first = trial()
    second = trial()
    if mixed := [key[1] for key in plans if first[key] != second[key]]:
        raise ValueError(f'profiles differed in {mixed}')
    return first


def main() -> None:
    parser = capture.Parser(allow_abbrev=False, description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter, epilog=f"""Run on Threadripper under agent-admit and cpu-slot (CPU_SLOT_COUNT).
Set TMPDIR to checkout scratch. Vanadium needs both pinned WPT targets and sources.
  unshare -Urn python3 -B oracle/harness/engine-page/sample.py --engine ../vanadium --browser ./manganese
  Add --area dom/abort to compare every document in that area, including observations.
  Use --contracts to check every protected document. A missing pass exits with status 1.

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
    renderer_pool.add_limits(parser)
    parser.add_argument('--engine', action='append', type=Path, required=True, help='Vanadium checkout (required once)')
    parser.add_argument('--browser', action='append', type=Path, required=True, help='browser executable to test (required once)')
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument('--area', dest='scope', action='append', metavar='AREA', help='one complete area from Vanadium conformance/web.tsv')
    selection.add_argument('--contracts', dest='scope', action='append_const', const=Scope.CONTRACTS,
                           help='require the passes in web-contracts.tsv')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if len(args.browser) != 1 or len(args.engine) != 1:
        parser.error('provide --engine and --browser exactly once')
    if args.scope and len(args.scope) != 1:
        parser.error('provide --area or --contracts at most once')
    scope = args.scope[0] if args.scope else Scope.SAMPLE
    try:
        browser = args.browser[0].resolve(strict=True)
        if not browser.is_file() or not os.access(browser, os.X_OK):
            parser.error(f'--browser {browser} must be executable')
    except OSError as error:
        parser.error(f'--browser: {error}')
    try:
        tree, pin = capture.pinned_tree(args.engine[0])
        plans = select(args.engine[0], pin, scope)
        capture.documents(tree, sorted({item.path for item in plans.values()} |
                                       {item.reference for item in plans.values() if isinstance(item, Pair)}))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.error(f'--engine: {error}')
    if not os.getenv('CPU_SLOT_COUNT') or not os.getenv('TMPDIR'):
        parser.error('run under cpu-slot with TMPDIR set')
    journey.prepare_loopback()
    print(f'WPT {pin} browser {browser}', flush=True)

    with renderer_pool.budget(args.limits), capture.serve(tree) as origin:
        first = compare(browser, origin, plans)
    if isinstance(scope, str):
        print(summary(scope, plans, first))
    print('both profiles', dict(Counter(row.outcome.value for row in first.values())))
    if scope is Scope.CONTRACTS:
        print(summary('protected', plans, first), flush=True)
        missing = [item.path for key, item in plans.items() if required_passes(item, first[key]) != item.required]
        if missing:
            raise ValueError(f'protected documents missed ({len(missing)}): ' + ', '.join(missing))


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'sample.py: {error}')
