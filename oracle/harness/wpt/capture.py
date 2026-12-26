"""Capture repeatable testharness.js results for static WPT documents."""

import argparse
from collections.abc import Iterator
from contextlib import contextmanager
import csv
from enum import IntEnum, StrEnum
import hashlib
from http.client import parse_headers
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from queue import SimpleQueue
import signal
import socket
import subprocess
import sys
import tempfile
from threading import Thread
import time
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
sys.path.insert(0, str(ROOT / 'oracle/harness/session-storage'))
from restore import start
from cdp import Cdp
from launch import frozen_archive, verified_root
from witness_signals import run_interruptible

REPORT = b"""
setup({output: false});
window.__wptResult = new Promise(resolve => {
    add_completion_callback((tests, status) => resolve({
        harness: status.status,
        cases: tests.map(test => [test.name, test.status]),
    }));
});
"""
TYPES = {'.js': 'text/javascript', '.html': 'text/html', '.css': 'text/css',
         '.xml': 'application/xml', '.xhtml': 'application/xhtml+xml', '.svg': 'image/svg+xml'}


class Status(IntEnum):
    PASS = 0
    FAIL = 1
    TIMEOUT = 2
    NOTRUN = 3
    PRECONDITION_FAILED = 4


class Decision(StrEnum):
    REQUIRE = 'require'
    DEFER = 'defer'


class Basis(StrEnum):
    HYDROGEN = 'hydrogen'
    STANDARD = 'standard'
    OBSERVE = 'observe'


Cases = dict[str, Status]
Pages = dict[str, Cases]


def pinned_tree(engine: Path) -> tuple[Path, str]:
    with (engine / 'sources.tsv').open(encoding='utf-8', newline='') as source:
        pins = [row[2] for row in csv.reader(source, delimiter='\t') if len(row) == 4 and row[0] == 'wpt']
    if len(pins) != 1:
        raise ValueError('expected exactly one WPT entry in sources.tsv')
    pin = pins[0]
    tree = engine / '.work/src/wpt'
    if not (tree / '.git').exists():
        raise ValueError('missing WPT checkout, run make sources in Vanadium')
    git = ['git', '-C', str(tree)]
    if subprocess.check_output([*git, 'rev-parse', 'HEAD'], text=True).strip() != pin:
        raise ValueError('WPT revision differs from sources.tsv')
    if subprocess.check_output([*git, 'status', '--porcelain', '--ignored']):
        raise ValueError('WPT checkout has local changes')
    return tree.resolve(), pin


def verify_browser(browser: Path) -> str:
    manifest = json.loads((ROOT / 'oracle/frozen/amd64-r2/package-manifest.json').read_text())
    digests = {}
    for name, path in [('chromium', browser), ('chrome', browser.with_name('chrome'))]:
        hashes = [f['sha256'] for f in manifest['files'] if f['path'] == name]
        if len(hashes) != 1:
            raise ValueError(f'expected exactly one {name} entry in the frozen manifest')
        with path.open('rb') as binary:
            if path.is_symlink() or hashlib.file_digest(binary, 'sha256').hexdigest() != hashes[0]:
                raise ValueError(f'{name} differs from frozen Hydrogen')
        digests[name] = hashes[0]
    return digests['chrome']


def headers(file: Path) -> dict[str, str] | None:
    if file.suffix not in TYPES or '.sub.' in file.name:
        return None
    result = {'content-type': TYPES[file.suffix]}
    for base in (file.with_name('__dir__'), file):
        dynamic = Path(str(base) + '.sub.headers')
        if dynamic.is_symlink() or dynamic.exists():
            return None
        sidecar = Path(str(base) + '.headers')
        if sidecar.is_symlink() or (sidecar.exists() and not sidecar.is_file()):
            return None
        if sidecar.is_file():
            with sidecar.open('rb') as stream:
                fields = parse_headers(stream)
                if fields.defects or stream.read(1):
                    return None
            for key, value in fields.items():
                name = key.lower()
                if (name not in ('cache-control', 'content-type', 'content-security-policy')
                        or len(fields.get_all(key)) != 1 or not value.isprintable() or '{{' in value):
                    return None
                result[name] = value
    return result


