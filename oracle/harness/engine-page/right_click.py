"""Exercise the pinned Allow Right-Click component through the suite popup."""

import argparse
from functools import partial
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from typing import Literal

import desktop_extension
from journey import (
    SUITE_KEY, application, capture, connected, desktop_session, expect_paths, extension_target, open_popup,
    peer_address, peer_click, peer_ctrl, peer_key, prepare_loopback, presented_png, quit_window, renderer_pool,
    screenshot_png, text, wait_color, window_process, worker_session,
)
from settings import ASSETS, IDENTITY, POPUP, button_center, install_current, install_full, press

DASHBOARD = {
    'features/chatgpt/dashboard.css': '9269039b50dd060111339915bf7d831d02488884b8a3097e12d6bd4a5483eb4c',
    'features/chatgpt/dashboard.html': '8959e1ea3bf1e689f020ff4fd56c656c63c47b237898e721f71a1309085417a0',
    'features/chatgpt/dashboard.js': '1777e45f319e9ae83cc994354cf9a73a062de98b6a2925f24a9371d90a482863',
}
OPENER = '4dc483ae0d0ca2ba2392f7f2f79dc0bf37e70a48d41ac75fbcd45ffb020e8e8c'
INJECT = {
    'inject/allow-right-click/core.js': 'de5098c4b013e126573c3bf2585149a00a0f66b08a28938dd9d94274a9dd19de',
    'inject/allow-right-click/mouse.js': '9382ddb4368e42b604c673c931607fbb9bf1060f8e2e4b2258d331297864dc0c',
    'inject/allow-right-click/styles.js': '59dd2a775e2aaa3105c72fedd86e46401bad95771f2044f1e53b9695b92056c1',
    'inject/allow-right-click/listen/isolated.js': '712887fdb236e3be757f0aff9197030d72d565f0c06a71f2e4df2f73a58609ed',
    'inject/allow-right-click/listen/main.js': '9f5d8d1834dac396e08eb91ac2320f07cfe7cd3b731fbc7b6105af7ce2dde58f',
    'inject/allow-right-click/user-select/isolated.js': 'cb352a3d9f91e9c3f6ee8af0c25c99c41e3d60a5faff9225f98719b9f4ceef7e',
    'inject/allow-right-click/user-select/main.js': 'a14a268f46d6d3a939b51e3d7207848d021d6b2d692f99cabf766509d8f7c2ec',
}
SOURCE = 'f5fb76c5f23f929f341c969688b41adda5fc9293454abb395e1b29cd44a5b7ce'

# Run the original component as a module with the two suite message routes.
ENTRY = """
const activeTabs = new Set();
const arc = createAllowRightClickBackground({
    setActive(tab, state) { if (state) activeTabs.add(tab); else activeTabs.delete(tab); }
});
chrome.runtime.onMessage.addListener((request, sender, reply) => {
    if (arc.isMessage(request)) {
        arc.handleMessage(request, sender);
        reply({ok: true});
        return false;
    }
    const tab = request.tabId;
    const fail = error => reply({ok: false, error: String(error)});
    if (request.kind === "allow-right-click/toggle") {
        arc.toggle(tab).then(() => reply({ok: true}), fail);
        return true;
    }
    if (request.kind === "allow-right-click/status") {
        arc.readStatus(tab).then(value => {
            if ((value === "ready") !== activeTabs.has(tab)) return fail("wrong action state");
            reply({status: value === "ready" ? "on" : value === "removed" ? "off" : ""});
        }, fail);
        return true;
    }
    return false;
});
"""


