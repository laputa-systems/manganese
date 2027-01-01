"""Exercise optional host consent in a local installed MV3 package."""

import argparse
import base64
import hashlib
import json
from pathlib import Path
import sys
import tempfile

from journey import (
    banner, capture, enqueue, extension_path_id, installed_session, peer_ctrl, peer_key, prepare_loopback,
    presented_png, renderer_pool, screenshot_png, striped_png, text, wait_for_navigation, worker_session,
)
from right_click import evict, wait_for
from settings import IDENTITY, install_current, press


EXACT = 'https://notes.example/*'
ALL = 'https://*/*'
ITEM = 'https://notes.example/item'
OTHER = 'https://cdn.notes.example/item'
Desktop = tuple[Path, Path]


def install(root: Path, *, optional: bool) -> None:
    manifest = {
        'manifest_version': 3, 'name': 'Notebook', 'version': '1.0',
        'options_page': 'options.html', 'permissions': ['activeTab', 'scripting'],
        'action': {'default_title': 'Save', 'default_popup': 'popup.html'},
        'background': {'type': 'module', 'service_worker': 'worker.js'},
    }
    if optional:
        manifest['optional_host_permissions'] = [ALL]
    (root / 'manifest.json').write_text(json.dumps(manifest), encoding='utf-8')
    (root / 'popup.html').write_text('<!doctype html><title>Save</title>', encoding='utf-8')
    (root / 'options.html').write_text("""<!doctype html><title>Notebook</title>
        <button data-site>Read notes</button><button data-all>Read all sites</button>
        <script src="options.js"></script>""", encoding='utf-8')
    (root / 'options.js').write_text("""
        globalThis.permission = (op, origin) => chrome.permissions[op]({origins: [origin]});
        for (const button of document.querySelectorAll('button')) {
            button.onclick = async () => {
                const origin = button.hasAttribute('data-site') ? 'https://notes.example/*' : 'https://*/*';
                globalThis.answer = 'waiting';
                try {
                    const first = permission('request', origin);
                    const second = permission('request', origin);
                    answer = JSON.stringify(await Promise.all([first, second]));
                } catch (error) {
                    answer = error.message;
                }
            };
        }
        globalThis.answer = 'ready';
    """, encoding='utf-8')
    (root / 'worker.js').write_text("""
        chrome.runtime.onMessage.addListener((message, sender, respond) => {
            chrome.permissions.contains({origins: [message]}).then(respond, () => respond('failed'));
            return true;
        });
    """, encoding='utf-8')


def expect(client: capture.Cdp, session: str, expression: str, expected: object) -> None:
    value = client.evaluate(session, expression, timeout=6)
    if type(value) is not type(expected) or value != expected:
        raise ValueError(f'{expression} gave {value!r}, expected {expected!r}')


def expect_worker(client: capture.Cdp, worker: str, expression: str, expected: object) -> None:
    # Worker sessions support synchronous evaluation. Observe completion in a later turn.
    text(client, worker, f"""globalThis.probe = 'waiting';
        ({expression}).then(v => probe = JSON.stringify(v), e => probe = String(e)); 'started'""")
    wait_for(client, worker, "probe", json.dumps(expected))


def contains(client: capture.Cdp, page: str, origin: str, allowed: bool) -> None:
    expect(client, page, f"permission('contains', '{origin}')", allowed)
    expect(client, page, f"chrome.runtime.sendMessage('{origin}')", allowed)


def intercept(client: capture.Cdp, session: str) -> None:
    client.send('Fetch.enable', {'patterns': [{'urlPattern': url} for url in (ITEM, OTHER)]}, session=session)


def start_read(client: capture.Cdp, worker: str, url: str, *, authorized: bool) -> None:
    script = f"""globalThis.readResult = 'waiting';
        fetch('{url}', {{credentials: 'omit'}})
            .then(async response => readResult = await response.text(), () => readResult = 'denied'); 'started'"""
    text(client, worker, script)
    if not authorized:
        wait_for(client, worker, 'readResult', 'denied', timeout=3)
        if any(event.get('method') == 'Fetch.requestPaused' and event.get('sessionId') == worker
               for event in client.events):
            raise ValueError('a withheld request reached the network interceptor')


def pause(client: capture.Cdp, session: str, url: str) -> str:
    event = client.wait_event('Fetch.requestPaused', session=session, timeout=5)
    request, identifier = event['request'], event['requestId']
    match request:
        case {'url': str() as address, 'method': 'GET', 'headers': dict() as headers} if address == url:
            if any(not isinstance(name, str) or name.lower() in {'cookie', 'authorization'} for name in headers):
                raise ValueError('expected credential-free headers')
            if isinstance(identifier, str) and identifier:
                return identifier
    raise ValueError(f'expected a paused GET of {url} with a request ID')