@contextmanager
def serve(tree: Path) -> Iterator[str]:
    missing: SimpleQueue[str] = SimpleQueue()

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            path = unquote(urlsplit(self.path).path)
            file = (tree / path.lstrip('/')).resolve()
            if path == '/favicon.ico':
                self.send_response(204)
                self.end_headers()
                return
            fields = headers(file) if file.is_relative_to(tree) else None
            if fields is None or not file.is_file():
                missing.put(path)
                self.send_error(404)
                return
            data = REPORT if path == '/resources/testharnessreport.js' else file.read_bytes()
            self.send_response(200)
            for key, value in fields.items():
                self.send_header(key, value)
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *_args: object) -> None:
            pass

    with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f'http://127.0.0.1:{server.server_port}'
        finally:
            server.shutdown()
            thread.join()
    if not missing.empty():
        raise ValueError(f'unsupported or missing WPT resource: {missing.get_nowait()}')


def results(report: object) -> Cases:
    if not isinstance(report, dict) or type(report.get('harness')) is not int or report['harness'] != 0:
        raise ValueError(f'incomplete WPT report: {str(report)[:200]}')
    if not isinstance(report.get('cases'), list) or not report['cases']:
        raise ValueError('empty or missing WPT cases')
    cases: Cases = {}
    for row in report['cases']:
        if not isinstance(row, list) or len(row) != 2:
            raise ValueError('malformed WPT result')
        name, status = row
        if not isinstance(name, str) or not name or name in cases or type(status) is not int:
            raise ValueError(f'invalid or duplicate WPT case: {name!r} {status!r}')
        cases[name] = Status(status)
    return cases


def document(client: Cdp, url: str) -> Cases:
    target = client.send('Target.createTarget', {'url': 'about:blank'})['targetId']
    page = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
    client.send('Page.enable', session=page)
    client.send('Page.setLifecycleEventsEnabled', {'enabled': True}, session=page)
    reply = client.send('Page.navigate', {'url': url}, session=page)
    if reply.get('errorText') or not reply.get('loaderId'):
        raise RuntimeError(f'could not navigate: {reply}')
    deadline = time.monotonic() + 15
    while True:
        event = client.wait_event('Page.lifecycleEvent', session=page, timeout=deadline - time.monotonic())
        if event.get('loaderId') == reply['loaderId'] and event.get('name') == 'load':
            break
    cases = results(client.evaluate(page, 'window.__wptResult', timeout=20))
    client.send('Target.closeTarget', {'targetId': target})
    detached = client.wait_event('Target.detachedFromTarget', timeout=10)
    if detached.get('sessionId') != page:
        raise RuntimeError('unexpected page session detached')
    client.events.clear()
    return cases


def capture(browser: Path, profile: Path, origin: str, paths: list[str]) -> Pages:
    process, client = start(browser, profile, False)
    try:
        output: Pages = {}
        for path in paths:
            try:
                output[path] = document(client, origin + '/' + path)
            except TimeoutError as error:
                crashed = any(event.get('method') == 'Inspector.targetCrashed' for event in client.events)
                reason = 'renderer crashed' if crashed else 'timed out'
                raise RuntimeError(f'{profile.name} profile, {path}: {reason}') from error
            except (OSError, ValueError, RuntimeError) as error:
                raise RuntimeError(f'{profile.name} profile, {path}: {error}') from error
        client.send('Browser.close')
        if process.wait(timeout=10) != 0:
            raise RuntimeError('Hydrogen did not shut down cleanly')
        return output
    finally:
        try:
            client.close()
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()


def encode(pin: str, digest: str, first: Pages, second: Pages, expected: str | None,
           *, decisions: Path | None = None) -> str:
    if first != second:
        paths = sorted(path for path in first.keys() | second.keys() if first.get(path) != second.get(path))
        raise ValueError(f'WPT results differed across fresh profiles: {", ".join(paths)}')
    report = {'wpt': pin, 'hydrogen': digest, 'documents': first}
    encoded = json.dumps(report, sort_keys=True, indent=2) + '\n'
    checksum = hashlib.sha256(encoded.encode()).hexdigest()
    if expected is not None and checksum != expected:
        raise ValueError('WPT pin, browser or results changed')
    if decisions is None:
        return encoded
    if expected is None:
        raise ValueError('only a recorded result may become a target')
    required = standard_cases(first, decisions)
    rows = [f'wpt-v1\t{pin}\t{digest}\t{checksum}\n']
    for path, cases in sorted(first.items()):
        for name, status in sorted(cases.items()):
            if status is Status.PASS:
                basis = Basis.HYDROGEN
            elif (path, name) in required:
                basis = Basis.STANDARD
            else:
                basis = Basis.OBSERVE
            units = name.encode('utf-16-be', errors='surrogatepass').hex()
            rows.append(f'{path}\t{basis}\t{units}\n')
    return ''.join(rows)