def package(suite: Path, root: Path, full: bool, organizer: bool) -> None:
    if full:
        install_full(suite, root)
    assets = ASSETS | POPUP | INJECT
    if organizer:
        assets.update(DASHBOARD)
    for name, checksum in assets.items():
        data = (suite / name).read_bytes()
        if hashlib.sha256(data).hexdigest() != checksum:
            raise ValueError(f'expected production asset {name} at extensions 7e3cbdc')
        if not full:
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_bytes(data)
    if full:
        return
    source = (suite.parent.parent / 'extension-allow-right-click/src/background.ts').read_bytes()
    if hashlib.sha256(source).hexdigest() != SOURCE:
        raise ValueError('expected Allow Right-Click at extensions 7e3cbdc')
    if organizer:
        opener = (suite.parent.parent / 'extension-chatgpt/src/background.ts').read_bytes()
        if hashlib.sha256(opener).hexdigest() != OPENER:
            raise ValueError('expected ChatGPT Organizer at extensions 7e3cbdc')
        start = opener.index(b'export const chatgptDashboardPath')
        end = opener.index(b'export function isChatgptMessage')
        source += b'\n' + opener[start:end] + b"""
chrome.runtime.onMessage.addListener((request, sender, reply) => {
    if (request.kind !== 'chatgpt/open-dashboard') return false;
    openChatgptDashboard().then(() => reply({ok: true}), error => reply({error: String(error)}));
    return true;
});
"""
    module = subprocess.run(['node', Path(__file__).with_name('strip-types.mjs')], input=source,
                            stdout=subprocess.PIPE, check=True, timeout=15).stdout
    (root / 'worker.js').write_bytes(module + ENTRY.encode())
    manifest = {
        'name': 'Browser Extensions', 'version': '0.1.0', 'key': SUITE_KEY, 'manifest_version': 3,
        'action': {'default_popup': 'popup.html', 'default_title': 'Browser Extensions'},
        'permissions': ['activeTab', 'scripting'], 'background': {'service_worker': 'worker.js', 'type': 'module'},
    }
    if organizer:
        manifest['permissions'].append('storage')
    (root / 'manifest.json').write_text(json.dumps(manifest), encoding='utf-8')


def wait_for(client: capture.Cdp, session: str, expression: str, expected: str, timeout: int = 8) -> None:
    deadline = time.monotonic() + timeout
    while (state := text(client, session, expression)) != expected:
        if time.monotonic() >= deadline:
            raise ValueError(f'expected {expected!r}, got {state!r} from {expression!r}')
        time.sleep(.04)


def evict(client: capture.Cdp, *, hydrogen: bool, attached: tuple[str, str] | None = None) -> str:
    worker, session = attached if attached is not None else worker_session(client, IDENTITY)
    if text(client, session, "String(globalThis.lifecycleProbe = 42)") != '42':
        raise ValueError('could not mark the installed worker')
    # Hydrogen reports Inspector.targetCrashed if the debugger stays attached.
    if hydrogen:
        client.send('Target.detachFromTarget', {'sessionId': session})
    if not client.send('Target.closeTarget', {'targetId': worker})['success']:
        raise ValueError('worker did not close')
    if client.wait_event('Target.detachedFromTarget', timeout=6).get('sessionId') != session:
        raise ValueError('wrong worker detached')
    try:
        client.send('Runtime.evaluate', {'expression': 'globalThis.lifecycleProbe'}, session=session)
    except capture.CdpError as error:
        if error.error.get('code') != -32001:
            raise
    else:
        raise ValueError('retired worker session answered')
    deadline = time.monotonic() + 6
    while any(item['targetId'] == worker for item in client.send('Target.getTargets')['targetInfos']):
        if time.monotonic() >= deadline:
            raise ValueError('worker still listed after close')
        time.sleep(.04)
    return worker


def check_script_grant(client: capture.Cdp, page: str, *, granted: bool) -> None:
    _, worker = worker_session(client, IDENTITY)
    text(client, worker, """globalThis.scriptDecision = 'pending';
    (async () => {
        const active = (await chrome.tabs.query({})).filter(tab => tab.active);
        if (active.length !== 1) throw new Error('expected a single active tab');
        return chrome.scripting.executeScript({
            target: {tabId:active[0].id}, func: () => document.title = 'Changed'
        }).then(frames => frames.length === 1 && frames[0].frameId === 0 && frames[0].result === 'Changed'
                    ? 'granted' : 'invalid result',
                error => Object.getPrototypeOf(error) === Error.prototype ? 'denied' : 'invalid rejection');
    })().then(value => scriptDecision = value, () => scriptDecision = 'probe failed'); ''""")
    wait_for(client, worker, 'scriptDecision', 'granted' if granted else 'denied')
    client.send('Target.detachFromTarget', {'sessionId': worker})
    if client.wait_event('Target.detachedFromTarget', timeout=6).get('sessionId') != worker:
        raise ValueError('wrong worker detached after scripting check')
    if text(client, page, 'document.title') != ('Changed' if granted else 'Orders'):
        raise ValueError('page title disagrees with the script grant')
    if granted:
        text(client, page, "document.title = 'Orders'")