def fulfill(client: capture.Cdp, session: str, request: str, mime: str, body: bytes) -> None:
    client.send('Fetch.fulfillRequest', {
        'requestId': request, 'responseCode': 200,
        'responseHeaders': [{'name': 'Content-Type', 'value': mime}],
        'body': base64.b64encode(body).decode(),
    }, session=session)


def read(client: capture.Cdp, worker: str, url: str, *, png: bool = False) -> None:
    start_read(client, worker, url, authorized=True)
    request = pause(client, worker, url)
    if png:
        fulfill(client, worker, request, 'image/png', striped_png(indexed=True))
        wait_for(client, worker, 'readResult', 'denied')
    else:
        fulfill(client, worker, request, 'application/json', b'{"note":17}')
        wait_for(client, worker, 'readResult', '{"note":17}')


def no_tab_access(client: capture.Cdp, worker: str) -> None:
    expect_worker(client, worker, """chrome.tabs.query({}).then(tabs => {
        globalThis.before = tabs.map(t => t.id);
        return true;
    })""", True)
    with capture.visit(client, 'data:text/html,blank') as page:
        intercept(client, page)
        navigation = enqueue(client, page, 'Page.navigate', {'url': ITEM})
        fulfill(client, page, pause(client, page, ITEM), 'text/html',
                b'<title>Notebook entry</title><link rel=icon href=data:,>')
        wait_for_navigation(client, page, navigation)
        wait_for(client, page, 'document.title', 'Notebook entry')
        expect_worker(client, worker, """(async () => {
            const tabs = (await chrome.tabs.query({})).filter(t => !before.includes(t.id));
            if (tabs.length !== 1 || tabs[0].url || tabs[0].title) return 'visible';
            try {
                await chrome.scripting.executeScript({target: {tabId: tabs[0].id}, func: () => document.title});
                return 'injected';
            } catch { return 'denied'; }
        })()""", 'denied')


def open_prompt(client: capture.Cdp, page: str, desktop: Desktop, *, all_sites: bool = False) -> bytes:
    presented_png(desktop[1], screenshot_png(client, page))
    text(client, page, "answer = 'ready'")
    press(client, page, 'all' if all_sites else 'site', desktop)
    frame = banner(desktop[1])
    wait_for(client, page, 'answer', 'waiting')
    return frame


def withdrawn(client: capture.Cdp, page: str, desktop: Desktop) -> None:
    for expire in (False, True):
        open_prompt(client, page, desktop)
        if not expire:
            expect(client, page, f"permission('remove', '{EXACT}')", True)
        wait_for(client, page, 'answer', '[false,false]', timeout=10)
        presented_png(desktop[1], screenshot_png(client, page))
        peer_ctrl(desktop[0], 34, shift=True)
        contains(client, page, EXACT, False)
    print('withdrawn and expired prompts ignored late approval', flush=True)


def prompt(client: capture.Cdp, page: str, desktop: Desktop, *, allow: bool, all_sites: bool = False) -> bytes:
    runtime = desktop[0]
    frame = open_prompt(client, page, desktop, all_sites=all_sites)
    if allow:
        peer_ctrl(runtime, 34, shift=True)
    else:
        peer_key(runtime, 1)
    wait_for(client, page, 'answer', '[true,false]' if allow else '[false,false]')
    return frame


