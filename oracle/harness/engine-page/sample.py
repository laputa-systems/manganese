"""Compare pinned WPT samples, whole areas, protected contracts or the full canary through browser CDP."""
import argparse
from collections import Counter
from collections.abc import Iterator
from dataclasses import dataclass
from enum import Enum, StrEnum, auto
import hashlib
import json
import os
import secrets
import shutil
import tempfile
from pathlib import Path
import subprocess
import sys
import time

import journey
import pixels
import renderer_pool
from journey import capture
from cdp import CdpError
from references import Basis, Pair, Relation, verdicts


@dataclass(frozen=True, slots=True)
class Canary:
    tree: Path
    digest: str


class Scope(Enum):
    SAMPLE = auto()
    CONTRACTS = auto()
    CANARY = auto()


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


def rows(source: Path, paths: dict[str, str]) -> Iterator[list[str]]:
    # A whole area can exceed Linux's argument limit. Raw input preserves leading zeroes in UTF-16 hex names.
    with tempfile.TemporaryFile() as records:
        subprocess.run([
            'jaq', '-Rc', '--slurpfile', 'owners', '/dev/stdin',
            r'split("\t") | select($owners[0][.[0]] != null)', source],
            input=json.dumps(paths).encode(), stdout=records, check=True, timeout=90)
        records.seek(0)
        for line in records:
            yield json.loads(line)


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
        if scope is Scope.CANARY:
            paths = selection['owners']
        elif area is not None:
            paths = {path: owner for path, owner in selection['owners'].items() if owner == area}
        elif protected is not None:
            paths = {path: owner for path, owner in selection['owners'].items() if protected.get(path) == protocol}
        else:
            paths = {path: owner for owner, path in selection['entries'].items()}
        if not paths:
            continue
        for path, basis, *data in rows(source, paths):
            key = (paths[path], path)
            if protocol == Protocol.TESTHARNESS:
                doc = plans.setdefault(key, Document(path, {}))
                case = bytes.fromhex(data[0]).decode('utf-16-be', errors='surrogatepass')
                if not case or case in doc.names:
                    raise ValueError(f'empty or duplicate case in {path}')
                doc.names[case] = Basis(basis)
            else:
                if key in plans or (scope in (Scope.SAMPLE, Scope.CONTRACTS) and Basis(basis) == Basis.OBSERVE):
                    raise ValueError(f'unexpected reference in {path}')
                plans[key] = Reference(path, Relation(data[0]), data[1], Basis(basis))
    if protected is not None:
        found = {item.path for item in plans.values() if item.required}
        if missing := protected.keys() - found:
            raise ValueError(f'no required cases for contracts {sorted(missing)}')
    elif not plans or {name for name, _ in plans} != (areas.keys() if area is None else {area}):
        raise ValueError('incomplete sample')
    if scope is Scope.CANARY:
        check_inventory(engine, plans)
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


def script(client: capture.Cdp, origin: str, doc: Document, *, canary: bool = False) -> Result:
    with capture.visit(client, origin + '/' + doc.path) as page:
        try:
            return report(client, page, doc, timeout=20 if canary else 2)
        except CdpError as error:
            if canary and error.renderer_disconnected and not error.cleanup_failed:
                return Result(Outcome.DISCONNECTED, details='script')
            raise


def report(client: capture.Cdp, page: str, doc: Document, *, timeout: int) -> Result:
    state = journey.text(client, page, """
        if (window.__wptResult instanceof Promise) {
            window.__wptResult.then(report => {window.__probeReport = JSON.stringify(report)});
            'waiting'
        } else 'missing'
    """)
    if state == 'missing':
        return Result(Outcome.INCOMPLETE, details='missing testharness promise')
    if state != 'waiting':
        raise ValueError(f'unknown testharness state {state!r}')
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        reply = journey.text(client, page, 'String(window.__probeReport)')
        if reply != 'undefined':
            return grade(doc, json.loads(reply))
        time.sleep(0.05)
    return Result(Outcome.TIMEOUT, details='testharness promise pending')


def frame(client: capture.Cdp, page: str) -> Result | str:
    expression = """
        window.__probeReady = 'pending';
        (""" + capture.READY + """).then(
            ok => { window.__probeReady = ok ? 'ready' : 'unready' },
            () => { window.__probeReady = 'error' });
        'started'
    """
    if journey.text(client, page, expression) != 'started':
        raise ValueError('could not start reference readiness check')
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        state = journey.text(client, page, 'window.__probeReady')
        if state == 'ready':
            return pixels.digest(journey.screenshot_png(client, page))
        if state in ('error', 'unready'):
            return Result(Outcome.INCOMPLETE, details=f'reference {state}')
        if state != 'pending':
            raise ValueError(f'unknown reference state {state!r}')
        time.sleep(0.05)
    return Result(Outcome.TIMEOUT, details='reference readiness pending')


