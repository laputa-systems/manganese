"""Capture repeatable WPT testharness results or static reference comparisons."""

import argparse
import base64
from collections.abc import Callable, Iterator
from contextlib import contextmanager
import csv
from enum import IntEnum, StrEnum
import hashlib
from http.client import HTTPException
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from queue import SimpleQueue
import re
import signal
import socket
import subprocess
import sys
import tempfile
from threading import Thread
import time
from urllib.parse import parse_qsl, unquote, urlsplit

from references import Basis, Decision, encode_pairs, inventory
from resources_linux import require_host, resource

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
sys.path.insert(0, str(ROOT / 'oracle/harness/session-storage'))
from restore import start
from cdp import Cdp, CdpError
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

class Status(IntEnum):
    PASS = 0
    FAIL = 1
    TIMEOUT = 2
    NOTRUN = 3
    PRECONDITION_FAILED = 4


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


def escaped_body(body: bytes) -> bytes:
    """Match the pinned FileAPI echo endpoint, including its final CRLF substitution."""
    escaped = bytearray()
    for byte in body:
        if byte < 32 or byte >= 127:
            escaped.extend(b'\\x%02x' % byte)
        else:
            if byte == ord('\\'):
                escaped.append(byte)
            escaped.append(byte)
    return bytes(escaped).replace(b'\\x0d\\x0a', b'\r\n')


@contextmanager
def serve(tree: Path) -> Iterator[str]:
    missing: SimpleQueue[str] = SimpleQueue()

    class Handler(BaseHTTPRequestHandler):
        timeout = 10

        def parse_request(self) -> bool:
            if not super().parse_request():
                return False
            try:
                url = urlsplit(self.path)
            except ValueError:
                self.send_error(400)
                return False
            self.delay: float | None = None
            for key, value in parse_qsl(url.query, keep_blank_values=True):
                if key != 'pipe':
                    continue
                delay = re.fullmatch(r'trickle\(d([0-9]+(?:\.[0-9]+)?)\)', value)
                if self.delay is not None or not delay or float(delay[1]) > 5:
                    self.send_error(501)
                    return False
                self.delay = float(delay[1])
            self.decoded_path = unquote(url.path)
            return True

        def send_error(self, code: int, message: str | None = None, explain: str | None = None) -> None:
            missing.put(f'{self.command} {getattr(self, "path", "")} ({code})')
            super().send_error(code, message, explain)

        def do_POST(self) -> None:
            if self.decoded_path != '/FileAPI/file/resources/echo-content-escaped.py':
                self.send_error(404)
                return
            lengths = self.headers.get_all('Content-Length', [])
            content_type = self.headers.get('Content-Type', 'NO')
            if ('Transfer-Encoding' in self.headers or len(lengths) != 1 or len(lengths[0]) > 7
                    or not lengths[0].isascii() or not lengths[0].isdigit() or not content_type.isprintable()):
                self.send_error(400)
                return
            length = int(lengths[0])
            if length > 1 << 20:
                self.send_error(413)
                return
            try:
                body = self.rfile.read(length)
            except OSError:
                self.send_error(400)
                return
            if len(body) != length:
                self.send_error(400)
                return
            self.respond({'Content-Type': 'text/plain; charset=UTF-8', 'X-Request-Method': 'POST',
                          'X-Request-Content-Length': lengths[0], 'X-Request-Content-Type': content_type},
                         escaped_body(body))

        def do_GET(self) -> None:
            path = self.decoded_path
            if path == '/favicon.ico':
                self.send_response(204)
                self.end_headers()
                return
            try:
                response = resource(tree, path.removeprefix('/'))
            except (OSError, HTTPException) as error:
                missing.put(f'GET {self.path}: {error}')
                self.send_error(500)
                return
            if response is None:
                self.send_error(404)
                return
            fields, data = response
            if path == '/resources/testharnessreport.js':
                data = REPORT
            self.respond(fields, data)

        def respond(self, fields: dict[str, str], data: bytes) -> None:
            self.send_response(200)
            for key, value in fields.items():
                self.send_header(key, value)
            if self.delay is None:
                self.send_header('Content-Length', str(len(data)))
            elif 'cache-control' not in fields:
                self.send_header('Cache-Control', 'no-cache, no-store, must-revalidate')
                self.send_header('Pragma', 'no-cache')
                self.send_header('Expires', '0')
            self.end_headers()
            if self.delay is not None:
                time.sleep(self.delay)
            try:
                self.wfile.write(data)
            except (BrokenPipeError, ConnectionResetError):
                if self.delay is None:
                    raise

        def log_message(self, *_args: object) -> None:
            pass

    trial_error = None
    with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
        server.daemon_threads = False
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f'http://127.0.0.1:{server.server_port}'
        except (ValueError, RuntimeError) as error:
            trial_error = error
        finally:
            server.shutdown()
            thread.join()
    if not missing.empty():
        failures = set()
        while not missing.empty():
            failures.add(missing.get_nowait())
        message = f'unsupported or missing WPT resources: {", ".join(sorted(failures))}'
        if trial_error is not None:
            raise ValueError(f'{trial_error}\n{message}') from trial_error
        raise ValueError(message)
    if trial_error is not None:
        raise trial_error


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


