"""Exercise the pinned suite's production settings UI across clean browser restarts."""

import argparse
from collections.abc import Iterator
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import shutil
import struct
import tempfile
import time

from journey import (
    SUITE_KEY, application, capture, click, connected, desktop_session, expect_paths, extension_target,
    open_popup, peer_click, peer_command, peer_key,
    prepare_loopback, presented_png, renderer_pool, screenshot_png, text,
)

# Production output at extensions 7e3cbdc. Copy the complete options module graph.
ASSETS = {
    'options.html': 'a9f840bfac21b517cd8106665584374400bfd9bb75568fb69780499ac78667aa',
    'options.js': '34eca4513a77af179cf4d75922adc81412da5d8541a90cfd59fb9e9fd40de6a5',
    'options.css': '7a10fd4b0e1ccb23e44c943d751087640eb8d11f31b4b3790eeb8dd98d5a6f7f',
    'chunks/extension-ui-Bb5irv54.js': '9dd7afc5bca7830d98a5d502914f4eb2bbc8abe34d213b115ae9c3adcc66f263',
}
POPUP = {
    'popup.html': 'b4788c6233022fde77d894e4494b6b91cd917b38d0ec0429d167e136f8e327de',
    'popup.css': 'cf9b822d0f14d2aed9ea2e5cc0a52143bac62dc45f3c04d5616a1bd35e5129f8',
    'popup.js': 'b805bedc9211acce9a9752d8aac0dd4faf6f8004f74a36954ae524534823d4e5',
}
IDENTITY = 'iollcidiekkhoepdpmghaihbjccfkhla'

CURRENT_SUITE = {
    'chunks/settings-BF64ZqpB.js': '6b7a85e276d439f83dc9407acdfa1467305a3ca9f140e95ded3c2ff59f0cb74e',
    'defuddle_wasm_bg.wasm': 'cd17c75f15ca92202d6ec58feac128f4d7ef5df3c3ec0341dbf0e6850e97d3a2',
    'features/chatgpt/dashboard.css': '7e525b2c8f7ecf23dd52abbc41c10be25ae87250b8e8182fb724fa1bc98670e2',
    'features/chatgpt/dashboard.html': '8959e1ea3bf1e689f020ff4fd56c656c63c47b237898e721f71a1309085417a0',
    'features/chatgpt/dashboard.js': 'c46cbed0c18f5c24c981bdcb166b28ded587504e6adf7d51d6dfba23292cf003',
    'features/onefile/offscreen.html': 'beb5dec980c83079d28ffb6736fb2cfd7f507958f248096594fc17f4b68557d0',
    'features/onefile/offscreen.js': '524e4472da724e188eb12e876954503c0c063958265286841fdbcfd976c27e64',
    'icons/128.png': '6d851c0d44b3fd734c025e8b405ee035114065275c7bda249bbbcde40bbbd1e0',
    'icons/16.png': '19619610a174b163e419f39cf3f1e3106fcda5156a2e2dea1433a0145b8ce266',
    'icons/32.png': 'b56024db02571d9267d6a0cf2743150478777268c3e95da3db899af4fcf9e1fd',
    'icons/48.png': 'e2377d73ba37b39bee5778ed360b9a8d24a9ac5bdf9bf47fe511ea4289466b51',
    'icons/icon.svg': '3e99d7ebc5d52d2fcc68bdc52d5876da275ca48c50a2a0ce11670da284981adc',
    'inject/allow-right-click/core.js': 'e47da93903280c1906eed6676548520b1c6f972507705ea4e8ef7370f6598995',
    'inject/allow-right-click/listen/isolated.js': '1812988a1c70b8e938f5df68343ff6c06ac7a95584c8752b12dcb3252a5a45d2',
    'inject/allow-right-click/listen/main.js': 'f4e3bdbc18833886992eec48a209da3b1c29989fb2538700bcecb41474234a30',
    'inject/allow-right-click/mouse.js': '708fe2a9391fab386fee41eaa7170870dc66f7f8e0a028a7807668cfe00702ea',
    'inject/allow-right-click/styles.js': '00889fb4324cbda8a33c55a3a34ac340686b7b2c9c504f4023c21268fe5e30f8',
    'inject/allow-right-click/user-select/isolated.js': 'a5be9c9c1536bf480bae7e4140e74f41aa28930d8205ddcedecdd1c44f264f3a',
    'inject/allow-right-click/user-select/main.js': '5e37da42b055f473a549efbf80b7adc219c5a6d84855148abddf7ced92945e1a',
    'inject/onefile/capture.js': 'fe886f112fb5b9a2752beba7595ff31c414d193bc88dd69735f394bbcfdb198a',
    'inject/onefile/loader.js': 'a2439ef822314d3c9d9e2a19e40189c08f2f44fdabe0d8671471333cb501a2b5',
    'manifest.json': '9a4ebbc264677503cd9449ee5f39929549e588ee960359fecc3414940c30307a',
    'options.css': '7a10fd4b0e1ccb23e44c943d751087640eb8d11f31b4b3790eeb8dd98d5a6f7f',
    'options.html': '9fa06d4408ef15cb65a9b2e76097e708129a4a42aa5312a7492d2e365e2e4962',
    'options.js': '378554b0f0271b4d1082339b7155ce19568112fe4f3915859e5cf946f30c9f4e',
    'popup.css': 'cf9b822d0f14d2aed9ea2e5cc0a52143bac62dc45f3c04d5616a1bd35e5129f8',
    'popup.html': '800bd3b9a9b17b185c4265f7e8cddfc41afa22faea430076f5236f72c87e9b4e',
    'popup.js': '05f537009c2a16c3f9e628e3c8dfdd743ade14a9ddba9ad4495763a00b3d77d5',
    'rules/youtube-headers.json': '0b036680c3deceb80f9fc7231920c46b0f131fce8208fac987e20b03fe58b0f0',
    'service-worker.js': 'a03601a18fe027394102cd64824c0a2bb09300ceaec5c8b8f5a0259951be2b4a',
}


