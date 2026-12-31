"""Check the experimental renderer pool with the real crawler and an isolated allocation failure."""
from contextlib import ExitStack
from enum import StrEnum
from http.client import HTTPConnection
import os
from pathlib import Path
from queue import Empty, SimpleQueue
import re
import select
import signal
import subprocess
import sys
import tempfile
import time

import journey
import renderer_pool
from renderer_pool import MIB, cleanup, counters, delegated, value, wait_empty
from cdp import CdpError
import crawler
from crawler import SCRATCH, WPT

POOLED = SCRATCH / 'engine-page/pooled/x86_64-unknown-linux-musl/release/manganese'
EMBEDDED = SCRATCH / 'engine-static/page/manganese'
CRABC = EMBEDDED.with_name('manganese-crabc')


class Linkage(StrEnum):
    SHARED = 'shared'
    STATIC = 'static'
    CRABC = 'crabc'


def address_space(proc: Path) -> tuple[int, int]:
    limits = (proc / 'limits').read_text()
    cap = re.search(r'^Max address space\s+(\d+)\s+(\d+)\s+bytes\s*$', limits, re.MULTILINE)
    size = re.search(r'^VmSize:\s+(\d+) kB$', (proc / 'status').read_text(), re.MULTILINE)
    if not cap or cap[1] != cap[2] or not size or not 0 < int(size[1]) * 1024 <= int(cap[1]):
        raise ValueError(f'invalid worker address space in {proc}')
    return int(size[1]) * 1024, int(cap[1])


