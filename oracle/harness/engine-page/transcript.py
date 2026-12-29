"""Read a local video transcript with the installed extension and no popup."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

from journey import (
    capture, enqueue, installed_session, prepare_loopback, presented_png, renderer_pool, screenshot_png, wait_for_navigation,
)
from right_click import package, wait_for
from settings import IDENTITY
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


def exercise(browser: Path | capture.Cdp, root: Path, tools: Path | None) -> None:
    with installed_session(browser, root, tools) as (client, desktop), capture.visit(client, 'data:text/html,blank') as page:
        client.send('Fetch.enable', {'patterns': [{'urlPattern': VIDEO}]}, session=page)
        client.events.clear()
        navigation = enqueue(client, page, 'Page.navigate', {'url': VIDEO})
        respond(client, VIDEO, 'text/html; charset=utf-8', DOCUMENT, page)
        wait_for_navigation(client, page, navigation)
        wait_for(client, page, 'document.title', 'Workshop - YouTube')
        if desktop is not None:
            presented_png(desktop[1], screenshot_png(client, page))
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


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog='Example: %(prog)s --browser ./manganese --suite ./dist/extension-suite',
    )
    revision = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {revision})')
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument('--browser', type=Path, help='combined static Manganese executable')
    target.add_argument('--hydrogen', type=Path, help='pinned Hydrogen r2 executable')
    parser.add_argument('--suite', type=Path, required=True, help='production dist/extension-suite from extensions 7e3cbdc')
    parser.add_argument('--tinyland', type=Path, help='also compare the presented Wayland frame')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if args.tinyland and not args.browser:
        parser.error('--tinyland requires --browser')
    prepare_loopback()
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory).resolve() / 'suite'
        package(args.suite.resolve(strict=True), root, full=True, organizer=False)
        if args.hydrogen:
            print('Hydrogen r2', capture.verify_browser(args.hydrogen), flush=True)
            profile = root.parent / 'profile'
            profile.mkdir(mode=0o700)
            capture.replay(args.hydrogen, profile, '', ['transcript'], lambda client, _: exercise(client, root, None))
        else:
            with renderer_pool.delegated():
                exercise(args.browser.resolve(strict=True), root, args.tinyland)


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'transcript.py: {error}')
