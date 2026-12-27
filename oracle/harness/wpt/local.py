"""Replay a small identical set of HTML documents without testharness.js."""

import argparse
from collections.abc import Iterator
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time

import capture
from resources_linux import ladybird_environment, prepare_loopback

HERE = Path(__file__).resolve().parent


def digest(binary: Path) -> str:
    with binary.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def fixtures(root: Path) -> tuple[dict[str, str], set[str]]:
    return write_pages(root, json.loads((HERE / 'local.json').read_text(encoding='utf-8')))


def write_pages(root: Path, cases: object) -> tuple[dict[str, str], set[str]]:
    required: set[str] = set()
    expected: dict[str, str] = {}
    if not isinstance(cases, list):
        raise ValueError('expected a list of browser contracts')
    for index, case in enumerate(cases, 1):
        match case:
            case {'name': str(stem), 'markup': str(body), 'read': str(expression),
                  'expected': str(result), 'required': bool(blocking)} if len(case) == 5:
                name = stem + '.html'
            case _:
                raise ValueError(f'invalid browser contract at row {index}')
        if name in expected or not re.fullmatch(r'[a-z0-9-]+\.html', name):
            raise ValueError(f'invalid fixture name: {name!r}')
        expected[name] = result
        if blocking:
            required.add(name)
        markup = '<!doctype html><meta charset=utf-8><body>' + body
        script = """
            var observed;
            window.addEventListener('load', function() {
                try {
                    var a = document.getElementById('a');
                    observed = String(EXPRESSION);
                } catch (error) {
                    observed = 'exception:' + error.name;
                }
                if (window.internals) window.internals.signalTestIsDone(observed);
            });
        """.replace('EXPRESSION', expression)
        (root / name).write_text(markup + '<script>' + script + '</script>', encoding='utf-8')
    if not required:
        raise ValueError('empty browser contract set')
    return expected, required


def read(client: capture.Cdp, url: str) -> str | None:
    try:
        with capture.visit(client, url) as page:
            result = client.send('Runtime.evaluate', {'expression': 'observed', 'returnByValue': True}, session=page)
            text = result.get('result', {}).get('value')
            if 'exceptionDetails' in result or not isinstance(text, str):
                raise ValueError(f'no observation for {url}: {result}')
            return text
    except capture.NavigationError as error:
        if error.kind is capture.NavigationFailure.UNSUPPORTED and not error.cleanup_failed:
            return None
        raise


def endpoint(process: subprocess.Popen[bytes], fd: int) -> str:
    end = time.monotonic() + 10
    while time.monotonic() < end:
        line, newline, _ = os.pread(fd, 4096, 0).partition(b'\n')
        if newline or len(line) == 4096 or process.poll() is not None:
            if not newline or not line.startswith(b'DevTools listening on ws://127.0.0.1:'):
                raise RuntimeError(f'bad Manganese endpoint: {line!r}')
            return line.removeprefix(b'DevTools listening on ').decode()
        time.sleep(.02)
    raise TimeoutError('Manganese did not publish its endpoint')


def native(browser: Path, origin: str, names: list[str]) -> dict[str, str | None]:
    with tempfile.TemporaryFile() as log, subprocess.Popen([browser, '--headless', '--remote-debugging-address=127.0.0.1',
                           '--remote-debugging-port=0', 'about:blank'], stdin=subprocess.DEVNULL,
                          stderr=log, start_new_session=True) as process:
        try:
            client = capture.Cdp(endpoint(process, log.fileno()))
            try:
                rows = capture.read_pages(client, 'Manganese', origin, names, read)
                client.send('Browser.close')
                if process.wait(timeout=10) != 0:
                    raise RuntimeError('Manganese did not shut down cleanly')
                return rows
            finally:
                client.close()
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()