def inspect(leaf: Path) -> int:
    if value(leaf / 'memory.max') != 64 * MIB or value(leaf / 'memory.swap.max') != 0:
        raise ValueError(f'wrong renderer budget in {leaf}')
    pid = value(leaf / 'cgroup.procs')
    if (leaf / 'cgroup.threads').read_text().split() != [str(pid)]:
        raise ValueError(f'expected only the renderer main thread in {leaf}')
    size, limit = address_space(Path('/proc') / str(pid))
    if not 96 << 30 <= limit <= 98 << 30:
        raise ValueError('unexpected renderer address limit')
    if not 0 <= limit - size <= 65 * MIB:
        raise ValueError('unexpected virtual headroom after startup')
    print('renderer', leaf.name, 'pid', pid, 'virtual KiB', size // 1024,
          'limit KiB', limit // 1024, 'charged bytes', value(leaf / 'memory.current'), flush=True)
    return pid


def exhaust(client: journey.capture.Cdp, tab: str, size: int) -> None:
    try:
        client.send('Runtime.evaluate', {'expression': f'new Uint8Array({size}*1024*1024).fill(7).length',
                                          'returnByValue': True}, session=tab, timeout=10)
    except CdpError as error:
        print('allocation result', error, flush=True)
    else:
        raise ValueError('oversized allocation unexpectedly returned')


def pressure(pages: Path, host: Path) -> None:
    with journey.connected(host) as client, journey.capture.visit(client, 'data:text/html,<title>Sibling</title>') as sibling:
        before = {path: inspect(path) for path in pages.glob('page-*')}
        if len(before) != 2:
            raise ValueError('expected the initial blank page and one sibling')
        with journey.capture.visit(client, 'data:text/html,<title>Pressure</title>') as tab:
            new = set(pages.glob('page-*')) - before.keys()
            if len(new) != 1:
                raise ValueError('expected exactly one additional renderer')
            victim = new.pop()
            pid = inspect(victim)
            for size in (2, 8, 24):
                expression = f"String(new Uint8Array({size}*1024*1024).fill(7).at(-1))"
                if journey.text(client, tab, expression) != '7' or inspect(victim) != pid:
                    raise ValueError(f'failed to fill {size} MiB before exhaustion')
            if counters(victim / 'memory.events')['max']:
                raise ValueError('a routine collection hit the page limit')
            with (victim / 'memory.events.local').open() as local:
                exhaust(client, tab, 60)
                victim_events = renderer_pool.parse_counters(local.read())
            siblings = {path.name: counters(path / 'memory.events.local') for path in before}
            print('victim events', victim_events, 'surviving page events', siblings, flush=True)
            if not victim_events['max'] or victim_events['oom_group_kill'] != 1:
                raise ValueError('the pressured renderer did not hit its own limit')
            if any(event['max'] or event['oom_kill'] for event in siblings.values()):
                raise ValueError('a surviving page hit its limit')
            if journey.text(client, sibling, "document.title+'|'+(40+2)") != 'Sibling|42':
                raise ValueError('a sibling stopped responding')
        events = counters(pages / 'memory.events')
        if events['oom_group_kill'] != 1 or not events['oom_kill'] or counters(pages / 'memory.events.local')['max']:
            raise ValueError(f'expected one group kill without exhausting the aggregate, got {events}')
        with journey.capture.visit(client, 'data:text/html,<title>After</title>') as replacement:
            if journey.text(client, replacement, 'document.title') != 'After':
                raise ValueError('failed to create a page after renderer death')
            if victim.exists() or (Path('/proc') / str(pid)).exists():
                raise ValueError('the browser did not reap the pressured page by replacement load')
            after = {path: inspect(path) for path in pages.glob('page-*')}
            if len(after) != len(before) + 1 or not before.items() <= after.items():
                raise ValueError('a sibling was replaced or extra renderers remain')


def expect_request(requests: SimpleQueue[tuple[str, str]], expected: str) -> None:
    try:
        path, _ = requests.get(timeout=5)
    except Empty as error:
        raise TimeoutError(f'missing loopback request for {expected}') from error
    if path != expected:
        raise ValueError(f'expected request for {expected}, got {path}')


def sample_hosts(pages: Path, host: Path) -> None:
    for hostname in ['127.0.0.1', 'localhost']:
        with (journey.connected(host) as client, journey.application('local') as app, ExitStack() as tabs):
            menu, requests, _, _ = app
            url = menu.replace('127.0.0.1', hostname, 1)
            for count in range(1, 11):
                page = tabs.enter_context(journey.capture.visit(client, url))
                expect_request(requests, '/menu')
                observed = journey.text(client, page, "[location.hostname,document.title,document.domain].join('|')")
                if observed != f'{hostname}|Order|{hostname}':
                    raise ValueError(f'wrong document on {hostname}: {observed}')
                if count in (1, 10):
                    workers = {inspect(leaf) for leaf in pages.glob('page-*')}
                    if len(workers) != count + 1:
                        raise ValueError('expected one renderer per tab and the initial blank page')
                    anonymous = 0
                    for pid in workers:
                        status = (Path('/proc') / str(pid) / 'status').read_text()
                        match = re.search(r'^RssAnon:\s+(\d+) kB$', status, re.MULTILINE)
                        if not match:
                            raise ValueError(f'missing anonymous RSS for {pid}')
                        anonymous += int(match[1])
                    print(hostname, 'tabs', count, 'with blank, anonymous KiB', anonymous,
                          'pool bytes', value(pages / 'memory.current'), flush=True)

            journey.text(client, page, """
                const stock = new XMLHttpRequest();
                stock.open('GET', '/stock?item=coffee');
                stock.onload = () => fetch('/callback');
                stock.send();
                'started'
            """)
            expect_request(requests, '/stock?item=coffee')
            expect_request(requests, '/callback')
            if journey.text(client, page, "stock.status + ':' + stock.responseText") != '200:reserved':
                raise ValueError(f'failed to read stock on {hostname}')
        if list(pages.glob('page-*')) or counters(pages / 'memory.events')['max']:
            raise ValueError(f'remaining renderers or memory limit reached on {hostname}')


def switch_origin(pages: Path, host: Path) -> None:
    with (journey.connected(host) as client,
          journey.application('A') as first, journey.application('B') as second,
          journey.capture.visit(client, second[0]) as sibling):
        read = "location.origin + '|' + localStorage.getItem('marker')"
        if journey.text(client, sibling, "localStorage.marker = 'B'") != 'B':
            raise ValueError('could not write sibling marker')
        stable = {leaf: inspect(leaf) for leaf in pages.glob('page-*')}
        if len(stable) != 2:
            raise ValueError('expected the blank tab and one sibling')

        def current() -> tuple[Path, int]:
            live = {leaf: inspect(leaf) for leaf in pages.glob('page-*')}
            if len(live) != 3 or not stable.items() <= live.items():
                raise ValueError('origin switch replaced a sibling or left extra renderers')
            leaf, = live.keys() - stable.keys()
            return leaf, live[leaf]

        with journey.capture.visit(client, first[0]) as page:
            if journey.text(client, page, read) != first[0].removesuffix('/menu') + '|null':
                raise ValueError('the first page inherited storage from the other port')
            journey.text(client, page, "localStorage.marker = 'A'")
            for app in (first, second):
                expect_request(app[1], '/menu')
            client.send('Network.enable', session=page)
            for source, target, marker in [(first, second, 'B'), (second, first, 'A')]:
                menu, requests, release, delivered = source
                start = menu.removesuffix('menu')
                destination = target[0].removesuffix('menu')
                leaf, pid = current()
                if source is first:
                    journey.click(client, page, 41, 38)
                else:
                    journey.text(client, page, """
                        let pending = new XMLHttpRequest();
                        pending.open('GET', '/next');
                        pending.send();
                        'sent'
                    """)
                expect_request(requests, '/next')
                journey.replace(client, page, start, destination)
                if leaf.exists() or (Path('/proc') / str(pid)).exists():
                    raise ValueError('the old renderer survived the replacement load')
                current()
                journey.check_late_response(client, page, start, release, delivered)
                expect_request(target[1], '/replacement')
                if journey.text(client, page, read) != destination.removesuffix('/') + '|' + marker:
                    raise ValueError('wrong storage area after switching origins')
                if journey.text(client, sibling, read) != second[0].removesuffix('/menu') + '|B':
                    raise ValueError('sibling storage changed during navigation')
    if list(pages.glob('page-*')) or counters(pages / 'memory.events')['max']:
        raise ValueError('origin switch left renderer groups or reached a limit')
    print('two origin switches, renderers reaped before late replies, sibling and storage intact', flush=True)


def worker_pid(pages: Path, stable: dict[Path, int], role: bytes) -> int:
    live = {leaf: inspect(leaf) for leaf in pages.glob('page-*')}
    if not stable.items() <= live.items():
        raise ValueError('worker startup replaced a page process')
    worker, = live.keys() - stable.keys()
    pid = live[worker]
    args = (Path('/proc') / str(pid) / 'cmdline').read_bytes().split(b'\0')
    if args[1:] != [role, b'']:
        raise ValueError(f'expected {role!r} in its own renderer group')
    return pid


def wait_for_exit(client: journey.capture.Cdp, pages: Path, stable: dict[Path, int], pid: int) -> None:
    # Target.detachedFromTarget can precede asynchronous teardown. Observe
    # complete browser command turns until both the PID and its charge are gone.
    deadline = time.monotonic() + 2
    while (Path('/proc') / str(pid)).exists() or set(pages.glob('page-*')) != stable.keys():
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError(f'renderer {pid} or its group survived teardown')
        client.send('Target.getTargets', timeout=remaining)
    if any(inspect(leaf) != expected for leaf, expected in stable.items()):
        raise ValueError('renderer teardown disturbed a surviving page')


def dedicated_lifetime(pages: Path, host: Path) -> None:
    assets = {'/alive.js': ('application/javascript', b"onmessage = e => postMessage(e.data + 1);")}
    with journey.connected(host) as client, journey.application('late', assets=assets) as app:
        menu, requests, release, delivered = app
        initial, = pages.glob('page-*')
        blank = inspect(initial)
        with journey.capture.visit(client, menu) as page:
            stable = {leaf: inspect(leaf) for leaf in pages.glob('page-*')}
            if len(stable) != 2 or stable.get(initial) != blank:
                raise ValueError('expected the original blank tab and one loaded page')
            journey.text(client, page, "window.agent = new Worker('/next'); 'pending'")
            journey.expect_paths(requests, '/menu', '/next')

            def replace() -> int:
                started = client.evaluate(page, """
                    agent.terminate();
                    window.agent = new Worker('/alive.js');
                    new Promise(resolve => {
                        agent.onmessage = e => resolve(e.data);
                        agent.onerror = () => resolve('failed');
                        agent.postMessage(42);
                    })
                """, timeout=6)
                if started != 43:
                    raise ValueError(f'could not replace dedicated worker: {started}')
                expect_request(requests, '/alive.js')
                return worker_pid(pages, stable, b'--dedicated')

            first = replace()
            release.set()
            if not delivered.wait(timeout=5):
                raise TimeoutError('no late script response')
            if client.send('Network.getCookies', {'urls': [menu]}, session=page).get('cookies') != []:
                raise ValueError('canceled worker script set a cookie')
            second = replace()
            if (Path('/proc') / str(first)).exists():
                raise ValueError('terminated worker process survived replacement')
        wait_for_exit(client, pages, {initial: blank}, second)
    if list(pages.glob('page-*')) or counters(pages / 'memory.events')['max']:
        raise ValueError('dedicated worker trial left renderer groups or reached a limit')
    print('dedicated worker charged separately, blocked startup canceled, replacement and tab closure reaped', flush=True)


def remote_lifetime(pages: Path, host: Path) -> None:
    frame = b"""<!doctype html><title>Order</title>
        <script>
            onmessage = e => { if (e.source === parent && e.data === 'reload') location.reload(); };
            parent.postMessage(document.referrer, '*');
        </script>"""
    traffic: SimpleQueue[tuple[str, dict[str, str]]] = SimpleQueue()
    with (
        journey.connected(host) as client,
        journey.application('', assets={'/order': ('text/html', frame)}, observed=traffic) as shop,
        journey.application('') as local,
    ):
        target = shop[0].removesuffix('/menu').replace('127.0.0.1', 'localhost')
        source = local[0].removesuffix('/menu')
        initial, = pages.glob('page-*')
        blank = inspect(initial)
        with journey.capture.visit(client, target + '/menu') as seed:
            cookie = journey.text(client, seed, "document.cookie='private=one; SameSite=Lax'; document.cookie")
            if 'private=one' not in cookie or traffic.get(timeout=5)[0] != '/menu':
                raise ValueError('could not seed the child origin')
        with journey.capture.visit(client, local[0]) as page:
            stable = {leaf: inspect(leaf) for leaf in pages.glob('page-*')}
            if len(stable) != 2 or stable.get(initial) != blank:
                raise ValueError('expected only the new tab and the original blank tab')

            def request(script: str) -> int:
                result = client.evaluate(page, f"""new Promise(resolve => {{
                    window.onmessage = e => {{
                        if (e.source === frames[0] && e.origin === '{target}') resolve(e.data);
                    }};
                    {script}
                }})""", timeout=5)
                path, headers = traffic.get(timeout=5)
                if (result != source + '/' or path != '/order' or headers.get('referer') != result
                        or headers.get('sec-fetch-site') != 'cross-site' or headers.get('sec-fetch-dest') != 'iframe'
                        or 'cookie' in headers):
                    raise ValueError(f'unexpected child request: {path!r}, {headers!r}, {result!r}')
                return worker_pid(pages, stable, b'--frame')

            first = request(f"""
                const frame = document.createElement('iframe');
                frame.src = '{target}/order';
                document.body.appendChild(frame);
            """)
            second = request(f"frames[0].postMessage('reload', '{target}');")
            if second == first or (Path('/proc') / str(first)).exists():
                raise ValueError('reloading the child retained its process')
            if journey.text(client, page, "document.querySelector('iframe').remove(); 'removed'") != 'removed':
                raise ValueError('could not remove the child')
            wait_for_exit(client, pages, stable, second)
            if not traffic.empty():
                raise ValueError('unexpected request during child removal')
        wait_for_exit(client, pages, {initial: blank}, second)
    if list(pages.glob('page-*')) or counters(pages / 'memory.events')['max']:
        raise ValueError('unexpected renderer retention or memory pressure after child removal')
    print('isolated child reloaded and exited without first-party cookies or parent replacement', flush=True)


def service_lifetime(pages: Path, host: Path) -> None:
    script = b"""
        self.oninstall = e => e.waitUntil(skipWaiting());
        self.onactivate = e => e.waitUntil(clients.claim());
        self.onmessage = e => e.waitUntil(fetch('/next'));
    """
    assets = {'/observe.js': ('application/javascript', script)}
    with journey.connected(host) as client, journey.application('late', assets=assets) as app:
        menu, requests, release, delivered = app
        initial, = pages.glob('page-*')
        blank = inspect(initial)
        session = initial_session(client)
        with journey.capture.visit(client, menu) as page:
            stable = {leaf: inspect(leaf) for leaf in pages.glob('page-*')}
            if len(stable) != 2 or stable.get(initial) != blank:
                raise ValueError('expected a new tab and the original blank tab')
            state = client.evaluate(page, """
                (async () => {
                    await navigator.serviceWorker.register('/observe.js');
                    const {active} = await navigator.serviceWorker.ready;
                    active.postMessage('go');
                    return active.state;
                })()
            """, timeout=6)
            if state != 'activated':
                raise ValueError(f'failed to activate service worker: {state}')
            journey.expect_paths(requests, '/menu', '/observe.js', '/next')
            pid = worker_pid(pages, stable, b'--service')
        wait_for_exit(client, pages, {initial: blank}, pid)
        release.set()
        if not delivered.wait(timeout=5):
            raise TimeoutError('no late service worker response')
        if client.send('Network.getCookies', {'urls': [menu]}, session=session).get('cookies') != []:
            raise ValueError('closed service worker set a cookie')
        if not requests.empty():
            raise ValueError('service worker requested more data after closing')
    if list(pages.glob('page-*')) or counters(pages / 'memory.events')['max']:
        raise ValueError('service worker left renderer groups or reached a limit')
    print('service worker charged separately and reaped with its pending request', flush=True)


def service_burst(pages: Path, host: Path) -> None:
    script = b"""
        const log = [];
        onmessage = event => {
            log.push(event.data);
            if (event.ports.length) event.ports[0].postMessage(log.join(','));
        };
    """
    with journey.connected(host) as client, journey.application('', assets={
        '/batch.js': ('application/javascript', script),
    }) as (menu, requests, _, _), journey.capture.visit(client, menu) as page:
        stable = {leaf: inspect(leaf) for leaf in pages.glob('page-*')}
        reply = client.evaluate(page, """
            (async () => {
                await navigator.serviceWorker.register('/batch.js');
                const {active} = await navigator.serviceWorker.ready;
                window.recipient = active;
                const channel = new MessageChannel();
                const answer = new Promise(resolve => channel.port1.onmessage = e => resolve(e.data));
                for (let i = 0; i < 15; ++i) active.postMessage(i);
                active.postMessage(15, [channel.port2]);
                return answer;
            })()
        """, timeout=6)
        if reply != ','.join(map(str, range(16))):
            raise ValueError(f'wrong service message sequence: {reply}')
        journey.expect_paths(requests, '/menu', '/batch.js')
        pid = worker_pid(pages, stable, b'--service')
        journey.text(client, page, "for (let i = 0; i < 4096; ++i) recipient.postMessage(i); 'sent'")
        wait_for_exit(client, pages, stable, pid)
        if journey.text(client, page, 'location.pathname') != '/menu' or not requests.empty():
            raise ValueError('service message overflow disturbed its owner')
    if list(pages.glob('page-*')) or counters(pages / 'memory.events')['max']:
        raise ValueError('service message burst left renderer groups or reached a limit')
    print('service message batch delivered in order and overflow reaped', flush=True)


def initial_session(client: journey.capture.Cdp) -> str:
    targets = client.send('Target.getTargets').get('targetInfos')
    if (not isinstance(targets, list) or len(targets) != 1 or not isinstance(targets[0], dict)
            or targets[0].get('url') != 'about:blank'):
        raise ValueError('expected only the initial blank tab')
    target = targets[0].get('targetId')
    if not isinstance(target, str) or not target:
        raise ValueError('missing target ID for the initial tab')
    session = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True}).get('sessionId')
    if not isinstance(session, str) or not session:
        raise ValueError('missing session ID for the initial tab')
    return session


