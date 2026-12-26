"""Capture repeatable testharness.js results for static WPT documents."""

import argparse
from collections.abc import Iterator
from contextlib import contextmanager
import csv
import hashlib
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
from launch import frozen_archive, verified_root
from witness_signals import run_interruptible

REPORT = b"""
window.__wptResult = new Promise(resolve => {
    add_completion_callback((tests, status) => resolve({
        harness: status.status,
        cases: tests.map(test => [test.name, test.status]),
    }));
});
"""
TYPES = {'.js': 'text/javascript', '.html': 'text/html', '.css': 'text/css',
         '.xml': 'application/xml', '.xhtml': 'application/xhtml+xml', '.svg': 'image/svg+xml'}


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
    hashes = [f['sha256'] for f in manifest['files'] if f['path'] == 'chrome']
    if len(hashes) != 1:
        raise ValueError('expected exactly one chrome entry in the frozen manifest')
    expected = hashes[0]
    with browser.open('rb') as binary:
        if hashlib.file_digest(binary, 'sha256').hexdigest() != expected:
            raise ValueError('executable differs from frozen Hydrogen')
    return expected


@contextmanager
def serve(tree: Path) -> Iterator[str]:
    missing: SimpleQueue[str] = SimpleQueue()

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            path = unquote(urlsplit(self.path).path)
            file = (tree / path.lstrip('/')).resolve()
            if path == '/resources/testharnessreport.js':
                data = REPORT
            elif path == '/favicon.ico':
                self.send_response(204)
                self.end_headers()
                return
            elif file.is_relative_to(tree) and file.suffix in TYPES and file.is_file():
                data = file.read_bytes()
            else:
                missing.put(path)
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header('Content-Type', TYPES[file.suffix] + '; charset=utf-8')
            self.send_header('Content-Length', str(len(data)))
            self.send_header('Cache-Control', 'no-store')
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


def results(report: object) -> dict[str, int]:
    if not isinstance(report, dict) or type(report.get('harness')) is not int or report['harness'] != 0:
        raise ValueError(f'incomplete WPT report: {str(report)[:200]}')
    if not isinstance(report.get('cases'), list) or not report['cases']:
        raise ValueError('empty or missing WPT cases')
    cases = {}
    for row in report['cases']:
        if not isinstance(row, list) or len(row) != 2:
            raise ValueError('malformed WPT result')
        name, status = row
        if not isinstance(name, str) or not name or name in cases or type(status) is not int or status not in range(5):
            raise ValueError(f'invalid or duplicate WPT case: {name!r} {status!r}')
        cases[name] = status
    return cases


def capture(browser: Path, profile: Path, origin: str, paths: list[str]) -> dict[str, dict[str, int]]:
    process, client = start(browser, profile, False)
    try:
        output = {}
        for path in paths:
            target = client.send('Target.createTarget', {'url': 'about:blank'})['targetId']
            page = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
            client.send('Page.enable', session=page)
            client.send('Page.setLifecycleEventsEnabled', {'enabled': True}, session=page)
            reply = client.send('Page.navigate', {'url': origin + '/' + path}, session=page)
            deadline = time.monotonic() + 15
            while True:
                event = client.wait_event('Page.lifecycleEvent', session=page, timeout=deadline - time.monotonic())
                if event.get('loaderId') == reply['loaderId'] and event.get('name') == 'load':
                    break
            output[path] = results(client.evaluate(page, 'window.__wptResult', timeout=20))
            client.send('Target.closeTarget', {'targetId': target})
            client.events.clear()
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


def encode(pin: str, digest: str, first: dict, second: dict, expected: str | None) -> str:
    if first != second:
        raise ValueError('WPT results differed across fresh profiles')
    report = {'wpt': pin, 'hydrogen': digest, 'documents': first}
    encoded = json.dumps(report, sort_keys=True, indent=2) + '\n'
    if expected is not None and hashlib.sha256(encoded.encode()).hexdigest() != expected:
        raise ValueError('WPT pin, browser or results changed')
    return encoded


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
        if (not path.endswith('.html') or '.sub.' in path or not file.is_file()
                or file.resolve() != file or not file.is_relative_to(tree) or file.relative_to(tree).as_posix() != path):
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
    parser.add_argument('documents', nargs='*', help='static WPT paths, or omit to verify the recorded set')
    args = parser.parse_args(sys.argv[1:] or ['-h'])
    if len(args.engine) != 1:
        parser.error('--engine must be provided exactly once')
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
        browser = verified_root(frozen_archive('hydrogen-r2-amd64', Path(staging))) / 'chrome'
    digest = verify_browser(browser)
    with serve(tree) as origin, tempfile.TemporaryDirectory() as scratch:
        first = capture(browser, Path(scratch) / 'first', origin, paths)
        second = capture(browser, Path(scratch) / 'second', origin, paths)
    sys.stdout.write(encode(pin, digest, first, second, expected))


if __name__ == '__main__':
    try:
        run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'capture.py: {error}')