class NavigationFailure(StrEnum):
    UNSUPPORTED = 'unsupported page feature'
    TIMEOUT = 'timed out'
    DISCONNECTED = 'unexpected end of file'
    FAILED = 'failed'


class NavigationError(RuntimeError):
    def __init__(self, reply: dict[str, object]) -> None:
        super().__init__(f'could not navigate: {reply}')
        self.reason = str(reply.get('errorText') or 'missing loader ID')
        try:
            self.kind = NavigationFailure(self.reason)
        except ValueError:
            self.kind = NavigationFailure.FAILED
        self.cleanup_failed = False


@contextmanager
def visit(client: Cdp, url: str) -> Iterator[str]:
    target = client.send('Target.createTarget', {'url': 'about:blank'})['targetId']
    page = None
    failure = None
    try:
        page = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
        if not isinstance(page, str) or not page:
            raise RuntimeError('missing page session')
        client.send('Page.enable', session=page)
        client.send('Page.setLifecycleEventsEnabled', {'enabled': True}, session=page)
        client.send('Emulation.setDeviceMetricsOverride',
                    {'width': 800, 'height': 600, 'deviceScaleFactor': 1, 'mobile': False}, session=page)
        reply = client.send('Page.navigate', {'url': url}, session=page)
        if reply.get('errorText') or not reply.get('loaderId'):
            raise NavigationError(reply)
        deadline = time.monotonic() + 15
        while True:
            event = client.wait_event('Page.lifecycleEvent', session=page, timeout=deadline - time.monotonic())
            if event.get('loaderId') == reply['loaderId'] and event.get('name') == 'load':
                break
        yield page
    except BaseException as error:
        failure = error
        raise
    finally:
        try:
            client.send('Target.closeTarget', {'targetId': target})
            if page is not None:
                detached = client.wait_event('Target.detachedFromTarget', timeout=10)
                if detached.get('sessionId') != page:
                    raise RuntimeError('unexpected page session detached')
        except (OSError, RuntimeError, ValueError) as error:
            if failure is None:
                raise
            if isinstance(failure, (NavigationError, CdpError)):
                failure.cleanup_failed = True
            failure.add_note(f'closing page also failed: {error}')


def document(client: Cdp, url: str) -> Cases:
    with visit(client, url) as page:
        return results(client.evaluate(page, 'window.__wptResult', timeout=20))


READY = """
(async () => {
    await document.fonts.ready;
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    return innerWidth === 800 && innerHeight === 600 && devicePixelRatio === 1 &&
           !document.documentElement.classList.contains('reftest-wait') &&
           !document.getAnimations().some(a => a.playState === 'running') &&
           !Array.from(document.fonts).some(f => f.status === 'error');
})()
"""