def admission(pages: Path, host: Path, linkage: Linkage) -> None:
    limit = pages / 'memory.max'
    with journey.connected(host) as client, ExitStack() as tabs:
        session = initial_session(client)
        sibling = tabs.enter_context(journey.capture.visit(client, 'data:text/html,<title>Sibling</title>'))
        journey.text(client, session, "window.marker='original'")
        workers = {leaf: inspect(leaf) for leaf in pages.glob('page-*')}
        if len(workers) != 2:
            raise ValueError('expected two live renderer groups')
        if linkage is not Linkage.SHARED:
            for pid in workers.values():
                status = (Path('/proc') / str(pid) / 'status').read_text()
                if not re.search(r'^THP_enabled:\s+0$', status, re.MULTILINE):
                    raise ValueError('renderer permits transparent huge pages')
        before = counters(pages / 'memory.events')
        original = value(limit)
        cap = value(pages / 'memory.current') + 32 * MIB
        destination = {'url': 'data:text/html,<title>Replacement</title>'}
        with cleanup() as stack:
            stack.callback(limit.write_text, str(original))
            limit.write_text(str(cap))
            if linkage is not Linkage.SHARED:
                targets = client.send('Target.getTargets')
                try:
                    client.send('Target.createTarget', destination)
                except CdpError as error:
                    if error.error != {'code': -32000, 'message': 'net::ERR_INSUFFICIENT_RESOURCES'}:
                        raise
                else:
                    raise ValueError('acknowledged a tab before confirming its renderer budget')
                connection = HTTPConnection(*client.socket.connection.getpeername()[:2], timeout=3)
                try:
                    connection.request('PUT', '/json/new?about:blank')
                    response = connection.getresponse()
                    if response.status != 503 or response.read() != b'net::ERR_INSUFFICIENT_RESOURCES':
                        raise ValueError('HTTP target creation failed to report the full renderer pool')
                finally:
                    connection.close()
                if client.send('Target.getTargets') != targets:
                    raise ValueError('refused tab changed the target list')
            reply = client.send('Page.navigate', destination, session=session)
            if reply.get('loaderId') or reply.get('errorText') != 'net::ERR_INSUFFICIENT_RESOURCES':
                raise ValueError(f'expected refusal with less than one renderer budget free: {reply!r}')
            if journey.text(client, session, 'window.marker') != 'original':
                raise ValueError('refusal replaced the active document')
            if journey.text(client, sibling, 'document.title') != 'Sibling':
                raise ValueError('refusal disturbed the sibling')
            if workers != {leaf: inspect(leaf) for leaf in pages.glob('page-*')}:
                raise ValueError('refusal changed the live renderer groups')
        reply = client.send('Page.navigate', destination, session=session)
        if reply.get('errorText') or not reply.get('loaderId'):
            raise journey.capture.NavigationError(reply)
        if journey.text(client, session, 'document.title') != 'Replacement':
            raise ValueError('navigation failed after the budget was restored')
        with journey.capture.visit(client, 'data:text/html,<title>Retry</title>') as retry:
            if journey.text(client, retry, 'document.title') != 'Retry':
                raise ValueError('new tab failed after the budget was restored')
        if counters(pages / 'memory.events')['max'] != before['max']:
            raise ValueError('admission trial reached a hard limit')
    if list(pages.glob('page-*')):
        raise ValueError('renderer group survived the admission trial')
    print('refused a replacement before pressure, both tabs intact, retry succeeded', flush=True)


