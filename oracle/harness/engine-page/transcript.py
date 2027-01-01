"""Read a local video transcript with the installed extension and no popup."""

import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from journey import (
    banner, capture, connected, enqueue, installed_session, peer_click, peer_command, peer_ctrl, peer_key, prepare_loopback, presented_png,
    renderer_pool, screenshot_png, text, wait_for_navigation, worker_session,
)
from right_click import package, suite_parser, wait_for
from settings import IDENTITY, install_current
from thread_archive import respond


VIDEO = 'https://www.youtube.com/watch?v=LaputaTest1'
DOCUMENT = """<!doctype html><meta charset=utf-8><title>Workshop - YouTube</title><link rel=icon href=data:,>
<ytd-engagement-panel-section-list-renderer target-id="engagement-panel-searchable-transcript" visibility="ENGAGEMENT_PANEL_VISIBILITY_EXPANDED"><div id=segments-container>
<ytd-transcript-segment-renderer><span class=segment-timestamp>0:00</span><span class=segment-text>Place the cup here.</span></ytd-transcript-segment-renderer>
<ytd-transcript-segment-renderer><span class=segment-timestamp>0:04</span><span class=segment-text>Pour the tea π.</span></ytd-transcript-segment-renderer>
</div></ytd-engagement-panel-section-list-renderer>"""
MARKDOWN = f"""---
title: "Workshop"
source: "{VIDEO}"
site: "YouTube"
---

**0:00** · Place the cup here.
**0:04** · Pour the tea π.
"""
SUBTITLES = """1
00:00:00,000 --> 00:00:04,000
Place the cup here.

2
00:00:04,000 --> 00:00:09,000
Pour the tea π.
"""


ERROR = 'Open a YouTube watch page with a valid video ID.'


# Rasterize the declared strings separately from the browser with the
# Serenity Sans address.gray atlas. See README.md, Extension notifications.
TITLE = f'Extension {IDENTITY}  |  YouTube Transcript Copier'
COPIED = 'SRT subtitles copied to the clipboard.'
TEXT_PIXELS = {
    TITLE: 'd4093d151ed30efaccbae7a51991b454bb9d85f774c131f90df49ba18932a339',
    ERROR: '0095fa5a794fe5dc77a680869a1a8ce41800a6a071f55595a52822de62bccaed',
    COPIED: 'b1017d11d2c38620c7550747cca01eaef6171cba16f119b0cf36f7133ced8f18',
}


def check_notification(area: bytes, message: str) -> None:
    check_icon(area)
    for top, expected in ((10, TITLE), (52, message)):
        pixels = b''.join(area[(y * 800 + 56) * 4:(y + 1) * 800 * 4] for y in range(top, top + 24))
        if hashlib.sha256(pixels).hexdigest() != TEXT_PIXELS[expected]:
            raise ValueError(f'notification did not display {expected!r}')


def check_icon(area: bytes) -> None:
    # libpng 1.6.59 decoded the pinned icons/128.png. Sample the centre
    # of each 4x4 block and composite over the two opaque banner colours.
    pixels = b''.join(area[(y * 800 + 12) * 4:(y * 800 + 44) * 4] for y in range(26, 58))
    if hashlib.sha256(pixels).hexdigest() != '9fd17ac31b757bcb802217eb50a708518ca9ce9ebdabe1d8dabc36e0f18a25d7':
        raise ValueError('notification did not display the packaged 128px icon')