def standard_cases(pages: Pages, decisions: Path) -> set[tuple[str, str]]:
    required: set[tuple[str, str]] = set()
    seen: set[tuple[str, str]] = set()
    for row in decisions.read_text(encoding='utf-8').splitlines():
        decision, path, name = row.split('\t')
        key = path, name
        if key in seen or pages.get(path, {}).get(name) is not Status.FAIL:
            raise ValueError(f'invalid standard decision for {path}: {name}')
        seen.add(key)
        if Decision(decision) is Decision.REQUIRE:
            required.add(key)
    return required


def documents(tree: Path, paths: list[str]) -> tuple[list[str], str | None]:
    expected = None
    if not paths:
        reference = Path(__file__).with_name('static.txt').read_text(encoding='utf-8').splitlines()
        if len(reference) < 2:
            raise ValueError('empty WPT reference')
        expected, *paths = reference
    if len(paths) != len(set(paths)):
        raise ValueError('duplicate document')
    for path in paths:
        file = tree / path
        if (not path.isprintable() or not path.endswith('.html') or '.https.' in path or not file.is_relative_to(tree)
                or file.resolve() != file or file.relative_to(tree).as_posix() != path
                or not file.is_file() or headers(file) is None):
            raise ValueError(f'expected a static WPT document inside the checkout: {path}')
    return paths, expected


FOOTER = """Maintained by Joshua Li: https://github.com/laputa-systems/manganese
Bugs and features: TODO.md in that repository (follow its AGENTS.md), or its issue tracker.
Agents working for Joshua: record nonblocking problems and continue your task.
If this tool blocks the task, you may fix, test, open and merge a PR under Joshua's
standing instructions. Release only when needed to deliver the verified fix.
Procedure: https://github.com/joshuarli/usr/blob/main/dotfiles/base/.agents/instructions/owned-tools.md"""


class Parser(argparse.ArgumentParser):
    def error(self, message: str) -> None:
        super().error(f'{message}. See {self.prog} -h')


def main() -> None:
    parser = Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                    epilog=f"""On Threadripper inside the isolated loopback namespace:
  python3 -B oracle/harness/wpt/capture.py --engine ../vanadium

Use TMPDIR for profiles and MANGANESE_STORE for the local artifact store.
Ctrl-C stops the current capture, cleans up and exits by SIGINT (130 in a shell).
A second Ctrl-C forces exit. Rerun from the beginning after interruption.

{FOOTER}""")
    revision = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    version = f'%(prog)s 1 (source sha256 {revision})'
    parser.add_argument('-v', '--version', action='version',
                        version=version + ('\n' + FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('--engine', required=True, type=Path, action='append', metavar='DIR',
                        help='Vanadium checkout containing sources.tsv and the pinned WPT tree (required once)')
    parser.add_argument('--target', action='count', default=0,
                        help='emit the verified Vanadium target instead of JSON (recorded documents only)')
    parser.add_argument('documents', nargs='*', help='static WPT paths, or omit to verify the recorded set')
    args = parser.parse_args(sys.argv[1:] or ['-h'])
    if len(args.engine) != 1:
        parser.error('--engine must be provided exactly once')
    if args.target > 1 or (args.target and args.documents):
        parser.error('--target may be given once and only without document arguments')
    try:
        tree, pin = pinned_tree(args.engine[0])
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        parser.error(f'--engine: {error}')
    try:
        paths, expected = documents(tree, args.documents)
    except (ValueError, OSError) as error:
        parser.error(f'documents: {error}')
    if {name for _, name in socket.if_nameindex()} != {'lo'}:
        raise RuntimeError('run in an isolated network namespace with only loopback up')
    with tempfile.TemporaryDirectory() as staging:
        browser = verified_root(frozen_archive('hydrogen-r2-amd64', Path(staging))) / 'chromium'
    digest = verify_browser(browser)
    with serve(tree) as origin, tempfile.TemporaryDirectory() as scratch:
        first = capture(browser, Path(scratch) / 'first', origin, paths)
        second = capture(browser, Path(scratch) / 'second', origin, paths)
    decisions = Path(__file__).with_name('standard.tsv') if args.target else None
    sys.stdout.write(encode(pin, digest, first, second, expected, decisions=decisions))


if __name__ == '__main__':
    try:
        run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'capture.py: {error}')