def aggregate(pages: Path, host: Path) -> None:
    with journey.connected(host) as client:
        session = initial_session(client)
        if journey.text(client, session, "'ready'") != 'ready':
            raise ValueError('initial tab did not respond')
        leaf, = pages.glob('page-*')
        pid = inspect(leaf)
        limit = pages / 'memory.max'
        original = value(limit)
        cap = value(pages / 'memory.current') + 8 * MIB
        if cap >= value(leaf / 'memory.max'):
            raise ValueError('expected a tighter aggregate limit than the single page')
        prior = counters(pages / 'memory.events.local')
        groups = counters(pages / 'memory.events')['oom_group_kill']
        with cleanup() as stack:
            stack.callback(limit.write_text, str(original))
            limit.write_text(str(cap))
            exhaust(client, session, 24)
        events = counters(pages / 'memory.events.local')
        if (events['max'] <= prior['max'] or events['oom'] <= prior['oom']
                or counters(pages / 'memory.events')['oom_group_kill'] != groups + 1):
            raise ValueError(f'expected a pool limit event and one more group kill, got {events}')
        with journey.capture.visit(client, 'data:text/html,<title>Next</title>') as replacement:
            if journey.text(client, replacement, 'document.title') != 'Next':
                raise ValueError('browser did not recover after pool exhaustion')
    if (Path('/proc') / str(pid)).exists() or list(pages.glob('page-*')):
        raise ValueError('the browser left a renderer after pool exhaustion')
    print('aggregate cap', cap, 'events', events, flush=True)