def notify(client: capture.Cdp, page: str, desktop: tuple[Path, Path] | None, worker: str | None) -> None:
    reference = None
    before = None
    url = 'https://www.youtube.com/'
    client.send('Fetch.enable', {'patterns': [{'urlPattern': url}]}, session=page)
    navigation = enqueue(client, page, 'Page.navigate', {'url': url})
    respond(client, url, 'text/html; charset=utf-8', '<!doctype html><title>No video</title><body>Menu', page)
    wait_for_navigation(client, page, navigation)
    wait_for(client, page, 'document.title', 'No video')
    if worker:
        if desktop:
            before = screenshot_png(client, page)
            presented_png(desktop[1], before)
            text(client, page, """window.bannerInput=0;
                for (const type of ['mousedown','mouseup','click']) addEventListener(type,()=>bannerInput++);
                'ready'""")
        probe = """globalThis.noticeState = 'pending';
            (async()=>{
              const basic = {type:'basic', title:'YouTube Transcript Copier',
                message:%s, iconUrl:chrome.runtime.getURL('icons/128.png')};
              for (const changes of [{type:'image'}, {message:'a\\nb'}, {title:'x'.repeat(129)},
                  {iconUrl:'https://example.test/logo.png'}, {iconUrl:chrome.runtime.getURL('icons/missing.png')}]) {
                try { await chrome.notifications.create({...basic, ...changes}); }
                catch (e) {
                  if (e.name === (changes.iconUrl?.endsWith('missing.png') ? 'Error' : 'TypeError')) continue;
                  throw e;
                }
                throw Error('unexpected notification success');
              }
              return chrome.notifications.create(basic);
            })().then(id=>noticeState=typeof id+':'+id, error=>noticeState=String(error)); 'started'""" % json.dumps(ERROR)
        text(client, worker, probe)
        wait_for(client, worker, 'noticeState', 'string:1')
        if desktop:
            reference = banner(desktop[1])
            check_notification(reference, ERROR)
            if before is None or screenshot_png(client, page) != before:
                raise ValueError('browser notification changed the page screenshot')
            peer_click(desktop[0], 502, 564)
            presented_png(desktop[1], before)
            wait_for(client, page, 'String(bannerInput)', '0')
    result = client.evaluate(page, f"chrome.runtime.sendMessage('{IDENTITY}',{{action:'copySrt'}})", timeout=16)
    if result != {'error': ERROR}:
        raise ValueError(f'unexpected transcript error: {result!r}')
    if worker:
        if desktop and (reference is None or banner(desktop[1]) != reference):
            raise ValueError('installed notification differs from the expected title and message')
        started = time.monotonic()
        text(client, worker, """noticeState='pending';chrome.notifications.create({type:'basic',title:'Done',
            message:'Finished',iconUrl:chrome.runtime.getURL('icons/128.png')})
            .then(id=>noticeState=typeof id+':'+id, error=>noticeState=String(error)); 'started'""")
        wait_for(client, worker, 'noticeState', 'string:3')
        if desktop and before is not None:
            check_icon(banner(desktop[1], previous=reference))
            presented_png(desktop[1], before, timeout=8)
            if time.monotonic() - started < 5:
                raise ValueError('replacement notification expired early')
            peer_click(desktop[0], 502, 564)
            wait_for(client, page, 'String(bannerInput)', '3')
            print('banner expired and input reached the page again', flush=True)
        print('notification grant, bad requests, installed error and replacement passed', flush=True)


def video(client: capture.Cdp, page: str, desktop: tuple[Path, Path] | None) -> None:
    client.send('Fetch.enable', {'patterns': [{'urlPattern': VIDEO}]}, session=page)
    client.events.clear()
    navigation = enqueue(client, page, 'Page.navigate', {'url': VIDEO})
    respond(client, VIDEO, 'text/html; charset=utf-8', DOCUMENT, page)
    wait_for_navigation(client, page, navigation)
    wait_for(client, page, 'document.title', 'Workshop - YouTube')
    if desktop is not None:
        presented_png(desktop[1], screenshot_png(client, page))