def exercise(
    client: capture.Cdp, desktop: tuple[Path, Path] | None = None, *,
    mode: Literal['component', 'full', 'current'], hydrogen: bool,
) -> None:
    menu = b"""<!doctype html><title>Orders</title><link rel=icon href=data:,>
        <p id=order style="user-select:none">Tea</p>
        <script>document.querySelector('#order').oncontextmenu = event => event.preventDefault();</script>"""
    witness = """(() => {
        const order = document.getElementById('order');
        const event = new MouseEvent('contextmenu', {cancelable:true, bubbles:true});
        order.dispatchEvent(event);
        const direct = new MouseEvent('contextmenu', {cancelable:true});
        direct.preventDefault();
        if (event.defaultPrevented !== direct.defaultPrevented) return 'inconsistent cancellation';
        return [event.defaultPrevented, order.style.userSelect, typeof window.pointers].join('/');
    })()"""
    original = 'true/none/undefined'
    with application('', assets={'/menu': ('text/html', menu)}) as (url, requests, _, _), capture.visit(client, url) as page:
        wait_for(client, page, witness, original)
        if mode == 'current':
            check_script_grant(client, page, granted=False)
            if text(client, page, witness) != original:
                raise ValueError('a denied injection changed the page')
            print('script denied before the action grant', flush=True)
        retired = None
        for state, expected in [('Not active', 'false/initial/undefined'), ('On for this tab', original), ('Off for this tab', None)]:
            target, popup = open_popup(client, IDENTITY, url, 'dl' if mode == 'current' else 'Browser Extensions')
            wait_for(client, popup, "document.querySelector('[data-arc-state]')?.textContent ?? ''", state)
            if desktop is not None:
                presented_png(desktop[1], screenshot_png(client, popup))
            if retired is not None:
                worker, session = worker_session(client, IDENTITY)
                if (not hydrogen and worker == retired) or text(client, session, 'typeof globalThis.lifecycleProbe') != 'undefined':
                    raise ValueError('worker replacement reused its target or global')
                client.send('Target.detachFromTarget', {'sessionId': session})
                if client.wait_event('Target.detachedFromTarget', timeout=6).get('sessionId') != session:
                    raise ValueError('wrong inspection session detached')
                retired = None
                print('replacement worker has fresh globals and reports the retained tab state', flush=True)
            if expected:
                press(client, popup, 'arc-toggle', desktop)
            elif desktop is not None:
                peer_key(desktop[0], 1)
            else:
                client.send('Target.closeTarget', {'targetId': target})
            if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != popup:
                raise ValueError('wrong popup detached')
            if expected:
                wait_for(client, page, witness, expected)
            print('right-click', state, text(client, page, witness), flush=True)
            if mode != 'component' and state == 'Not active':
                if mode == 'current':
                    check_script_grant(client, page, granted=True)
                    print('same script granted after activation', flush=True)
                retired = evict(client, hydrogen=hydrogen)
        expect_paths(requests, '/menu')


