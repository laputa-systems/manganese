"""Archive a comment permalink with the installed Hacker News handler."""

import base64
import json
from pathlib import Path
import re
import tempfile
import time

from journey import capture, enqueue, installed_session, open_popup, presented_png, screenshot_png, text, wait_color, wait_for_navigation
from right_click import package, wait_for
from settings import IDENTITY, press


# extension-onefile/test/browser/installed-capture.spec.ts at extensions 7e3cbdc.
ITEM = 'https://news.ycombinator.com/item?id=8'
API = 'https://hacker-news.firebaseio.com/v0/item/'
ITEMS = {
    7: {'id': 7, 'type': 'story', 'title': 'Fixture HN', 'kids': [8, 9]},
    8: {'id': 8, 'type': 'comment', 'parent': 7, 'text': '<i>First'},
    9: {'id': 9, 'type': 'comment', 'parent': 7, 'text': 'Second'},
}


def respond(client: capture.Cdp, url: str, mime: str, body: str, session: str | None = None) -> None:
    pause = client.wait_event('Fetch.requestPaused', session=session, timeout=8)
    request = pause['request']
    if request['url'] != url or request['method'] != 'GET':
        raise ValueError(f'unexpected request for {url}: {request!r}')
    if url.startswith(API) and {k.lower() for k in request['headers']} & {'cookie', 'authorization'}:
        raise ValueError('expected a credential-free API request')
    client.send('Fetch.fulfillRequest', {
        'requestId': pause['requestId'], 'responseCode': 200,
        'responseHeaders': [{'name': 'Content-Type', 'value': mime}],
        'body': base64.b64encode(body.encode()).decode(),
    }, session=session)
    print('fulfilled', url, flush=True)


def validate(directory: Path) -> None:
    file, = directory.iterdir()
    if file.name != 'hn-7.html':
        raise ValueError(f'wrong archive name: {file.name}')
    html = file.read_text()
    for expected in ['<title>Fixture HN</title>', '<i>First</i></div></article>', 'Second']:
        if expected not in html:
            raise ValueError(f'missing archive field: {expected}')
    data = re.search(r'<script type="application/json" id="hn-archive">(.*?)</script>', html, re.S)
    if data is None:
        raise ValueError('missing thread data')
    thread = json.loads(data[1])
    if (thread['rootId'], thread['requestedId'], [item['id'] for item in thread['items']]) != (7, 8, [7, 8, 9]):
        raise ValueError('wrong thread or comment order')
    print('installed worker followed the comment to its story and archived both comments', flush=True)


def exercise(browser: Path | capture.Cdp, *, suite: Path, directory: Path, tools: Path | None) -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve() / 'suite'
        package(suite, root, full=True, organizer=False)
        with installed_session(browser, root, tools) as (client, desktop), capture.visit(client, 'data:text/html,blank') as page:
            if isinstance(browser, Path):
                client.send('Browser.setDownloadBehavior', {'behavior': 'allow', 'eventsEnabled': True, 'downloadPath': str(directory)})
            client.send('Fetch.enable', {'patterns': [{'urlPattern': ITEM}]}, session=page)
            client.events.clear()
            navigation = enqueue(client, page, 'Page.navigate', {'url': ITEM})
            respond(client, ITEM, 'text/html', '<title>HN fixture</title><link rel=icon href=data:,>', page)
            wait_for_navigation(client, page, navigation)
            wait_for(client, page, 'document.title', 'HN fixture')
            if desktop is not None:
                presented_png(desktop[1], screenshot_png(client, page))
            _, popup = open_popup(client, IDENTITY, ITEM, 'Browser Extensions')
            wait_for(client, popup, "document.querySelector('[data-arc-state]')?.textContent ?? ''", 'Not active')
            changed = client.evaluate(popup, """(async () => {
                const [tab] = await chrome.tabs.query({active:true, currentWindow:true});
                globalThis.save = itemId => chrome.runtime.sendMessage({kind:'hackernews/archive', tabId:tab.id, itemId});
                return save(7);
            })()""")
            if changed != {'ok': False, 'error': 'The active Hacker News item changed; reopen the popup.'} or list(directory.iterdir()):
                raise ValueError(f'wrong stale item result: {changed!r}')
            if not isinstance(browser, Path) and await_downloads(client, popup, '{}'):
                raise ValueError('download started for a different comment')
            targets = client.send('Target.getTargets')['targetInfos']
            worker, = [item for item in targets if item['type'] == 'service_worker' and
                       item['url'].startswith(f'chrome-extension://{IDENTITY}/')]
            session = client.send('Target.attachToTarget', {'targetId': worker['targetId'], 'flatten': True})['sessionId']
            client.send('Fetch.enable', {'patterns': [{'urlPattern': API + '*'}]}, session=session)
            client.evaluate(popup, 'void (globalThis.rejected = save(8))')
            respond(client, API + '8.json', 'application/json', '{', session)
            failure = client.evaluate(popup, 'rejected')
            if (failure.get('ok') is not False or 'could not read JSON' not in failure.get('error', '')
                    or list(directory.iterdir())):
                raise ValueError(f'expected a JSON error without a download: {failure!r}')
            wait_for(client, popup, "String(document.querySelector('[data-hn-section]').hidden)", 'false')
            if desktop is not None:
                presented_png(desktop[1], screenshot_png(client, popup))
            press(client, popup, 'hn-save', desktop)
            for item in [8, 7, 9]:
                respond(client, API + f'{item}.json', 'application/json', json.dumps(ITEMS[item]), session)
            if client.wait_event('Target.detachedFromTarget', timeout=12).get('sessionId') != popup:
                raise ValueError('wrong popup detached')
            deadline = time.monotonic() + 20
            if isinstance(browser, Path):
                begin = client.wait_event('Browser.downloadWillBegin', timeout=5)
                if begin['suggestedFilename'] != 'hn-7.html':
                    raise ValueError('unexpected archive name')
                while True:
                    progress = client.wait_event('Browser.downloadProgress', timeout=5)
                    if progress['guid'] != begin['guid']:
                        raise ValueError('wrong download')
                    if progress['state'] != 'inProgress':
                        break
                if progress['state'] != 'completed' or progress.get('filePath') != str(directory / 'hn-7.html'):
                    raise ValueError(f'archive failed: {progress!r}')
                if desktop is not None:
                    text(client, page, "document.documentElement.style.background = '#46725e'")
                    wait_color(desktop[1], bytes.fromhex('46725eff'))
            else:
                _, popup = open_popup(client, IDENTITY, ITEM, 'Browser Extensions')
                while not (completed := await_downloads(client, popup, "{state:'complete'}")):
                    if time.monotonic() >= deadline:
                        raise ValueError('missing completed download')
                    time.sleep(.05)
                if completed != [str(directory / 'hn-7.html')]:
                    raise ValueError(f'unexpected archive paths: {completed!r}')
            validate(directory)


def await_downloads(client: capture.Cdp, popup: str, query: str) -> list[str]:
    return client.evaluate(popup, f'chrome.downloads.search({query}).then(items => items.map(item => item.filename))')