def controls(client: capture.Cdp, tree: Path, protocols: set[Protocol]) -> None:
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        with capture.serve(root) as origin:
            if Protocol.TESTHARNESS in protocols:
                (root / 'resources').mkdir()
                for name in ['testharness.js', 'testharnessreport.js']:
                    shutil.copyfile(tree / 'resources' / name, root / 'resources' / name)
                passed, failed = secrets.token_hex(16), secrets.token_hex(16)
                doc = Document('control.html', {passed: Basis.STANDARD, failed: Basis.STANDARD})
                (root / doc.path).write_text(f"""<!doctype html><meta charset=utf-8>
                    <script src="/resources/testharness.js"></script>
                    <script src="/resources/testharnessreport.js"></script>
                    <script>
                    test(() => assert_equals(1 + 1, 2), "{passed}");
                    test(() => assert_equals(1 + 1, 3), "{failed}");
                    </script>""")
                expected = hashlib.sha256(json.dumps({passed: 0, failed: 1}, sort_keys=True).encode()).hexdigest()
                report = script(client, origin, doc, canary=True)
                if report.outcome != Outcome.COMPLETE or report.passes != 1 or report.fingerprint != expected:
                    raise ValueError('testharness control missed a named pass or failure')
            if Protocol.REFTEST in protocols:
                color = secrets.randbelow(1 << 23)
                for width, rgb in [(1, color), (2, color ^ 0x400000)]:
                    path = f'control-{width}.html'
                    (root / path).write_text(
                        f'<!doctype html><body style="margin:0"><div style="background:#{rgb:06x};width:{width}px;height:1px"></div>')
                    strip = (rgb.to_bytes(3) + b'\xff') * width
                    expected = hashlib.sha256(strip + b'\xff' * (4 * (pixels.WIDTH * pixels.HEIGHT - width))).hexdigest()
                    with capture.visit(client, f'{origin}/{path}') as page:
                        actual = frame(client, page)
                    if actual != expected:
                        raise ValueError(f'wrong pixels for {width}-pixel control: {actual}, expected {expected}')
        if any(event.get('method') == 'Inspector.targetCrashed' for event in client.events):
            raise ValueError('renderer crashed during WPT controls')
        client.events.clear()


def run(client: capture.Cdp, origin: str, item: Document | Pair, *, canary: bool = False) -> Result:
    try:
        if isinstance(item, Document):
            return script(client, origin, item, canary=canary)
        frames = {}
        for path in (item.path, item.reference):
            with capture.visit(client, origin + '/' + path) as page:
                try:
                    captured = frame(client, page) if canary else journey.screenshot(client, page)
                except CdpError as error:
                    if canary and error.renderer_disconnected and not error.cleanup_failed:
                        return Result(Outcome.DISCONNECTED, details=path)
                    raise
                if isinstance(captured, Result):
                    return captured
                frames[path] = captured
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


def coverage(plans: dict[tuple[str, str], Document | Reference], results: dict[tuple[str, str], Result]) -> str:
    if plans.keys() != results.keys():
        raise ValueError('incomplete canary results')
    totals = Counter()
    passes = Counter()
    for key, item in plans.items():
        totals[key[0]] += item.required
        passes[key[0]] += required_passes(item, results[key])
    if not totals or min(totals.values()) <= 0:
        raise ValueError('canary area without required cases')
    complete = sum(passes[area] == total for area, total in totals.items())
    mean = sum(passes[area] / total for area, total in totals.items()) / len(totals)
    return (f'{complete}/{len(totals)} complete areas, equal-weight mean {mean:.2%}, '
            f'{passes.total()}/{totals.total()} required')


def check_inventory(engine: Path, plans: dict[tuple[str, str], Document | Reference]) -> None:
    counts = {}
    for (area, _), item in plans.items():
        row = counts.setdefault(area, Counter())
        row['documents'] += 1
        row.update(item.names.values() if isinstance(item, Document) else [item.basis])
    for path, _, _, docs, hydrogen, standard, observe in table(
            '[inputs | select(.[0] != "# WPT path")]', engine / 'conformance/web.tsv'):
        expected = Counter({'documents': int(docs), Basis.HYDROGEN: int(hydrogen), Basis.STANDARD: int(standard),
                            Basis.OBSERVE: int(observe)})
        if counts.pop(path, None) != expected:
            raise ValueError(f'canary counts disagree with web.tsv for {path}')
    if counts:
        raise ValueError('unknown canary areas')


