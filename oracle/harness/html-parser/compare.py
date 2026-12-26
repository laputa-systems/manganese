"""Compare the same parser inputs against two fresh frozen-browser profiles."""

from pathlib import Path
import json
import socket
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'wpt'))
import capture


def read(client: capture.Cdp, url: str) -> list[str]:
    with capture.visit(client, url) as page:
        if client.evaluate(page, capture.READY, timeout=15) is not True:
            raise RuntimeError(f'page did not load: {url}')
        return client.evaluate(page, """(async () => {
            const input = await (await fetch(location.href)).text();
            const inert = new DOMParser().parseFromString(input, 'text/html');
            return [inert, document].map(doc => '<!DOCTYPE html>' + doc.documentElement.outerHTML);
        })()""")


def compare() -> None:
    if {name for _, name in socket.if_nameindex()} != {'lo'}:
        raise ValueError('run in a local loopback network namespace')
    subprocess.run(['ip', 'link', 'set', 'lo', 'up'], check=True, timeout=5)
    if len(sys.argv) != 2:
        raise ValueError('expected the path to parser-probe')
    with tempfile.TemporaryDirectory() as staging:
        browser = capture.verified_root(capture.frozen_archive('hydrogen-r2-amd64', Path(staging))) / 'chromium'
    print('Hydrogen', capture.verify_browser(browser))
    cases = json.loads((HERE / 'fixtures.json').read_text(encoding='utf-8'))
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch)
        pages = root / 'pages'
        pages.mkdir()
        for name, markup in cases.items():
            if not name.replace('-', '').isalnum():
                raise ValueError(f'invalid fixture name: {name!r}')
            (pages / f'{name}.html').write_text('<!doctype html>' + markup + '\n', encoding='utf-8')
        paths = sorted(path.name for path in pages.glob('*.html'))
        if len(paths) != 58:
            raise ValueError('incomplete fixture set')
        with capture.serve(pages) as origin:
            first = capture.replay(browser, root / 'one', origin, paths, read)
            second = capture.replay(browser, root / 'two', origin, paths, read)
        if first != second or set(first) != set(paths):
            raise ValueError('unrepeatable or incomplete browser result')
        result = subprocess.run([sys.argv[1], 'dom', *(pages / path for path in paths)],
                                stdout=subprocess.PIPE, check=True, text=True, timeout=60)
        rows = [line.split('\t') for line in result.stdout.splitlines()]
        if [row[0] for row in rows] != paths or any(len(row) != 4 for row in rows):
            raise ValueError('adapter omitted, reordered or duplicated a document')
        for index, mode in enumerate(['inert', 'navigation']):
            for column, candidate in enumerate(['Vanadium', 'Ladybird', 'html5ever'], 1):
                failed = [row[0] for row in rows if row[column] != first[row[0]][index].encode().hex()]
                print(mode, candidate, len(rows) - len(failed), '/', len(rows), 'missed', *failed)


if __name__ == '__main__':
    capture.run_interruptible(compare, force_on_second=True)