def install_current(suite: Path, root: Path) -> None:
    shutil.copytree(suite, root, symlinks=True)
    directories = {parent.as_posix() for name in CURRENT_SUITE for parent in Path(name).parents if parent != Path('.')}
    expected = set(CURRENT_SUITE) | directories
    actual = {path.relative_to(root).as_posix() for path in root.rglob('*')}
    if actual != expected:
        raise ValueError(f'current suite paths differ: missing {sorted(expected - actual)}, extra {sorted(actual - expected)}')
    for name in expected:
        path = root / name
        if path.is_symlink() or (not path.is_dir() if name in directories else not path.is_file()):
            raise ValueError(f'invalid current suite path: {name}')
    for name, digest in CURRENT_SUITE.items():
        if hashlib.sha256((root / name).read_bytes()).hexdigest() != digest:
            raise ValueError(f'current suite asset differs: {name}')


def install_full(suite: Path, root: Path) -> None:
    shutil.copytree(suite, root, ignore=shutil.ignore_patterns('_metadata'))
    for path, digest in {
        'manifest.json': '38f0d3e22db1929c859e58f2b27c36dd8793946982f5bec8aa2584838c7e7acd',
        'service-worker.js': '9a7b50b9645d2175ac0a2042d0f2067498f79b59a3aaa13918ceaacce8f1ffa9',
        'rules/youtube-headers.json': '0b036680c3deceb80f9fc7231920c46b0f131fce8208fac987e20b03fe58b0f0',
    }.items():
        if hashlib.sha256((root / path).read_bytes()).hexdigest() != digest:
            raise ValueError(f'expected full suite {path} at extensions 7e3cbdc')


def button_center(client: capture.Cdp, page: str, selector: str) -> tuple[float, float]:
    point = text(client, page, f"""(() => {{
        const el = document.querySelector('[data-{selector}]');
        const r = el.getBoundingClientRect();
        return [r.x + r.width / 2, r.y + r.height / 2].join(',');
    }})()""")
    x, y = point.split(',')
    return float(x), float(y)


def press(client: capture.Cdp, page: str, selector: str, desktop: tuple[Path, Path] | None) -> None:
    x, y = button_center(client, page, selector)
    if desktop is None:
        click(client, page, x, y)
    else:
        peer_click(desktop[0], round(x), round(y))


@contextmanager
def options_page(client: capture.Cdp, popup_status: str | None, desktop: tuple[Path, Path] | None) -> Iterator[str]:
    address = f'chrome-extension://{IDENTITY}/options.html'
    if popup_status is None:
        with capture.visit(client, address) as page:
            yield page
        return

    menu = b'<!doctype html><title>Orders</title><link rel=icon href=data:,>'
    with application('', assets={'/menu': ('text/html', menu)}) as (url, requests, _, _), capture.visit(client, url):
        _, popup = open_popup(client, IDENTITY, url, 'Browser Extensions')
        deadline = time.monotonic() + 8
        while True:
            state = text(client, popup, "document.querySelector('[data-arc-state]')?.textContent ?? ''")
            if state and state != 'Checking…':
                break
            if time.monotonic() >= deadline:
                raise ValueError(f'popup did not finish looking up the active tab: {state!r}')
            time.sleep(.025)
        if desktop is not None:
            presented_png(desktop[1], screenshot_png(client, popup))
        if state != popup_status:
            raise ValueError(f'unexpected right-click status {state!r}, expected {popup_status!r}')
        print('production popup, right-click status', state, flush=True)
        press(client, popup, 'open-options', desktop)
        target = extension_target(client, address, 'Browser Extensions settings')
        session = None
        failure = None
        try:
            if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != popup:
                raise ValueError('wrong popup session detached')
            session = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
            if not isinstance(session, str) or not session:
                raise ValueError('missing settings session')
            yield session
        except BaseException as error:
            failure = error
            raise
        finally:
            try:
                client.send('Target.closeTarget', {'targetId': target})
                if session is not None and client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != session:
                    raise ValueError('wrong settings session detached')
            except Exception as error:
                if failure is None:
                    raise
                failure.add_note(f'closing settings also failed: {error}')
        expect_paths(requests, '/menu')