def compare(browser: Path, origin: str,
            plans: dict[tuple[str, str], Document | Reference], *, canary: Canary | None = None) -> dict[tuple[str, str], Result]:
    def trial() -> dict[tuple[str, str], Result]:
        rows = {}
        with journey.connected(browser) as client:
            if canary is not None:
                controls(client, canary.tree, {Protocol.TESTHARNESS if isinstance(item, Document) else Protocol.REFTEST
                                                for item in plans.values()})
            for key, item in plans.items():
                try:
                    result = run(client, origin, item, canary=canary is not None)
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
    if canary is not None:
        verify_canary(browser, canary.digest, plans, first, second)
    if mixed := [key[1] for key in plans if first[key] != second[key]]:
        raise ValueError(f'profiles differed in {mixed}')
    return first


def browser_digest(browser: Path) -> str:
    with browser.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def verify_canary(browser: Path, digest: str, plans: dict[tuple[str, str], Document | Reference],
                  first: dict[tuple[str, str], Result], second: dict[tuple[str, str], Result]) -> None:
    if browser_digest(browser) != digest:
        raise ValueError('browser changed during the canary')
    losses = []
    for profile, rows in enumerate((first, second), 1):
        counts = Counter(row.outcome.value for row in rows.values())
        print(f'diagnostic profile {profile}: {coverage(plans, rows)}, documents {dict(counts)}', file=sys.stderr)
        losses.extend(f'profile {profile} {path} ({result.outcome})' for (_, path), result in rows.items()
                      if result.outcome in (Outcome.CRASH, Outcome.DISCONNECTED))
    if losses:
        raise ValueError(f'page process lost ({len(losses)}): ' + ', '.join(losses))


def main() -> None:
    parser = capture.Parser(allow_abbrev=False, description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter, epilog=f"""Run on Threadripper under agent-admit and cpu-slot (CPU_SLOT_COUNT).
Set TMPDIR to checkout scratch. Vanadium needs both pinned WPT targets and sources.
  unshare -Urn python3 -B oracle/harness/engine-page/sample.py --engine ../vanadium --browser ./manganese
  Add --area dom/abort to compare every document in that area, including observations.
  Use --contracts to check every protected document. A missing pass exits with status 1.
  --canary runs every document with live controls, reference readiness and decoded pixels.
  Narrow it with --area or --contracts. Partial runs give no overall score.

Ctrl-C interrupts the current case and exits by SIGINT (130) after cleanup.
A second Ctrl-C forces exit. Restart the comparison from the beginning.

{capture.FOOTER}""")
    here = Path(__file__).resolve()
    wpt = Path(capture.__file__).parent
    modules = [here, here.with_suffix('.jaq'), Path(journey.__file__), Path(renderer_pool.__file__), wpt / 'capture.py', wpt / 'local.py',
               wpt / 'references.py', wpt / 'resources_linux.py', capture.ROOT / 'oracle/launch/cdp.py']
    modules.extend([Path(pixels.__file__), wpt.parent / 'png/corpus.py'])
    revision = hashlib.sha256(b''.join(path.read_bytes() for path in modules)).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version',
                        version=f'%(prog)s 1 (source sha256 {revision})' + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    renderer_pool.add_limits(parser)
    parser.add_argument('--engine', action='append', type=Path, required=True, help='Vanadium checkout (required once)')
    parser.add_argument('--browser', action='append', type=Path, required=True, help='browser executable to test (required once)')
    parser.add_argument('--canary', action='count', default=0, help='verify controls and compare all documents unless narrowed')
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
    if args.canary > 1:
        parser.error('provide --canary at most once')
    scope = args.scope[0] if args.scope else (Scope.CANARY if args.canary else Scope.SAMPLE)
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
    canary = Canary(tree, browser_digest(browser)) if args.canary else None
    if canary is not None:
        print(f'canary {revision} browser sha256 {canary.digest}', flush=True)

    with renderer_pool.budget(args.limits), capture.serve(tree) as origin:
        first = compare(browser, origin, plans, canary=canary)
    if scope is Scope.CANARY:
        for area in sorted({key[0] for key in plans}):
            print(summary(area, {key: item for key, item in plans.items() if key[0] == area}, first))
        print(coverage(plans, first))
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