def copy_subtitles(client: capture.Cdp, page: str, desktop: tuple[Path, Path] | None, tools: Path | None,
                   target: str, worker: str) -> None:
    video(client, page, desktop)
    marker = b'original selection'
    probe = """globalThis.writeState = 'pending';
        (async () => {
          const tab = (await chrome.tabs.query({})).find(tab => tab.active);
          const [answer] = await chrome.scripting.executeScript({
            target:{tabId: tab.id},
            func:async () => {
              if (location.href !== %s) return 'wrong page';
              if (navigator.clipboard.readText) return 'unexpected read';
              for (const value of ['', 'x'.repeat(4097), 'a\\0b']) {
                try { await navigator.clipboard.writeText(value); }
                catch (e) { if (e.name === 'NotAllowedError') continue; throw e; }
                return 'unexpected write';
              }
              try { await navigator.clipboard.writeText('Cancel this request'); }
              catch (e) { return e.name; }
              return 'unexpected success';
            }
          });
          return answer.result;
        })().then(value=>writeState=value,error=>writeState=String(error)); 'ready'""" % json.dumps(VIDEO)
    if desktop is None:
        text(client, worker, probe)
        wait_for(client, worker, 'String(writeState)', 'NotAllowedError')
        if text(client, page, "String(Object.hasOwn(navigator,'clipboard'))") != 'false':
            raise ValueError('the isolated clipboard escaped into the page')
        print('headless clipboard refusal passed', flush=True)
        return
    if tools is None:
        raise ValueError('expected Tinyland tools')
    runtime, output = desktop
    peer_command(runtime, b'\x08' + len(marker).to_bytes(2, 'little') + marker)
    underlying = screenshot_png(client, page)
    for dismiss in ('escape', 'focus loss'):
        text(client, worker, probe)
        prompt = banner(output)
        if screenshot_png(client, page) != underlying or banner(output) != prompt:
            raise ValueError('copy prompt changed the page capture or disappeared')
        if dismiss == 'escape':
            peer_key(runtime, 1)
        # The selection reader maps a second window, taking keyboard focus.
        if subprocess.check_output([tools / 'selection', runtime], timeout=6) != marker:
            raise ValueError(f'{dismiss} changed the clipboard')
        wait_for(client, worker, 'String(writeState)', 'NotAllowedError')
        if text(client, page, "String(Object.hasOwn(navigator,'clipboard'))") != 'false':
            raise ValueError('the isolated clipboard escaped into the page')
        presented_png(output, underlying)
    print('Escape and lost keyboard focus rejected the write and preserved the selection', flush=True)
    copy = f"""window.copied = 'pending';
        chrome.runtime.sendMessage('{IDENTITY}',{{action:'copySrt'}})
          .then(value=>copied=JSON.stringify(value),error=>copied='rejected:'+error.name); 'ready'"""

    def approve() -> None:
        peer_ctrl(runtime, 46, shift=True)
        wait_for(client, page, 'copied', '{"label":"SRT subtitles copied!"}')
        selection = subprocess.check_output([tools / 'selection', runtime], timeout=6)
        if selection != SUBTITLES.encode():
            raise ValueError(f'clipboard did not contain exact SRT bytes: {selection!r}')
        check_notification(banner(output, previous=confirmation), COPIED)
        after_copy = screenshot_png(client, page)
        peer_click(runtime, 502, 564)
        presented_png(output, after_copy)
        if screenshot_png(client, page) != after_copy:
            raise ValueError('dismissing the copy notification changed the page capture')
        # The installed worker schedules removal of its page overlay after a successful copy.
        # Starting another copy earlier lets the first timer remove the second overlay.
        wait_for(client, page, "String(document.querySelector('youtube-transcript-progress') === null)", 'true')
        if screenshot_png(client, page) != underlying:
            raise ValueError('the completed copy did not restore the original video page')
        presented_png(output, underlying)

    text(client, page, copy)
    confirmation = banner(output, previous=prompt)
    approve()
    print('cancelled an isolated write, then copied exact SRT bytes to a second Wayland client', flush=True)
    peer_command(runtime, b'\x08' + len(marker).to_bytes(2, 'little') + marker)
    text(client, page, copy)
    if banner(output) != confirmation:
        raise ValueError('expected a second copy prompt')
    if not client.send('Target.closeTarget', {'targetId': target})['success']:
        raise ValueError('worker did not stop with a pending copy')
    if client.wait_event('Target.detachedFromTarget', timeout=6).get('sessionId') != worker:
        raise ValueError('wrong session detached when retiring the worker')
    if target in targets(client):
        raise ValueError('retired worker still listed')
    # The retired worker leaves a pulsing ellipsis. Hold its animation while
    # comparing the browser screenshot with a separately presented frame.
    wait_for(client, page, """(() => {
        const status = document.querySelector('youtube-transcript-progress').shadowRoot.querySelector('.current .status');
        const [pulse] = status.getAnimations();
        pulse.pause();
        return String(!pulse.pending && pulse.playState === 'paused');
    })()""", 'true')
    presented_png(output, screenshot_png(client, page))
    peer_ctrl(runtime, 46, shift=True)
    if subprocess.check_output([tools / 'selection', runtime], timeout=6) != marker:
        raise ValueError('late approval copied text for a retired worker')
    wait_for(client, page, 'copied', 'rejected:Error')
    print('worker termination cancelled a pending write and rejected late approval', flush=True)

    text(client, page, copy)
    if banner(output) != confirmation:
        raise ValueError('retry did not obtain a fresh copy prompt')
    replacement, session = worker_session(client, IDENTITY)
    if replacement == target:
        raise ValueError('retry reused the retired worker')
    client.send('Target.detachFromTarget', {'sessionId': session})
    if client.wait_event('Target.detachedFromTarget', timeout=6).get('sessionId') != session:
        raise ValueError('wrong session detached from the replacement worker')
    approve()
    print('a fresh worker retried the same copy with a new approval and the exact success notification', flush=True)


