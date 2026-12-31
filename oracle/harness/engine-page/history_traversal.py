"""Check script and debugger fragment history plus a canceled redirected navigation."""

import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile

import journey
import renderer_pool
from right_click import wait_for


ASSETS = {
    '/menu': ('text/html', b'<!doctype html><link rel=icon href=data:,><p>before</p>'),
    '/winner': ('text/html', b'<!doctype html><link rel=icon href=data:,><p>winner</p>'),
}


def traverse(client: journey.capture.Cdp, *, script: bool) -> None:
    with journey.application('', assets=ASSETS) as (url, paths, *_), journey.capture.visit(client, url) as page:
        def entries() -> tuple[int, list[tuple[int, str]]]:
            state = client.send('Page.getNavigationHistory', session=page)
            return state['currentIndex'], [(item['id'], item['url']) for item in state['entries']]

        def loader() -> str:
            return client.send('Page.getFrameTree', session=page)['frameTree']['frame']['loaderId']

        client.send('Page.enable', session=page)
        original = loader()
        index, before = entries()
        if index != len(before) - 1 or before[index][1] != url:
            raise ValueError('expected the live page at the end of history')
        journey.text(client, page, """window.marker = document.querySelector('p');
            window.start = history.length; window.changes = 0;
            onhashchange = () => { marker.textContent = location.hash || 'back'; ++changes };
            'ready'""")
        client.events.clear()
        target = url + '#one'
        if script:
            journey.text(client, page, "location.hash='one';'sent'")
        else:
            response = client.send('Page.navigate', {'url': target}, session=page)
            if 'errorText' in response or 'loaderId' in response:
                raise ValueError(f'expected a same-document push: {response}')
        expected = before.copy()
        for step, destination in enumerate((target, url, target), 1):
            cursor = index + step % 2
            if step > 1:
                client.events.clear()
                client.send('Page.navigateToHistoryEntry', {'entryId': expected[cursor][0]}, session=page)
            event = client.wait_event('Page.navigatedWithinDocument', session=page, timeout=5)
            if event['url'] != destination or event['navigationType'] != 'fragment':
                raise ValueError(f'wrong fragment event: {event}')
            visible = 'back' if step == 2 else '#one'
            wait_for(client, page, """[location.href, document.body.innerText.trim(),
                document.querySelector('p') === window.marker, history.length - window.start,
                window.changes].join('|')""", f'{destination}|{visible}|true|1|{step}')
            current, actual = entries()
            if step == 1:
                if actual[-1][0] in {key for key, _ in before}:
                    raise ValueError('fragment reused a history ID')
                expected.append((actual[-1][0], target))
            if loader() != original or current != cursor or actual != expected:
                raise ValueError(f'history or loader changed at step {step}: {current} {actual}')
            if any(event.get('sessionId') == page and event['method'] == 'Page.navigatedWithinDocument'
                   for event in client.events):
                raise ValueError(f'duplicate fragment event at step {step}')
        journey.expect_paths(paths, '/menu')
        if not paths.empty():
            raise ValueError('fragment traversal fetched a new document')
        print('script' if script else 'protocol', 'push, back, forward retained loader, DOM and entries', flush=True)


def cancel(client: journey.capture.Cdp) -> None:
    with journey.application('obsolete', assets=ASSETS, redirects={'/hop': '/winner'}) as (url, paths, release, delivered):
        with journey.capture.visit(client, url) as page:
            try:
                client.send('Page.enable', session=page)
                client.events.clear()
                previous = client.send('Page.getFrameTree', session=page)['frameTree']['frame']['loaderId']
                journey.text(client, page, "window.oldRealm=true;location.assign('/next');'sent'")
                journey.expect_paths(paths, '/menu', '/next')
                client.send('Page.stopLoading', session=page)
                client.events.clear()
                reply = client.send('Page.navigate', {'url': url.removesuffix('menu') + 'hop'}, session=page)
                if not reply.get('loaderId') or 'errorText' in reply:
                    raise ValueError(f'redirect failed: {reply}')
                client.wait_event('Page.loadEventFired', session=page, timeout=5)
                journey.expect_paths(paths, '/hop', '/winner')
            finally:
                release.set()
            if not delivered.wait(5):
                raise ValueError('late response never released')
            winner = url.removesuffix('menu') + 'winner'
            wait_for(client, page, "[location.href,document.body.innerText.trim(),typeof window.oldRealm].join('|')",
                     winner + '|winner|undefined')
            frame = client.send('Page.getFrameTree', session=page)['frameTree']['frame']
            if frame['loaderId'] != reply['loaderId'] or frame['loaderId'] == previous or frame['url'] != winner:
                raise ValueError(f'unexpected redirect document: {frame}')
            state = client.send('Page.getNavigationHistory', session=page)
            recent = [entry['url'] for entry in state['entries'][-2:]]
            if recent != [url, winner] or state['currentIndex'] != len(state['entries']) - 1:
                raise ValueError(f'canceled navigation affected history: {recent}')
            if client.send('Network.getCookies', {'urls': [url]}, session=page)['cookies']:
                raise ValueError('late response committed a cookie')
            print('stopped held response, redirect won, no stale history or cookie', flush=True)


def exercise(client: journey.capture.Cdp) -> None:
    cancel(client)
    traverse(client, script=False)
    traverse(client, script=True)


def main() -> None:
    parser = journey.capture.Parser(description=__doc__, allow_abbrev=False,
        epilog=f"""Set TMPDIR to checkout scratch on Threadripper. Use cpu-slot outside agent-admit,
        then unshare -Urn. Native runs require a 384 MiB no-swap leaf. Allow 2 GiB for Hydrogen.
        Exit 1 on failure, 2 on invalid arguments. Ctrl-C cancels the run (130).
        Discard partial output and restart with a fresh profile. {journey.capture.FOOTER}""")
    sources = (__file__, renderer_pool.__file__, journey.__file__, journey.capture.__file__)
    digest = hashlib.sha256(b''.join(Path(path).read_bytes() for path in sources)).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {digest})')
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--hydrogen', type=Path, help='frozen r2 chromium launcher')
    mode.add_argument('--browser', type=Path, help='native Manganese executable')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if not (args.browser or args.hydrogen).is_file() or not os.access(args.browser or args.hydrogen, os.X_OK):
        parser.error('provide an executable browser')
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('run under cpu-slot with TMPDIR set to checkout scratch')
    journey.prepare_loopback()
    if args.hydrogen:
        print('Hydrogen r2 chrome sha256', journey.capture.verify_browser(args.hydrogen))
        with tempfile.TemporaryDirectory() as profile:
            journey.capture.replay(args.hydrogen, Path(profile), '', ['history-traversal'], lambda client, _: exercise(client))
    else:
        with args.browser.open('rb') as executable:
            print('browser sha256', hashlib.file_digest(executable, 'sha256').hexdigest())
        with renderer_pool.delegated() as groups:
            with journey.connected(args.browser) as client:
                exercise(client)
            renderer_pool.wait_empty(groups)
            if list(groups.glob('page-*')):
                raise ValueError('page groups remained after shutdown')
            print('renderer groups released')


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'history_traversal.py: {error}')
