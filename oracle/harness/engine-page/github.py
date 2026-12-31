"""Replay a signed-out GitHub tree, README click and back navigation offline."""

import argparse
import base64
from collections import Counter
from hashlib import sha256
import os
from pathlib import Path
import select
import struct
import sys
import tempfile
import time

from hacker_news import wait_for_frame
from journey import capture, click, desktop_session, enqueue, peer_click, peer_command, peer_key, prepare_loopback, renderer_pool


TREE = 'https://github.com/octocat/Hello-World'
FILE = TREE + '/blob/master/README'
TREE_FRAME = '4a61b992f881cfde3ba143f8dbe1424b9be20a6bf3528eb820122ae19edb4e2a'
FILE_FRAME = '9469216fb2bf1495efb0547d04a34b8f25e4d0b046dbee737d5c886e9f5e3f43'
Assets = dict[tuple[str, bool], tuple[str, bytes]]


def recording(directory: Path) -> Assets:
    manifest = (directory / 'manifest.tsv').read_bytes()
    if sha256(manifest).hexdigest() != 'f4cc591a1128e2278f1c4f8b40b316cb0c3adf20525c9289ebf7bdaea1aa5ef7':
        raise ValueError('changed GitHub manifest')
    assets = {}
    for line in manifest.decode().splitlines():
        digest, mime, url = line.split('\t')
        body = (directory / digest).read_bytes()
        if sha256(body).hexdigest() != digest:
            raise ValueError(f'changed recording for {url}')
        assets[url, url == FILE and mime == 'application/json'] = mime, body
    return assets