PIXELS = """
(async data => {
    const png = Uint8Array.from(atob(data), c => c.charCodeAt(0));
    const bitmap = await createImageBitmap(new Blob([png], {type: 'image/png'}));
    if (bitmap.width !== 800 || bitmap.height !== 600) return null;
    const context = new OffscreenCanvas(800, 600).getContext('2d');
    context.drawImage(bitmap, 0, 0);
    bitmap.close();
    const pixels = context.getImageData(0, 0, 800, 600).data;
    const hash = await crypto.subtle.digest('SHA-256', pixels);
    return Array.from(new Uint8Array(hash), n => n.toString(16).padStart(2, '0')).join('');
})
"""


def frame(client: Cdp, url: str) -> str:
    with visit(client, url) as page:
        if client.evaluate(page, READY, timeout=15) is not True:
            raise ValueError('reference document is animated or not ready at 800 by 600')
        data = client.send('Page.captureScreenshot', {'format': 'png'}, session=page)['data']
        if not isinstance(data, str) or not base64.b64decode(data, validate=True).startswith(b'\x89PNG\r\n\x1a\n'):
            raise ValueError('expected a PNG screenshot')
        digest = client.evaluate(page, f'{PIXELS}({json.dumps(data)})', timeout=10)
        if not isinstance(digest, str) or len(digest) != 64 or set(digest) - set('0123456789abcdef'):
            raise ValueError('could not read reference pixels')
        return digest


def read_pages[Result](client: Cdp, profile: str, origin: str, paths: list[str],
                       read: Callable[[Cdp, str], Result]) -> dict[str, Result]:
    def crashed() -> bool:
        return any(event.get('method') == 'Inspector.targetCrashed' for event in client.events)

    output: dict[str, Result] = {}
    for path in paths:
        try:
            output[path] = read(client, origin + '/' + path)
        except (OSError, ValueError, RuntimeError) as error:
            reason = 'timed out' if isinstance(error, TimeoutError) else str(error)
            if crashed():
                reason = f'renderer crashed: {reason}'
            detail = '\n'.join([reason, *getattr(error, '__notes__', ())])
            raise RuntimeError(f'{profile} profile, {path}: {detail}') from error
        else:
            if crashed():
                raise RuntimeError(f'{profile} profile, {path}: renderer crashed')
        finally:
            client.events.clear()
    return output


def replay[Result](browser: Path, profile: Path, origin: str, paths: list[str],
                   read: Callable[[Cdp, str], Result]) -> dict[str, Result]:
    process, client = start(browser, profile, False)
    try:
        output = read_pages(client, profile.name, origin, paths, read)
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
           *, decisions: str | None = None) -> str:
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


def standard_cases(pages: Pages, decisions: str) -> set[tuple[str, str]]:
    required: set[tuple[str, str]] = set()
    seen: set[tuple[str, str]] = set()
    for row in decisions.splitlines():
        decision, path, selection, checksum = row.split('\t')
        failed = sorted(name for name, status in pages.get(path, {}).items() if status is Status.FAIL)
        names: list[str] = []
        last = 0
        for span in selection.split(','):
            first, dash, stop = span.partition('-')
            start = int(first)
            end = int(stop) if dash else start
            canonical = f'{start}-{end}' if start < end else str(start)
            if not last < start <= end <= len(failed) or span != canonical:
                raise ValueError(f'invalid failure selection for {path}: {span}')
            names.extend(failed[start - 1:end])
            last = end
        encoded = json.dumps(names, ensure_ascii=False, separators=(',', ':')).encode(errors='surrogatepass')
        if hashlib.sha256(encoded).hexdigest() != checksum:
            raise ValueError(f'standard decision names changed for {path}')
        keys = {(path, name) for name in names}
        if not seen.isdisjoint(keys):
            raise ValueError(f'overlapping standard decisions for {path}')
        seen.update(keys)
        if Decision(decision) is Decision.REQUIRE:
            required.update(keys)
    return required