def standalone_action(browser: Path, tools: Path, root: Path) -> None:
    menu = b"""<!doctype html><title>Orders</title><link rel=icon href=data:,>
        <style>html{background:#36547b}body{margin:0}button{width:220px;height:90px}</style>
        <button id=order style="user-select:none">Check selection</button>
        <script>
        order.onclick = input => {
            if (!input.isTrusted || typeof window.pointers !== 'undefined') return;
            const event = new MouseEvent('contextmenu', {cancelable:true});
            event.preventDefault();
            if (event.defaultPrevented && order.style.userSelect === 'none')
                document.documentElement.style.background='#864476';
            if (!event.defaultPrevented && order.style.userSelect === 'initial')
                document.documentElement.style.background='#07745f';
        };
        </script>"""
    load = f'--load-extension={root}'
    with application('', assets={'/menu': ('text/html', menu)}) as (url, requests, _, _):
        with desktop_session(browser, tools, load) as (client, runtime, output), capture.visit(client, url):
            _, popup = open_popup(client, IDENTITY, url, 'Browser Extensions')
            wait_for(client, popup, "document.querySelector('[data-arc-state]')?.textContent ?? ''", 'Not active')
            reference = screenshot_png(client, popup)
            presented_png(output, reference)
            x, y = button_center(client, popup, 'arc-toggle')
            peer_key(runtime, 1)
            if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != popup:
                raise ValueError('wrong reference popup detached')
        expect_paths(requests, '/menu')
        with window_process(browser, tools, load) as (process, fd, runtime, output):
            wait_color(output, bytes.fromhex('ffffffff'))
            peer_ctrl(runtime, 38)
            peer_address(runtime, url)
            peer_key(runtime, 28)
            expect_paths(requests, '/menu')
            wait_color(output, bytes.fromhex('36547bff'))
            peer_click(runtime, 60, 31)
            wait_color(output, bytes.fromhex('864476ff'))
            peer_ctrl(runtime, 18, shift=True)
            presented_png(output, reference)
            peer_key(runtime, 1)
            wait_color(output, bytes.fromhex('864476ff'))
            peer_ctrl(runtime, 18, shift=True)
            presented_png(output, reference)
            peer_click(runtime, round(x), round(y))
            wait_color(output, bytes.fromhex('864476ff'))
            peer_click(runtime, 60, 31)
            wait_color(output, bytes.fromhex('07745fff'))
            quit_window(process, fd, runtime)
            if not requests.empty():
                raise ValueError('unexpected request during the keyboard action')
        print('Ctrl+Shift+E opened the installed suite, Escape dismissed it and a trusted toggle worked without CDP', flush=True)


def exercise_organizer(
    client: capture.Cdp, desktop: tuple[Path, Path] | None = None, *, full: bool, chats: bool,
) -> None:
    address = f'chrome-extension://{IDENTITY}/features/chatgpt/dashboard.html'
    menu = b'<!doctype html><title>Orders</title><link rel=icon href=data:,>'
    with application('', assets={'/menu': ('text/html', menu)}) as (url, requests, _, _), capture.visit(client, url) as first:
        worker = None

        def activate() -> str:
            nonlocal worker
            _, popup = open_popup(client, IDENTITY, url, 'Browser Extensions')
            wait_for(client, popup, "document.querySelector('[data-arc-state]')?.textContent ?? ''", 'Not active')
            if desktop is not None:
                presented_png(desktop[1], screenshot_png(client, popup))
            if chats and worker is None:
                from organizer import ORIGIN
                _, worker = worker_session(client, IDENTITY)
                client.send('Fetch.enable', {'patterns': [{'urlPattern': ORIGIN + '/*'}]}, session=worker)
            press(client, popup, 'chatgpt-dashboard', desktop)
            if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != popup:
                raise ValueError('wrong popup detached')
            return extension_target(client, address, 'ChatGPT Organizer')

        def close_dashboard() -> None:
            if not client.send('Target.closeTarget', {'targetId': target})['success']:
                raise ValueError('dashboard did not close')

        target = activate()
        try:
            page = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
            state = "document.querySelector('.status')?.textContent ?? ''"
            if worker is not None:
                from organizer import exercise as preview
                preview(client, worker, page, desktop)
            elif full:
                wait_for(client, page, state, "Couldn't reach ChatGPT. Check your connection, then reload the page.", timeout=65)
            else:
                wait_for(client, page, state, 'The message port closed before a response was received.')
            if text(client, page, "document.styleSheets.length + '|' + (typeof navigator.locks?.request)") != '1|function':
                raise ValueError('expected the installed stylesheet and the Web Locks API')
            if desktop is not None:
                presented_png(desktop[1], screenshot_png(client, page))
            client.send('Page.bringToFront', session=first)
            if activate() != target:
                raise ValueError('the second action did not select the existing dashboard')
            if desktop is not None:
                presented_png(desktop[1], screenshot_png(client, page))
            print('Organizer', text(client, page, state), 'same target on second activation', flush=True)
        except BaseException as failure:
            try:
                close_dashboard()
            except Exception as cleanup:
                failure.add_note(f'Closing the dashboard also failed: {cleanup}')
            raise
        close_dashboard()
        if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != page:
            raise ValueError('wrong dashboard detached')
        expect_paths(requests, '/menu')