def inspect(browser: Path, root: Path, tools: Path | None, *, optional: bool) -> None:
    identity = extension_path_id(root)
    url = f'chrome-extension://{identity}/options.html'
    with installed_session(browser, root, tools) as (client, desktop):
        with capture.visit(client, url) as page:
            wait_for(client, page, 'globalThis.answer ?? ""', 'ready')
            expect(client, page, 'typeof chrome.permissions?.contains', 'function')
            contains(client, page, EXACT, False)
            target, worker = worker_session(client, identity)
            intercept(client, worker)
            start_read(client, worker, ITEM, authorized=False)
            expect(client, page, """Promise.all([
                {origins: []}, {origins: ['http://notes.example/*']}, {origins: ['https://*.example/*']},
                {origins: ['https://notes.example/path']}, {origins: ['https://notes.example/*'], permissions: []}
            ].map(d => chrome.permissions.request(d).then(() => false, e => e instanceof TypeError)))""", [True] * 5)
            request = f"chrome.permissions.request({{origins:['{EXACT}']}}).then(value => value, () => false)"
            expect(client, page, request, False)
            expect_worker(client, worker, request, False)
            press(client, page, 'site', None)
            wait_for(client, page, 'answer', '[false,false]')
            contains(client, page, EXACT, False)
            if desktop is None or not optional:
                if desktop is not None:
                    presented_png(desktop[1], screenshot_png(client, page))
                    text(client, page, "answer = 'ready'")
                    press(client, page, 'site', desktop)
                    wait_for(client, page, 'answer', '[false,false]')
                print(f'fresh install with optional hosts={optional} refused unapproved access', flush=True)
                return
            withdrawn(client, page, desktop)
            exact_frame = prompt(client, page, desktop, allow=False)
            contains(client, page, EXACT, False)
            start_read(client, worker, ITEM, authorized=False)
            prompt(client, page, desktop, allow=True)
            contains(client, page, EXACT, True)
            contains(client, page, ALL, False)
            start_read(client, worker, OTHER, authorized=False)
            read(client, worker, ITEM)
            read(client, worker, ITEM, png=True)
            print('native denial and single-use exact grant, credential-free JSON, subdomain and PNG denied', flush=True)
            start_read(client, worker, ITEM, authorized=True)
            held = pause(client, worker, ITEM)
            expect(client, page, f"permission('remove', '{EXACT}')", True)
            prompt(client, page, desktop, allow=True)
            fulfill(client, worker, held, 'application/json', b'{"note":88}')
            wait_for(client, worker, 'readResult', 'denied')
            read(client, worker, ITEM)
            expect(client, page, f"permission('remove', '{EXACT}')", True)
            contains(client, page, EXACT, False)
            start_read(client, worker, ITEM, authorized=False)
            if exact_frame == prompt(client, page, desktop, allow=True, all_sites=True):
                raise ValueError('the wildcard and exact prompts were indistinguishable')
            contains(client, page, ALL, True)
            read(client, worker, OTHER)
            no_tab_access(client, worker)
            expect_worker(client, worker, f"chrome.permissions.remove({{origins:['{ALL}']}})", True)
            contains(client, page, EXACT, False)
            start_read(client, worker, OTHER, authorized=False)
            retired = evict(client, hydrogen=False, attached=(target, worker))
        with capture.visit(client, url) as reopened:
            wait_for(client, reopened, 'globalThis.answer ?? ""', 'ready')
            contains(client, reopened, ALL, False)
            current, worker = worker_session(client, identity)
            if current == retired:
                raise ValueError('the original worker answered after eviction')
            intercept(client, worker)
            start_read(client, worker, ITEM, authorized=False)
            print('revocation survived regrant of a held read, tab close and worker restart, activeTab stayed separate', flush=True)
            prompt(client, reopened, desktop, allow=True)
            contains(client, reopened, EXACT, True)
    with installed_session(browser, root, tools) as (client, _), capture.visit(client, url) as restarted:
        wait_for(client, restarted, 'globalThis.answer ?? ""', 'ready')
        contains(client, restarted, EXACT, False)
        print('a new browser started without the previous session grant', flush=True)


def current_suite(browser: Path, suite: Path, root: Path, tools: Path | None) -> None:
    install_current(suite, root)
    url = f'chrome-extension://{IDENTITY}/options.html'
    checked = "String(document.querySelector('[data-tansu-every-site]').checked)"
    permission = f"chrome.permissions.contains({{origins:['{ALL}']}})"
    with installed_session(browser, root, tools) as (client, desktop), capture.visit(client, url) as page:
        expect(client, page, permission, False)
        wait_for(client, page, checked, 'false')
        if desktop is None:
            print('installed suite started with every-site access withheld', flush=True)
            return
        runtime, output = desktop
        text(client, page, "document.querySelector('[data-tansu-every-site]').scrollIntoView({block:'center'}); 'ready'")
        for grant in (False, True):
            presented_png(output, screenshot_png(client, page))
            press(client, page, 'tansu-every-site', desktop)
            banner(output)
            if grant:
                peer_ctrl(runtime, 34, shift=True)
            else:
                peer_key(runtime, 1)
            wait_for(client, page, checked, str(grant).lower())
            expect(client, page, permission, grant)
        presented_png(output, screenshot_png(client, page))
        press(client, page, 'tansu-every-site', desktop)
        wait_for(client, page, checked, 'false')
        expect(client, page, permission, False)
        print('the installed Tansu checkbox denied, granted and revoked every-site access', flush=True)


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""On Threadripper run in a private network namespace with cpu-slot.
Supply the native browser and optionally the Tinyland tools directory for trusted input.
Ctrl-C closes the local session. A second Ctrl-C forces exit.

{capture.FOOTER}""")
    revision = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {revision})'
                        + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('--browser', type=Path, required=True)
    parser.add_argument('--tinyland', type=Path)
    parser.add_argument('--suite', type=Path, help='also check the pinned a5b5f69e package and its Tansu checkbox')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    prepare_loopback()
    with renderer_pool.delegated(), tempfile.TemporaryDirectory() as directory:
        root = Path(directory).resolve()
        for optional in (False, True):
            install(root, optional=optional)
            inspect(args.browser.resolve(strict=True), root, args.tinyland, optional=optional)
        if args.suite:
            current_suite(args.browser.resolve(strict=True), args.suite.resolve(strict=True), root / 'current', args.tinyland)


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, RuntimeError, ValueError) as error:
        sys.exit(f'optional_hosts.py: {error}')