def recorded(selection: Path, decisions: Path) -> tuple[list[str], str, str]:
    reference = selection.read_text(encoding='utf-8').splitlines()
    if len(reference) < 2:
        raise ValueError('empty WPT reference')
    report_hash, decision_hash = reference[0].split()
    data = decisions.read_bytes()
    if hashlib.sha256(data).hexdigest() != decision_hash:
        raise ValueError(f'standard decisions changed in {decisions.name}')
    return reference[1:], report_hash, data.decode('utf-8')


def documents(tree: Path, paths: list[str]) -> None:
    if not paths:
        raise ValueError('empty document set')
    if len(paths) != len(set(paths)):
        raise ValueError('duplicate document')
    for path in paths:
        if (not path.isprintable() or not path.endswith('.html') or '.https.' in path
                or resource(tree, path) is None):
            raise ValueError(f'expected a static WPT document inside the checkout: {path}')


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
    source = Path(__file__)
    modules = (source, source.with_name('references.py'), source.with_name('resources_linux.py'))
    revision = hashlib.sha256(b''.join(module.read_bytes() for module in modules)).hexdigest()[:12]
    version = f'%(prog)s 1 (source sha256 {revision})'
    parser.add_argument('-v', '--version', action='version',
                        version=version + ('\n' + FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('--engine', required=True, type=Path, action='append', metavar='DIR',
                        help='Vanadium checkout containing sources.tsv and the pinned WPT tree (required once)')
    parser.add_argument('--target', action='count', default=0,
                        help='emit the verified Vanadium target instead of JSON (recorded documents only)')
    parser.add_argument('--references', action='count', default=0,
                        help='compare static reference pairs at 800 by 600 instead of testharness cases')
    parser.add_argument('documents', nargs='*',
                        help='WPT paths or CSS directories with --references, omit to verify the recorded set')
    args = parser.parse_args(sys.argv[1:] or ['-h'])
    if len(args.engine) != 1:
        parser.error('--engine must be provided exactly once')
    if args.target > 1 or (args.target and args.documents):
        parser.error('--target may be given once and only without document arguments')
    if args.references > 1:
        parser.error('--references may be given only once')
    require_host()
    try:
        tree, pin = pinned_tree(args.engine[0])
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        parser.error(f'--engine: {error}')
    try:
        paths = args.documents
        expected = None
        decisions = None
        if not paths:
            selection = source.with_name('references.txt' if args.references else 'static.txt')
            rules = source.with_name('standard-refs.tsv' if args.references else 'standard.tsv')
            paths, expected, verified = recorded(selection, rules)
            if args.target:
                decisions = verified
        pairs = inventory(tree, paths) if args.references else []
        if pairs:
            paths = sorted({path for pair in pairs for path in (pair.path, pair.reference)})
        documents(tree, paths)
    except (ValueError, OSError) as error:
        parser.error(f'documents: {error}')
    if {name for _, name in socket.if_nameindex()} != {'lo'}:
        raise RuntimeError('run in an isolated network namespace with only loopback up')
    with tempfile.TemporaryDirectory() as staging:
        browser = verified_root(frozen_archive('hydrogen-r2-amd64', Path(staging))) / 'chromium'
    digest = verify_browser(browser)
    with serve(tree) as origin, tempfile.TemporaryDirectory() as scratch:
        first = Path(scratch) / 'first'
        second = Path(scratch) / 'second'
        if pairs:
            output = encode_pairs(pin, digest, pairs, replay(browser, first, origin, paths, frame),
                                  replay(browser, second, origin, paths, frame), expected, decisions=decisions)
        else:
            output = encode(pin, digest, replay(browser, first, origin, paths, document),
                            replay(browser, second, origin, paths, document), expected, decisions=decisions)
    sys.stdout.write(output)


if __name__ == '__main__':
    try:
        run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'capture.py: {error}')