def exercise(client: capture.Cdp, assets: Assets, desktop: tuple[Path, Path] | None = None) -> None:
    target = client.send('Target.createTarget', {'url': 'about:blank'})['targetId']
    page = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
    failed = Counter()
    served = Counter()
    navigation: int | None = None

    def settle() -> None:
        nonlocal navigation
        deadline = time.monotonic() + 40
        while time.monotonic() < deadline:
            if not client.events and not select.select([client.socket.connection], [], [], .65)[0]:
                if navigation is None:
                    return
                continue
            item = client.next_message(deadline)
            if item.get('sessionId') != page:
                continue
            if navigation is not None and item.get('id') == navigation:
                reply = item.get('result', {})
                if not reply.get('loaderId') or reply.get('errorText'):
                    raise ValueError('repository navigation failed')
                navigation = None
            if item.get('method') == 'Network.loadingFailed':
                params = item['params']
                failed[params['type'], params['errorText']] += 1
            if item.get('method') != 'Fetch.requestPaused':
                continue
            pause = item['params']
            request = pause['request']
            url = request['url']
            accept = next((v for k, v in request['headers'].items() if k.lower() == 'accept'), '')
            key = (url, url == FILE and accept == 'application/json')
            if request['method'] != 'GET' or key not in assets:
                raise ValueError(f'unrecorded {request["method"]} {url.split("?")[0]}')
            mime, body = assets[key]
            headers = [{'name': 'Content-Type', 'value': mime}]
            if url.startswith('https://github.githubassets.com/'):
                headers.append({'name': 'Access-Control-Allow-Origin', 'value': '*'})
            client.send('Fetch.fulfillRequest', {
                'requestId': pause['requestId'], 'responseCode': 200,
                'responseHeaders': headers, 'body': base64.b64encode(body).decode('ascii'),
            }, session=page)
            served[pause['resourceType']] += 1
        raise TimeoutError('repository requests did not settle')

    def visible(url: str, frame: str) -> tuple[float, float]:
        settle()
        if client.evaluate(page, 'location.href') != url:
            raise ValueError(f'expected {url}')
        point = client.evaluate(page, """(() => {
            const file = location.pathname.endsWith('/blob/master/README');
            const node = file ? document.querySelector('#LC1') :
                [...document.links].find(a => a.href === location.href + '/blob/master/README' && a.getBoundingClientRect().width);
            if (!node || node.innerText !== (file ? 'Hello World!' : 'README') ||
                document.readyState !== 'complete' || getComputedStyle(node).visibility !== 'visible') return '';
            node.scrollIntoView({block:'center'});
            const r = node.getBoundingClientRect();
            const x = r.left + r.width / 2, y = r.top + r.height / 2;
            if (!r.width || !r.height || x < 0 || x >= innerWidth || y < 0 || y >= innerHeight) return '';
            if (!file && !node.contains(document.elementFromPoint(x, y))) return '';
            return [x,y].join(',');
        })()""")
        if not point:
            raise ValueError(f'expected visible content at {url}')
        if desktop:
            wait_for_frame(desktop[1], frame)
        print('visible', url, flush=True)
        x, y = point.split(',')
        return float(x), float(y)

    try:
        client.send('Page.enable', session=page)
        client.send('Network.enable', session=page)
        client.send('Fetch.enable', {'patterns': [{'urlPattern': '*'}]}, session=page)
        navigation = enqueue(client, page, 'Page.navigate', {'url': TREE})
        x, y = visible(TREE, TREE_FRAME)
        start = client.send('Page.getNavigationHistory', session=page)['currentIndex']
        if desktop:
            peer_click(desktop[0], round(x), round(y))
        else:
            click(client, page, x, y)
        visible(FILE, FILE_FRAME)
        if client.send('Page.getNavigationHistory', session=page)['currentIndex'] != start + 1:
            raise ValueError('file click did not add a history entry')
        if desktop:
            peer_command(desktop[0], struct.pack('<BH', 5, 56))
            peer_key(desktop[0], 105)
            peer_command(desktop[0], struct.pack('<BH', 6, 56))
        else:
            client.evaluate(page, 'history.back(); true')
        visible(TREE, TREE_FRAME)
        if client.send('Page.getNavigationHistory', session=page)['currentIndex'] != start:
            raise ValueError('back did not restore the tree history entry')
        settle()
        print('served', dict(served), 'failed', dict(failed), flush=True)
        # Hydrogen r2 blocks telemetry pings before they reach Fetch.
        if desktop is None:
            failed.pop(('Ping', 'net::ERR_BLOCKED_BY_CLIENT'), None)
        if failed or not served['Script'] or not served['Stylesheet']:
            raise ValueError('incomplete GitHub resource loading')
    finally:
        client.send('Target.closeTarget', {'targetId': target})


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""On Threadripper under agent-admit and cpu-slot (sets CPU_SLOT_COUNT):
  unshare -Urn python3 -B oracle/harness/engine-page/github.py "$HOME/.local/share/manganese/signed-out/github-octocat" \
    --browser "$BROWSER" --tinyland "$TOOLS"

Ctrl-C closes the browser and exits by SIGINT (130 in a shell). A second Ctrl-C forces exit.
Discard partial results and restart from the beginning.

{capture.FOOTER}""")
    revision = sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {revision})'
                        + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('recording', type=Path, help='directory containing the pinned response bodies')
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument('--browser', type=Path, help='Manganese with delegated renderer limits')
    target.add_argument('--hydrogen', type=Path, help='frozen Hydrogen r2 launcher with shared limits')
    parser.add_argument('--tinyland', type=Path, help='run the native desktop with compositor input and frame checks')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if bool(args.browser) != bool(args.tinyland):
        parser.error('use --tinyland with --browser only')
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('run under cpu-slot with TMPDIR set to checkout scratch')
    assets = recording(args.recording)
    prepare_loopback()
    if args.hydrogen:
        print('Hydrogen r2', capture.verify_browser(args.hydrogen), flush=True)
        with tempfile.TemporaryDirectory() as profile:
            capture.replay(args.hydrogen, Path(profile), '', ['repository'], lambda client, _: exercise(client, assets))
    else:
        failure = None
        with renderer_pool.delegated(), desktop_session(
            args.browser.resolve(strict=True), args.tinyland.resolve(strict=True),
        ) as (client, runtime, output):
            try:
                exercise(client, assets, (runtime, output))
            except (OSError, RuntimeError, ValueError) as error:
                failure = error
        if failure is not None:
            raise failure


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, RuntimeError, ValueError) as error:
        sys.exit(f'github.py: {error}')