def bird_replay(source: Path, pages: Path, work: Path, names: list[str]) -> dict[str, str]:
    tree = work / 'tests'
    for kind in ['Accessibility', 'Layout', 'Ref', 'Crash', 'Screenshot']:
        (tree / kind / 'input').mkdir(parents=True)
    (tree / 'Text/input').mkdir(parents=True)
    (tree / 'Text/expected').mkdir()
    for directory in ['Fixtures', 'test-web', 'Text/input/wpt-import/_wpttools', 'Ref/input/wpt-import/fonts']:
        target = tree / directory
        target.parent.mkdir(parents=True, exist_ok=True)
        target.symlink_to((source / 'Tests/LibWeb' / directory).resolve(strict=True), target_is_directory=True)
    for name in names:
        (tree / 'Text/input' / name).write_bytes((pages / name).read_bytes())
    env = ladybird_environment(source)
    for key in ['HOME', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME', 'XDG_RUNTIME_DIR', 'TMPDIR']:
        directory = work / key
        directory.mkdir(mode=0o700)
        env[key] = str(directory)
    command = [source / 'Build/release/bin/test-web', '--test-path', tree, '--results-dir', work / 'results',
               '--test-concurrency', '1', '--rebaseline']
    with subprocess.Popen(command, env=env, cwd=source, start_new_session=True, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as process:
        try:
            output, _ = process.communicate(timeout=120)
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
    if process.returncode:
        logs = [log.read_bytes()[-1024:] for log in (work / 'results').glob('*.stderr')]
        raise RuntimeError(f'Ladybird exited {process.returncode}: {output[-4096:]!r}, fixtures: {logs!r}')
    files = tree / 'Text/expected'
    if {p.stem + '.html' for p in files.glob('*.txt')} != set(names):
        raise ValueError(f'incomplete Ladybird observation set: {output[-4096:]!r}')
    return {name: (files / Path(name).with_suffix('.txt')).read_text(encoding='utf-8').rstrip('\n') for name in names}


def repeated[T](engine: str, first: T, second: T) -> T:
    if first != second:
        raise ValueError(f'{engine} results changed across profiles')
    return first


def ladybird(source: Path, root: Path, pages: Path, names: list[str]) -> dict[str, str]:
    pin = (HERE / 'ladybird.rev').read_text(encoding='ascii').strip()
    revision = subprocess.check_output(['git', '-C', source, 'rev-parse', 'HEAD'], timeout=10).decode().strip()
    if revision != pin or subprocess.check_output(['git', '-C', source, 'status', '--porcelain'], timeout=30):
        raise ValueError(f'expected clean Ladybird {pin}')
    print('Ladybird', revision, digest(source / 'Build/release/bin/test-web'))
    return repeated('Ladybird', bird_replay(source, pages, root / 'bird1', names),
                    bird_replay(source, pages, root / 'bird2', names))


@contextmanager
def workspace() -> Iterator[Path]:
    previous = os.environ['TMPDIR']
    with tempfile.TemporaryDirectory(prefix='wpt-', dir=previous) as scratch:
        directory = Path(scratch).resolve()
        short = Path.home() / '.s' / directory.name
        short.parent.mkdir(parents=True, exist_ok=True)
        short.symlink_to(directory, target_is_directory=True)
        try:
            os.environ['TMPDIR'] = str(short)
            yield short
        finally:
            os.environ['TMPDIR'] = previous
            if short.is_symlink() and short.readlink() == directory:
                short.unlink()


def report(expected: dict[str, str], required: set[str], engines: dict[str, dict[str, str | None]]) -> None:
    for engine, rows in engines.items():
        if rows.keys() != expected.keys():
            raise ValueError(f'incomplete or unexpected {engine} observations')
    for name in sorted(expected):
        row = {engine: rows[name] for engine, rows in engines.items()}
        print(json.dumps(dict(case=name, expected=expected[name], required=name in required, **row), ensure_ascii=True))
    for engine, rows in engines.items():
        print(engine, sum(rows[name] == expected[name] for name in expected), '/', len(expected))
    failures = sorted(name for name in required if engines['manganese'][name] != expected[name])
    if failures:
        raise ValueError(f'lost browser contracts: {failures}')


def hydrogen() -> Path:
    with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as staging:
        browser = capture.verified_root(capture.frozen_archive('hydrogen-r2-amd64', Path(staging))) / 'chromium'
    print('Hydrogen', capture.verify_browser(browser))
    return browser


def compare(manganese: Path, bird: Path | None) -> None:
    prepare_loopback()
    browser = hydrogen()
    print('Manganese', digest(manganese))
    with workspace() as root:
        pages = root / 'pages'
        pages.mkdir()
        expected, required = fixtures(pages)
        names = sorted(expected)
        with capture.serve(pages) as origin:
            control = repeated('Hydrogen', capture.replay(browser, root / 'one', origin, names, read),
                               capture.replay(browser, root / 'two', origin, names, read))
            current = repeated('Manganese', native(manganese, origin, names), native(manganese, origin, names))
        engines = {'hydrogen': control, 'manganese': current}
        if bird is not None:
            engines['ladybird'] = ladybird(bird, root, pages, names)
        else:
            print('Ladybird skipped. Use --ladybird DIR for a three-browser replay.')
        report(expected, required, engines)


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""On Threadripper in a loopback-only namespace, for example:
  python3 -B oracle/harness/wpt/local.py --browser ./manganese --ladybird ./ladybird

Use TMPDIR for profiles and MANGANESE_STORE for the local artifact store.
Ctrl-C stops the current replay, cleans up and exits by SIGINT (130 in a shell).
A second Ctrl-C forces exit. Rerun from the beginning after interruption.

{capture.FOOTER}""")
    modules = (Path(__file__), HERE / 'local.json', HERE / 'ladybird.rev', HERE / 'capture.py', HERE / 'resources_linux.py')
    revision = hashlib.sha256(b''.join(module.read_bytes() for module in modules)).hexdigest()[:12]
    version = f'%(prog)s 1 (source sha256 {revision})'
    parser.add_argument('-v', '--version', action='version',
                        version=version + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('--browser', required=True, type=Path, action='append', metavar='FILE',
                        help='Manganese executable (required once)')
    parser.add_argument('--ladybird', type=Path, action='append', metavar='DIR',
                        help='include the pinned Ladybird test-web build from this checkout')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if len(args.browser) != 1 or len(args.ladybird or []) > 1:
        parser.error('supply --browser once and --ladybird at most once')
    if not os.getenv('TMPDIR'):
        parser.error('set TMPDIR to checkout scratch')
    compare(args.browser[0].resolve(strict=True), args.ladybird[0].resolve(strict=True) if args.ladybird else None)


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'local.py: {error}')
