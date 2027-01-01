"""Check worker registration, messaging and Tansu alarm recovery in the installed suite."""

import argparse
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import time

from journey import capture, connected, prepare_loopback, renderer_pool, text, worker_session
from right_click import evict, wait_for
from settings import IDENTITY, install_current
from transcript import SUBTITLES, video


URL = f'chrome-extension://{IDENTITY}/service-worker.js'


def registered(client: capture.Cdp, seen: set[str], *, not_before: int | None = None) -> tuple[str, str]:
    created = client.wait_event('Target.targetCreated', timeout=42)
    if not_before is not None and time.time_ns() // 1_000_000 < not_before:
        raise ValueError('the import alarm woke a worker before the scheduled time')
    target, worker = worker_session(client, IDENTITY)
    match created:
        case {'targetInfo': {'targetId': identifier, 'type': 'service_worker', 'url': url}} if identifier == target and url == URL:
            pass
        case _:
            raise ValueError(f'wrong service worker registration: {created!r}')
    if target in seen:
        raise ValueError('a retired worker target reappeared')
    seen.add(target)
    listeners = """String(self instanceof ServiceWorkerGlobalScope &&
        globalThis.lifecycleProbe === undefined && [
            chrome.runtime.onMessage, chrome.runtime.onMessageExternal, chrome.runtime.onConnect,
            chrome.commands.onCommand, chrome.tabs.onRemoved, chrome.tabs.onUpdated,
            chrome.webRequest.onSendHeaders, chrome.alarms.onAlarm
        ].every(event => event.hasListeners()))"""
    if text(client, worker, listeners) != 'true':
        raise ValueError('the installed module did not register its listeners in a fresh global')
    return target, worker


def schedule(client: capture.Cdp, worker: str) -> int:
    text(client, worker, """globalThis.observedAlarm = '';
        chrome.alarms.get('tansu/imports').then(
            alarm => observedAlarm = JSON.stringify(alarm) ?? 'missing',
            error => observedAlarm = String(error));
        'requested'""")
    wait_for(client, worker, "observedAlarm && 'ready'", 'ready')
    alarm = text(client, worker, 'observedAlarm')
    match json.loads(alarm):
        case {'name': 'tansu/imports', 'periodInMinutes': 1, 'scheduledTime': int(due)}:
            return due
        case _:
            raise ValueError(f'wrong installed schedule: {alarm}')


def retire(client: capture.Cdp, attached: tuple[str, str]) -> None:
    old = evict(client, hydrogen=False, attached=attached)
    if client.wait_event('Target.targetDestroyed', timeout=6)['targetId'] != old:
        raise ValueError('wrong worker destroyed')
    if any(event.get('method') in {'Target.targetCreated', 'Target.targetDestroyed'} for event in client.events):
        raise ValueError('unexpected service worker generation')


def delivery(client: capture.Cdp, page: str) -> None:
    request = f"chrome.runtime.sendMessage('{IDENTITY}', {{action:'getSubtitle'}})"
    if client.evaluate(page, request, timeout=16) != {'transcript': SUBTITLES}:
        raise ValueError('the installed worker did not return the expected subtitles')


def denied(client: capture.Cdp, other: str, *, idle: bool = False) -> None:
    if text(client, other, 'typeof globalThis.chrome?.runtime?.sendMessage') != 'undefined':
        raise ValueError('unrelated origin can send external messages')
    if idle:
        client.send('Target.getTargets')
        if any(event.get('method') == 'Target.targetCreated' for event in client.events):
            raise ValueError('a new registration appeared before the wake event')


def exercise(client: capture.Cdp, unrelated: str, seen: set[str], *, launched_ms: int, restart: bool) -> None:
    with capture.visit(client, unrelated) as other, capture.visit(client, 'data:text/html,blank') as page:
        video(client, page, None)
        client.send('Target.setDiscoverTargets', {'discover': True, 'filter': [{'type': 'service_worker'}, {'exclude': True}]})
        denied(client, other)
        delivery(client, page)
        first = registered(client, seen)
        wrong = f"chrome.runtime.sendMessage('{IDENTITY}', {{action:'getTranscript', tabId:2147483647}})"
        if client.evaluate(page, wrong) != {'error': 'External requests can only access the sending tab.'}:
            raise ValueError('the installed worker accepted a request for another tab')
        delivery(client, page)
        due = schedule(client, first[1])
        if not launched_ms + 30000 <= due <= time.time_ns() // 1_000_000 + 30000:
            raise ValueError('the initial half-minute alarm is missing or stale')
        retire(client, first)
        print('one worker with all eight event subscriptions, subtitles and sender checks passed', flush=True)
        if not restart:
            denied(client, other, idle=True)
            delivery(client, page)
            second = registered(client, seen)
            if schedule(client, second[1]) != due:
                raise ValueError('message wake changed the import schedule')
            retire(client, second)
            print('message woke a fresh worker and kept the schedule', flush=True)
            denied(client, other)
            third = registered(client, seen, not_before=due)
            if schedule(client, third[1]) != due + 60000:
                raise ValueError('the import timer advanced by the wrong period')
            delivery(client, page)
            retire(client, third)
            print('the original import alarm woke a fresh worker and advanced by one minute', flush=True)
        client.send('Target.setDiscoverTargets', {'discover': False})


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""On Threadripper, use cpu-slot to set CPU_SLOT_COUNT and delegate renderer limits.
  unshare -Urn python3 -B oracle/harness/engine-page/suite_worker.py --browser "$BROWSER" --suite "$SUITE"

Use a private network namespace and TMPDIR for the disposable profile.
Allow a real 30-second alarm. Ctrl-C closes the session and exits by
SIGINT (130 in a shell). A second Ctrl-C forces exit. Rerun from the start.

{capture.FOOTER}""")
    revision = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {revision})'
                        + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('--browser', type=Path, required=True, help='native static Manganese executable')
    parser.add_argument('--suite', type=Path, required=True, help='unmodified extensions a5b5f69e distribution')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    prepare_loopback()
    browser = args.browser.resolve(strict=True)
    with renderer_pool.delegated(), tempfile.TemporaryDirectory() as directory:
        base = Path(directory).resolve()
        root = base / 'installed'
        profile = base / 'profile'
        profile.mkdir(mode=0o700)
        install_current(args.suite.resolve(strict=True), root)
        site = base / 'site'
        site.mkdir()
        (site / 'unrelated.html').write_text('<!doctype html><title>Local notes</title>', encoding='utf-8')
        seen: set[str] = set()
        with capture.serve(site) as url:
            for restart in (False, True):
                # Tansu can create its alarm before the debugger attaches.
                launched_ms = time.time_ns() // 1_000_000
                with connected(browser, profile, extensions=(root,)) as client:
                    exercise(client, url + '/unrelated.html', seen, launched_ms=launched_ms, restart=restart)
        if len(seen) != 4:
            raise ValueError('wrong total count of worker generations')
        print('same profile recovered across browser restart, four distinct worker generations')


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, RuntimeError, ValueError) as error:
        sys.exit(f'suite_worker.py: {error}')