def suite_parser(source: str, description: str | None, example: str) -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=description, formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=f"""Example
  %(prog)s --browser ./manganese --suite ./dist/extension-suite{example}

Use the private loopback harness in README.md. Ctrl-C requests cleanup
and exits by SIGINT (130 in a shell). A second Ctrl-C forces exit.
Rerun from the beginning after interruption.

{capture.FOOTER}""",
    )
    revision = hashlib.sha256(Path(source).read_bytes()).hexdigest()[:12]
    version = f'%(prog)s 1 (source sha256 {revision})'
    parser.add_argument('-v', '--version', action='version',
                        version=version + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument('--browser', type=Path, help='combined static Manganese executable')
    target.add_argument('--hydrogen', type=Path, help='pinned Hydrogen r2 executable')
    parser.add_argument('--suite', type=Path, required=True, help='production dist/extension-suite from extensions 7e3cbdc unless the selected mode names another pin')
    parser.add_argument('--tinyland', type=Path, help='drive the browser through native Wayland input')
    return parser


def main() -> None:
    parser = suite_parser(__file__, __doc__, ' --full --organizer --chats')
    parser.add_argument('--organizer', action='store_true', help='open the installed ChatGPT Organizer twice offline')
    parser.add_argument('--full', action='store_true', help='install the complete suite instead of just Allow Right-Click')
    parser.add_argument('--current', action='store_true', help='test the installed extensions a5b5f69e action across restarts')
    parser.add_argument('--chats', action='store_true', help='serve three local read-only Organizer chats with --full --organizer')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if args.tinyland and not args.browser:
        parser.error('--tinyland requires --browser')
    if args.chats and not (args.full and args.organizer):
        parser.error('--chats requires --full --organizer')
    if args.current and (not args.browser or args.full or args.organizer or args.chats):
        parser.error('--current requires --browser and cannot be combined with legacy modes')
    prepare_loopback()
    with tempfile.TemporaryDirectory() as directory:
        profile = Path(directory) / 'profile'
        profile.mkdir(mode=0o700)
        root = Path(directory).resolve() / 'extension-files'
        if args.current:
            install_current(args.suite.resolve(strict=True), root)
            print('verified complete extensions a5b5f69e suite', flush=True)
            with renderer_pool.delegated():
                for launch in ('first launch', 'same profile restart'):
                    with connected(args.browser, profile, extensions=(root,)) as client:
                        expected = {'id': IDENTITY, 'name': 'dl', 'version': '0.1.0', 'path': str(root), 'enabled': True}
                        observed = client.send('Extensions.getExtensions').get('extensions')
                        if observed != [expected]:
                            raise ValueError(f'wrong installed suite inventory: {observed!r}')
                        print('current suite installed on', launch, flush=True)
                        exercise(client, mode='current', hydrogen=False)
                if args.tinyland:
                    desktop_extension.exercise(args.browser, args.tinyland.resolve(strict=True), root, profile)
            return
        package(args.suite.resolve(strict=True), root, args.full, args.organizer)
        check = (partial(exercise_organizer, full=args.full, chats=args.chats) if args.organizer else
                 partial(exercise, mode='full' if args.full else 'component', hydrogen=bool(args.hydrogen)))
        print('full suite' if args.full else 'component', 'Organizer' if args.organizer else 'Allow Right-Click', flush=True)
        if args.hydrogen:
            print('Hydrogen r2', capture.verify_browser(args.hydrogen), flush=True)

            def run(client: capture.Cdp, _: str) -> None:
                installed = client.send('Extensions.loadUnpacked', {'path': str(root)})
                if installed['id'] != IDENTITY:
                    raise ValueError('unexpected extension ID')
                check(client)
            capture.replay(args.hydrogen, profile, '', ['organizer' if args.organizer else 'right-click'], run)
        elif args.tinyland:
            with renderer_pool.delegated(), desktop_session(
                args.browser, args.tinyland.resolve(strict=True), f'--user-data-dir={profile}', f'--load-extension={root}',
            ) as (client, runtime, output):
                check(client, (runtime, output))
            if args.full and not args.organizer:
                with renderer_pool.delegated():
                    standalone_action(args.browser, args.tinyland.resolve(strict=True), root)
        else:
            with renderer_pool.delegated(), connected(args.browser, profile, extensions=(root,)) as client:
                check(client)


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'right_click.py: {error}')
