"""Check persistent storage isolation and quota recovery across three browser starts."""
from enum import StrEnum
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

import journey
import renderer_pool


class Stage(StrEnum):
    WRITE = 'write'
    RECLAIM = 'reclaim'
    CHECK = 'check'


FILL = """
(() => {
    const area = localStorage;
    area.setItem('shared', 'alpha');
    for (let i = 0; i < 19; ++i) area.setItem('pad'+i, '茶'.repeat(256*1024));
    try { area.setItem('shared', 'x'.repeat(384*1024)); }
    catch (e) { return [e.name, area.getItem('shared'), area.length].join('|'); }
    return 'no quota error';
})()
"""
RECLAIM = """
(() => {
    const area = localStorage;
    if (area.length !== 20 || area.getItem('shared') !== 'alpha'
        || area.getItem('pad0') !== '茶'.repeat(256*1024)) return 'lost data';
    area.removeItem('pad0');
    area.setItem('shared', 'x'.repeat(384*1024));
    if (area.getItem('shared') !== 'x'.repeat(384*1024)) return 'replacement failed';
    area.clear();
    return String(area.length);
})()
"""


def web(client: journey.capture.Cdp, urls: tuple[str, str], stage: Stage) -> None:
    with journey.capture.visit(client, urls[0]) as first, journey.capture.visit(client, urls[0]) as sibling:
        read = "String(localStorage.getItem('shared'))"
        if stage is Stage.WRITE:
            if journey.text(client, sibling, read) != 'null':
                raise ValueError('unexpected state on first start')
            if journey.text(client, first, FILL) != 'QuotaExceededError|alpha|20':
                raise ValueError('failed replacement did not preserve the first origin')
            if journey.text(client, sibling, read) != 'alpha':
                raise ValueError('sibling did not read the committed value')
        elif stage is Stage.RECLAIM:
            if journey.text(client, first, RECLAIM) != '0' or journey.text(client, sibling, read) != 'null':
                raise ValueError('failed to reuse quota or propagate clear')
        elif journey.text(client, sibling, 'String(localStorage.length)') != '0':
            raise ValueError('cleared area reappeared')
    with journey.capture.visit(client, urls[1]) as other:
        if stage is Stage.WRITE:
            if journey.text(client, other, 'String(localStorage.length)') != '0':
                raise ValueError('second origin read first origin storage')
            journey.text(client, other, "localStorage.setItem('shared','beta'); 'written'")
        observed = journey.text(client, other, "localStorage.length+'|'+localStorage.getItem('shared')")
        if observed != '1|beta':
            raise ValueError(f'unrelated origin storage during {stage}: {observed!r}')


def extensions(client: journey.capture.Cdp, roots: list[Path], stage: Stage) -> None:
    for root in roots:
        url = f'chrome-extension://{journey.extension_path_id(root)}/settings.html'
        with journey.capture.visit(client, url) as page:
            if root == roots[-1]:
                if journey.text(client, page, 'typeof chrome.storage') != 'undefined':
                    raise ValueError('storage exposed without permission')
                continue
            read = "chrome.storage.local.get({shared:null}).then(v => JSON.stringify(v.shared))"
            if stage is Stage.WRITE:
                if client.evaluate(page, read) != 'null':
                    raise ValueError('unexpected initial extension value')
                client.evaluate(page, f"chrome.storage.local.set({{shared:{json.dumps(root.name)}}}).then(()=>true)")
            expected = None if root == roots[0] and stage is Stage.CHECK else root.name
            if client.evaluate(page, read) != json.dumps(expected):
                raise ValueError(f'incorrect area for {root.name} during {stage}')
            if stage is Stage.RECLAIM and root == roots[0]:
                client.evaluate(page, "chrome.storage.local.remove('shared').then(()=>true)")
                if client.evaluate(page, read) != 'null':
                    raise ValueError('removed extension value still present')


def exercise(browser: Path, hydrogen: bool, directory: Path, urls: tuple[str, str]) -> None:
    profile = directory / 'profile'
    profile.mkdir(mode=0o700)
    roots = [directory / name for name in ('catalog', 'orders', 'plain')]
    for root in roots:
        root.mkdir()
        manifest = {'manifest_version': 3, 'name': root.name, 'version': '1', 'options_page': 'settings.html'}
        if root != roots[-1]:
            manifest['permissions'] = ['storage']
        (root / 'settings.html').write_text('<!doctype html><title>Settings</title>')
        (root / 'manifest.json').write_text(json.dumps(manifest))
    for stage in Stage:
        if hydrogen:
            def control(client: journey.capture.Cdp, _: str) -> None:
                for root in roots:
                    installed = client.send('Extensions.loadUnpacked', {'path': str(root)})
                    if installed['id'] != journey.extension_path_id(root):
                        raise ValueError('wrong installation')
                web(client, urls, stage)
                extensions(client, roots, stage)
            journey.capture.replay(browser, profile, '', [stage.value], control)
        else:
            with renderer_pool.delegated() as groups:
                with journey.connected(browser, profile, extensions=tuple(roots)) as client:
                    web(client, urls, stage)
                    extensions(client, roots, stage)
                renderer_pool.wait_empty(groups)
                if list(groups.glob('page-*')):
                    raise ValueError('renderer groups survived shutdown')
        print(stage, 'web and extension areas verified', flush=True)


def main() -> None:
    parser = journey.capture.Parser(description=__doc__, allow_abbrev=False,
        epilog=f"""On Threadripper set TMPDIR to checkout scratch. Use cpu-slot outside agent-admit
        and unshare -Urn. Native runs require 384 MiB with no swap, Hydrogen requires a short profile path.
        Exit 1 on failure, 2 on invalid arguments. Ctrl-C cancels (130). Restart with a fresh profile.
        {journey.capture.FOOTER}""")
    digest = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {digest})')
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--hydrogen', type=Path, help='frozen r2 chromium launcher')
    mode.add_argument('--browser', type=Path, help='native executable')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('run under cpu-slot with TMPDIR set to checkout scratch')
    browser = args.hydrogen or args.browser
    if not browser.is_file() or not os.access(browser, os.X_OK):
        parser.error('provide an executable browser')
    journey.prepare_loopback()
    if args.hydrogen:
        print('Hydrogen r2 chrome sha256', journey.capture.verify_browser(browser), flush=True)
    else:
        with browser.open('rb') as binary:
            print('browser sha256', hashlib.file_digest(binary, 'sha256').hexdigest(), flush=True)
    assets = {'/menu': ('text/html', b'<!doctype html><title>Store</title><link rel=icon href=data:,>')}
    with tempfile.TemporaryDirectory() as directory, journey.application('', assets=assets) as a, journey.application('', assets=assets) as b:
        exercise(browser, args.hydrogen is not None, Path(directory), (a[0], b[0]))


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'storage_reopen.py: {error}')