def targets(client: capture.Cdp) -> dict[str, tuple[str, str]]:
    items = client.send('Target.getTargets')['targetInfos']
    if not isinstance(items, list):
        raise ValueError('unexpected target list')
    result: dict[str, tuple[str, str]] = {}
    for item in items:
        match item:
            case {'targetId': str(identifier), 'type': str(kind), 'url': str(url)} if identifier not in result:
                result[identifier] = kind, url
            case _:
                raise ValueError('malformed or duplicate target')
    return result


def blank_tab(client: capture.Cdp) -> str:
    pages = [(key, url) for key, (kind, url) in targets(client).items() if kind == 'page']
    if len(pages) != 1 or pages[0][1] != 'about:blank':
        raise ValueError(f'unexpected tabs around transcript: {pages}')
    return pages[0][0]


def check_request_headers(client: capture.Cdp, page: str, *, installed: bool) -> None:
    origin = 'https://www.youtube.com'
    client.send('Fetch.enable', {'patterns': [{'urlPattern': origin + '/*'}]}, session=page)
    for path in ('/youtubei/probe', '/youtubei-other/probe', '/unrelated/probe'):
        url = origin + path
        text(client, page, f"""globalThis.requestResult = '';
            fetch({json.dumps(url)}, {{credentials: 'omit'}})
                .then(response => requestResult = String(response.ok), () => requestResult = 'error'); ''""")
        pause = client.wait_event('Fetch.requestPaused', session=page, timeout=8)
        match pause:
            case {'resourceType': 'XHR', 'request': {'url': actual, 'method': 'GET', 'headers': {**headers}}} if actual == url:
                fields: dict[str, str] = {}
                for key, value in headers.items():
                    if not isinstance(key, str) or not isinstance(value, str) or key.lower() in fields:
                        raise ValueError('malformed or duplicate request header')
                    fields[key.lower()] = value
            case _:
                raise ValueError(f'unexpected request for {path}')
        if {'cookie', 'authorization'} & fields.keys():
            raise ValueError('expected a credential-free request')
        expected = (origin, origin + '/') if installed and path == '/youtubei/probe' else (None, VIDEO)
        if (fields.get('origin'), fields.get('referer')) != expected:
            raise ValueError(f'unexpected intercepted headers for {path} with installed={installed}')
        client.send('Fetch.fulfillRequest', {'requestId': pause['requestId'], 'responseCode': 204}, session=page)
        wait_for(client, page, 'requestResult', 'true')
    print('intercepted three outgoing header pairs, installed =', installed, flush=True)