def inspect(client: capture.Cdp, saving: bool, popup_status: str | None, desktop: tuple[Path, Path] | None = None) -> None:
    with options_page(client, popup_status, desktop) as page:
        if text(client, page, 'document.title') != 'Browser Extensions settings':
            raise ValueError('wrong options document')

        def wait_for(selector: str, field: str, expected: str) -> None:
            end = time.monotonic() + 6
            while (actual := text(client, page, f"document.querySelector('[data-yt-{selector}]').{field}")) != expected:
                if time.monotonic() >= end:
                    raise ValueError(f'expected {selector}.{field}={expected!r}, got {actual!r}')
                time.sleep(0.02)

        if saving:
            wait_for('language', 'value', '')
            if desktop is not None:
                presented_png(desktop[1], screenshot_png(client, page))
            press(client, page, 'yt-language', desktop)
            if desktop is None:
                client.send('Input.insertText', {'text': 'zh-CN'}, session=page)
            else:
                runtime, _ = desktop
                # Linux input codes for z, h, hyphen, then Shift+C and Shift+N.
                for code in (44, 35, 12):
                    peer_key(runtime, code)
                peer_command(runtime, struct.pack('<BH', 5, 42))
                peer_key(runtime, 46)
                peer_key(runtime, 49)
                peer_command(runtime, struct.pack('<BH', 6, 42))
            wait_for('language', 'value', 'zh-CN')
            press(client, page, 'yt-save', desktop)
            wait_for('status', 'textContent', 'Saved.')
        else:
            wait_for('language', 'value', 'zh-CN')
            wait_for('status', 'textContent', '')
        result = client.send('Runtime.evaluate', {
            'expression': """chrome.storage.local.get({'youtube-transcript/language': 'missing'}).then(
                result => result['youtube-transcript/language'])""",
            'awaitPromise': True, 'returnByValue': True,
        }, session=page)
        if result.get('result', {}).get('value') != 'zh-CN' or 'exceptionDetails' in result:
            raise ValueError(f'stored transcript language differs: {result!r}')
        if desktop is not None:
            presented_png(desktop[1], screenshot_png(client, page))
        print('saved' if saving else 'restored', 'zh-CN through the suite options module', flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument('--browser', type=Path)
    target.add_argument('--hydrogen', type=Path)
    parser.add_argument('--suite', type=Path, required=True)
    parser.add_argument('--full', action='store_true', help='use the complete installed extension, including its worker')
    parser.add_argument('--via-popup', action='store_true', help='reach settings by activating the installed action')
    parser.add_argument('--tinyland', type=Path, help='use native Wayland input and compare presented frames')
    args = parser.parse_args()
    if args.tinyland and not args.browser:
        parser.error('--tinyland requires --browser')
    prepare_loopback()
    if args.hydrogen:
        print('Hydrogen r2', capture.verify_browser(args.hydrogen), flush=True)
    with tempfile.TemporaryDirectory() as directory:
        profile = Path(directory) / 'profile'
        profile.mkdir(mode=0o700)
        suite = args.suite.resolve(strict=True)
        root = Path(directory).resolve() / 'extension-files'
        if args.full:
            install_full(suite, root)
        assets = ASSETS | POPUP if args.via_popup else ASSETS
        for name, digest in assets.items():
            content = (suite / name).read_bytes()
            if hashlib.sha256(content).hexdigest() != digest:
                raise ValueError(f'expected extensions 7e3cbdc production file {name}')
            if not args.full:
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_bytes(content)
        if not args.full:
            manifest = {'name': 'Browser Extensions', 'version': '0.1.0', 'key': SUITE_KEY,
                        'manifest_version': 3, 'options_page': 'options.html', 'permissions': ['storage']}
            if args.via_popup:
                manifest['action'] = {'default_popup': 'popup.html', 'default_title': 'Browser Extensions'}
                manifest['permissions'] = ['storage', 'activeTab']
            (root / 'manifest.json').write_text(json.dumps(manifest), encoding='utf-8')
        print('full suite' if args.full else 'production UI without worker', flush=True)
        status = ('Not active' if args.full else 'Unavailable on this page') if args.via_popup else None
        for saving in (True, False):
            if args.hydrogen:
                def run(client: capture.Cdp, _: str) -> None:
                    installed = client.send('Extensions.loadUnpacked', {'path': str(root)})
                    if installed['id'] != IDENTITY:
                        raise ValueError('unexpected extension ID')
                    inspect(client, saving, status)
                capture.replay(args.hydrogen, profile, '', ['options'], run)
            elif args.tinyland:
                with renderer_pool.delegated(), desktop_session(
                    args.browser, args.tinyland.resolve(strict=True), f'--user-data-dir={profile}', f'--load-extension={root}',
                ) as (client, runtime, output):
                    inspect(client, saving, status, (runtime, output))
            else:
                with renderer_pool.delegated(), connected(args.browser, profile, extensions=(root,)) as client:
                    inspect(client, saving, status)


if __name__ == '__main__':
    main()