def kill_browser(process: subprocess.Popen[bytes], workers: list[int], timeout: float) -> None:
    def stop_survivor(fd: int) -> None:
        if fd in pending:
            try:
                signal.pidfd_send_signal(fd, signal.SIGKILL)
            except ProcessLookupError:
                pass

    with cleanup() as stack:
        poll = select.poll()
        pending: dict[int, int] = {}
        for pid in workers:
            fd = os.pidfd_open(pid)
            stack.callback(os.close, fd)
            pending[fd] = pid
            stack.callback(stop_survivor, fd)
            poll.register(fd, select.POLLIN)
        if poll.poll(0):
            raise ValueError('a worker died before its parent')
        process.kill()
        if process.wait(timeout=5) != -signal.SIGKILL:
            raise ValueError('expected the browser to die by SIGKILL')
        deadline = time.monotonic() + timeout
        while pending:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f'workers survived the browser: {list(pending.values())}')
            for fd, event in poll.poll(remaining * 1000):
                if not event & select.POLLIN:
                    raise ValueError(f'unexpected event {event} for worker {pending[fd]}')
                poll.unregister(fd)
                del pending[fd]


def browser_death(pages: Path, host: Path) -> None:
    manager = pages.parent / 'manager/cgroup.procs'
    with journey.application('late') as (url, requests, _, _), journey.running(host) as (process, client):
        tab = initial_session(client)
        result = client.send('Page.navigate', {'url': url}, session=tab)
        if result.get('errorText') or not isinstance(result.get('loaderId'), str) or not result['loaderId']:
            raise journey.capture.NavigationError(result)
        if journey.text(client, tab, 'state') != 'ready':
            raise ValueError(f'failed to load the pending request fixture: {result}')
        if journey.text(client, tab, """
                let request = new XMLHttpRequest();
                request.open('GET', '/next');
                request.send();
                'sent'
            """) != 'sent':
            raise ValueError('could not send the pending request')
        try:
            if [requests.get(timeout=5)[0] for _ in range(2)] != ['/menu', '/next']:
                raise ValueError('unexpected requests before browser death')
        except Empty as error:
            raise TimeoutError('the request did not reach the server') from error
        leaf, = pages.glob('page-*')
        page = inspect(leaf)
        network = set(map(int, manager.read_text().split())) - {os.getpid(), process.pid}
        if not network or any((Path('/proc') / str(pid) / 'cmdline').read_bytes().split(b'\0')[1:] != [b'--network', b'']
                              for pid in network):
            raise ValueError(f'expected network workers in the manager: {network}')
        for pid in network:
            size, limit = address_space(Path('/proc') / str(pid))
            if limit != 384 * MIB or size >= limit:
                raise ValueError('unexpected network worker address budget')
            print('network worker', pid, 'virtual KiB', size // 1024, 'limit KiB', limit // 1024, flush=True)
        kill_browser(process, [page, *network], timeout=5)
        wait_empty(pages)
        if manager.read_text().split() != [str(os.getpid())]:
            raise ValueError('unexpected surviving manager process')
        leaf.rmdir()
        print('browser killed with XHR pending, page and network workers exited, budget reclaimed', flush=True)


def sandbox(pages: Path) -> list[str]:
    command = ['bwrap', '--die-with-parent', '--unshare-pid', '--unshare-ipc', '--clearenv',
               '--tmpfs', '/', '--proc', '/proc', '--dev', '/dev', '--tmpfs', '/tmp', '--chdir', '/']
    for limit in ('memory.max', 'memory.swap.max'):
        path = str(pages.parent / limit)
        command.extend(['--ro-bind', path, path])
    command.extend(['--bind', str(pages), str(pages)])
    return command


def standalone(pages: Path, host: Path, executable: Path, case: crawler.TestCase) -> list[str]:
    return [*sandbox(pages), '--setenv', 'MANGANESE', '/manganese',
            '--setenv', 'MANGANESE_TEST_PROFILE', '/tmp/profile',
            '--ro-bind', str(host), '/manganese', '--ro-bind', str(executable), '/crawler',
            '--remount-ro', '/', '--', '/crawler', *case.arguments()]


def run_client(command: list[str], timeout: int, *, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    with subprocess.Popen(command, env=env, start_new_session=True, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, text=True) as process:
        try:
            output, _ = process.communicate(timeout=timeout)
        except BaseException:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            raise
        return subprocess.CompletedProcess(command, process.returncode, output)


def desktop_pool(host: Path) -> None:
    with delegated() as outer, cleanup() as stack:
        root = outer / 'workstation'
        root.mkdir()
        stack.callback(root.rmdir)
        (root / 'memory.swap.max').write_text('0')
        (root / 'memory.max').write_text(str(384 * MIB))
        with renderer_pool.renderer_groups(root, outer.parent / 'manager') as pages:
            for group, field, invalid in [(root, 'memory.max', 385 * MIB), (root, 'memory.swap.max', MIB),
                                          (pages, 'memory.max', 257 * MIB), (pages, 'memory.swap.max', MIB)]:
                limit = group / field
                original = limit.read_text()
                with cleanup() as restore:
                    restore.callback(limit.write_text, original)
                    limit.write_text(str(invalid))
                    result = subprocess.run([host, '--headless', '--remote-debugging-port=0', 'about:blank'],
                                            capture_output=True, timeout=10, stdin=subprocess.DEVNULL)
                    if (result.returncode == 0 or b'private renderer pool' not in result.stderr
                            or b'DevTools listening' in result.stderr or list(pages.glob('page-*'))):
                        raise ValueError(f'unenforced {limit}: {result.stderr[:200]!r}')
            with journey.connected(host) as client:
                if journey.text(client, initial_session(client), 'String(6 * 7)') != '42':
                    raise ValueError('desktop renderer did not answer')
                leaf, = pages.glob('page-*')
                inspect(leaf)
            if list(pages.glob('page-*')):
                raise ValueError('desktop renderer survived shutdown')
            print('desktop delegation enforced both memory and swap limits', flush=True)


def main() -> None:
    parser = crawler.options(__doc__, 'Use cpu-slot outside a 384 MiB agent-admit leaf. Build with host.sh --pool '
                             'or use --linkage static or crabc after replay.sh --static or --static-crabc-browser.', Path(__file__), Path(journey.__file__), Path(renderer_pool.__file__),
                             WPT / 'local.py', journey.capture.ROOT / 'oracle/launch/cdp.py')
    parser.add_argument('--linkage', type=Linkage, choices=Linkage, default=Linkage.SHARED,
                        help='run the passive crawler on a shared build (default), or both crawler modes and the render pool on a static browser in an empty root')
    args = crawler.parse(parser)
    static = args.linkage is not Linkage.SHARED
    host = {Linkage.SHARED: POOLED, Linkage.STATIC: EMBEDDED, Linkage.CRABC: CRABC}[args.linkage]
    if static:
        desktop_pool(host)
    with delegated() as pages, tempfile.TemporaryDirectory(dir=SCRATCH) as profile:
        env = dict(os.environ, MANGANESE=str(host), MANGANESE_TEST_PROFILE=profile)
        cases = tuple(crawler.Journey) if static else (crawler.Journey.PASSIVE,)
        for case in cases:
            command = standalone(pages, host, args.crawler, case) if static else [args.crawler, *case.arguments()]
            crawler.verify(run_client(command, 90, env=env), case)
            leftovers = list(pages.glob('page-*'))
            if leftovers:
                raise ValueError(f'crawler left renderer groups: {leftovers}')
        print('crawler renderer peak', value(pages / 'memory.peak'), flush=True)
        print('crawler complete trial peak', value(pages.parent / 'memory.peak'), flush=True)
        events = counters(pages / 'memory.events')
        local = counters(pages / 'memory.events.local')
        print('crawler renderer events', events, 'pool only', local, flush=True)
        if events['max']:
            raise ValueError(f"crawler reached a limit, pool events {local['max']}, leaf events {events['max'] - local['max']}")
        if static:
            switch_origin(pages, host)
            sample_hosts(pages, host)
            dedicated_lifetime(pages, host)
            service_lifetime(pages, host)
            service_burst(pages, host)
            remote_lifetime(pages, host)
        admission(pages, host, args.linkage)
        pressure(pages, host)
        wait_empty(pages)
        if list(pages.glob('page-*')):
            raise ValueError('renderer groups remained after closing the pressure fixture')
        print('one renderer reaped, siblings intact, replacement loaded', flush=True)
        browser_death(pages, host)
        if counters(pages.parent / 'memory.events.local')['max']:
            raise ValueError('the trial hit the outer group limit')
    # Retired renderers can leave file pages charged to their old pool.
    # Measure the tighter aggregate cap in a new pool within the same leaf.
    with delegated() as pages:
        aggregate(pages, host)
        if counters(pages.parent / 'memory.events.local')['max']:
            raise ValueError('the trial hit the outer group limit')


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'pool.py: {error}')
