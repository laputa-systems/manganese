"""Exercise the pinned suite's production settings UI across clean browser restarts."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import struct
import tempfile
import time

from journey import (
    SUITE_KEY, capture, click, connected, desktop_session, peer_click, peer_command, peer_key,
    prepare_loopback, presented_png, renderer_pool, screenshot_png, text,
)

# Production output at extensions 7e3cbdc. Copy the complete options module graph.
ASSETS = {
    'options.html': 'a9f840bfac21b517cd8106665584374400bfd9bb75568fb69780499ac78667aa',
    'options.js': '34eca4513a77af179cf4d75922adc81412da5d8541a90cfd59fb9e9fd40de6a5',
    'options.css': '7a10fd4b0e1ccb23e44c943d751087640eb8d11f31b4b3790eeb8dd98d5a6f7f',
    'chunks/extension-ui-Bb5irv54.js': '9dd7afc5bca7830d98a5d502914f4eb2bbc8abe34d213b115ae9c3adcc66f263',
}
IDENTITY = 'iollcidiekkhoepdpmghaihbjccfkhla'


def inspect(client: capture.Cdp, saving: bool, desktop: tuple[Path, Path] | None = None) -> None:
    url = f'chrome-extension://{IDENTITY}/options.html'
    with capture.visit(client, url) as page:
        if text(client, page, 'document.title') != 'Browser Extensions settings':
            raise ValueError('wrong options document')

        def wait_for(selector: str, field: str, expected: str) -> None:
            end = time.monotonic() + 6
            while (actual := text(client, page, f"document.querySelector('[data-yt-{selector}]').{field}")) != expected:
                if time.monotonic() >= end:
                    raise ValueError(f'expected {selector}.{field}={expected!r}, got {actual!r}')
                time.sleep(0.02)

        def press(selector: str) -> None:
            point = text(client, page, f"""(() => {{
                const el = document.querySelector('[data-yt-{selector}]');
                const r = el.getBoundingClientRect();
                return [r.x + r.width / 2, r.y + r.height / 2].join(',');
            }})()""")
            x, y = point.split(',')
            if desktop is None:
                click(client, page, float(x), float(y))
            else:
                peer_click(desktop[0], round(float(x)), round(float(y)))

        if saving:
            wait_for('language', 'value', '')
            if desktop is not None:
                presented_png(desktop[1], screenshot_png(client, page))
            press('language')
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
            press('save')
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
            shutil.copytree(suite, root, ignore=shutil.ignore_patterns('_metadata'))
        for name, digest in ASSETS.items():
            content = (suite / name).read_bytes()
            if hashlib.sha256(content).hexdigest() != digest:
                raise ValueError(f'expected extensions 7e3cbdc production file {name}')
            if not args.full:
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_bytes(content)
        if not args.full:
            manifest = {'name': 'Browser Extensions', 'version': '0.1.0', 'key': SUITE_KEY,
                        'manifest_version': 3, 'options_page': 'options.html', 'permissions': ['storage']}
            (root / 'manifest.json').write_text(json.dumps(manifest), encoding='utf-8')
        print('full suite' if args.full else 'settings only, with storage permission', flush=True)
        for saving in (True, False):
            if args.hydrogen:
                def run(client: capture.Cdp, _: str) -> None:
                    installed = client.send('Extensions.loadUnpacked', {'path': str(root)})
                    if installed['id'] != IDENTITY:
                        raise ValueError('unexpected extension ID')
                    inspect(client, saving)
                capture.replay(args.hydrogen, profile, '', ['options'], run)
            elif args.tinyland:
                with renderer_pool.delegated(), desktop_session(
                    args.browser, args.tinyland.resolve(strict=True), f'--user-data-dir={profile}', f'--load-extension={root}',
                ) as (client, runtime, output):
                    inspect(client, saving, (runtime, output))
            else:
                with renderer_pool.delegated(), connected(args.browser, profile, extensions=(root,)) as client:
                    inspect(client, saving)


if __name__ == '__main__':
    main()