def exercise(browser: Path | capture.Cdp, root: Path, tools: Path | None, *, check_rules: bool = False) -> None:
    with installed_session(browser, root, tools) as (client, desktop):
        original = blank_tab(client) if desktop is not None else None
        with capture.visit(client, 'data:text/html,blank') as page:
            video(client, page, desktop)
            if check_rules:
                check_request_headers(client, page, installed=True)
            for message, expected in [
                ({'action': 'getTranscript', 'tabId': 2147483647}, {'error': 'External requests can only access the sending tab.'}),
                ({'action': 'getTranscript'}, {'transcript': MARKDOWN}),
                ({'action': 'getSubtitle'}, {'transcript': SUBTITLES}),
            ]:
                expression = f"chrome.runtime.sendMessage('{IDENTITY}', {json.dumps(message)})"
                result = client.evaluate(page, expression, timeout=16)
                if result != expected:
                    raise ValueError(f'unexpected result for {message!r}: {result!r}')
            print('installed worker refused the wrong tab and returned exact Markdown and SRT captions', flush=True)
            if isinstance(browser, Path):
                target, worker = worker_session(client, IDENTITY)
                notify(client, page, desktop, worker)
                copy_subtitles(client, page, desktop, tools, target, worker)
            else:
                notify(client, page, desktop, None)
                video(client, page, desktop)
                result = client.evaluate(page, f"chrome.runtime.sendMessage('{IDENTITY}',{{action:'copySrt'}})", timeout=16)
                if result != {'label': 'SRT subtitles copied!'}:
                    raise ValueError(f'unexpected copy result: {result!r}')
                print('installed worker acknowledged subtitle copy', flush=True)
        if desktop is not None:
            if blank_tab(client) != original:
                raise ValueError('closing the transcript replaced the original tab')
            page = client.send('Target.attachToTarget', {'targetId': original, 'flatten': True})['sessionId']
            if not isinstance(page, str):
                raise ValueError('missing session for the original tab')
            presented_png(desktop[1], screenshot_png(client, page))
            client.send('Target.detachFromTarget', {'sessionId': page})


def main() -> None:
    parser = suite_parser(__file__, __doc__, '')
    parser.add_argument('--current', action='store_true', help='verify and run the unmodified extensions a5b5f69e suite')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if args.tinyland and not args.browser:
        parser.error('--tinyland requires --browser')
    prepare_loopback()
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory).resolve() / 'suite'
        if args.current:
            install_current(args.suite.resolve(strict=True), root)
        else:
            package(args.suite.resolve(strict=True), root, full=True, organizer=False)
        if args.hydrogen:
            print('Hydrogen r2', capture.verify_browser(args.hydrogen), flush=True)
            profile = root.parent / 'profile'
            profile.mkdir(mode=0o700)
            capture.replay(args.hydrogen, profile, '', ['transcript'], lambda client, _: exercise(client, root, None))
        else:
            with renderer_pool.delegated():
                browser = args.browser.resolve(strict=True)
                rules = args.current and args.tinyland is None
                if rules:
                    with connected(browser) as client, capture.visit(client, 'data:text/html,blank') as page:
                        video(client, page, None)
                        check_request_headers(client, page, installed=False)
                exercise(browser, root, args.tinyland, check_rules=rules)


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'transcript.py: {error}')
