"""Compare how the frozen browser and the document service are launched and ended: the appliance's
command line, unknown switches, SIGTERM, SIGINT, SIGHUP and the death of the network process.

Run inside a network namespace that owns its loopback interface.
"""

import argparse
from collections.abc import Callable, Iterator
import contextlib
from dataclasses import dataclass
import json
import os
from pathlib import Path
import signal
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from typing import Any

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
import appliance
from cdp import Cdp
from witness import COMPARED_ERRORS, ERROR_LINE, Relay, await_ready, descendants, free_port, get_json
from witness_signals import run_interruptible

SITE = 'http://page.launcher.test'
START_URL = 'http://start.launcher.test/'
SHUTDOWN_DEADLINE = 8.0
COMMIT_INTERVAL = 35.0
"""Longer than the frozen browser's 30 second cookie commit interval."""


class Origin(socketserver.BaseRequestHandler):
    """A SOCKS5 relay that is also every origin behind it."""

    server: 'Origins'

    def handle(self) -> None:
        stream = self.request.makefile('rb')
        _, methods = stream.read(2)
        stream.read(methods)
        self.request.sendall(b'\x05\x00')
        _, _, _, address_type = stream.read(4)
        length = {1: 4, 4: 16}.get(address_type) or stream.read(1)[0]
        stream.read(length + 2)
        self.request.sendall(b'\x05\x00\x00\x01' + bytes(6))
        if stream.peek(1)[:1] in (b'\x16', b''):
            return
        path = stream.readline().split()[1].decode()
        while stream.readline() not in (b'\r\n', b''):
            pass
        self.server.requested.append(path)
        name = path.strip('/') or 'index'
        body = f'<title>{name}</title>'.encode()
        head = f'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {len(body)}\r\nConnection: close\r\n'
        match path:
            case '/hang':
                self.server.release.wait(30)
                return
            case '/half':
                self.request.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 4096\r\n\r\n' + body)
                self.server.release.wait(30)
                return
            case '/cached':
                head += 'Cache-Control: max-age=3600\r\n'
        self.request.sendall(head.encode() + b'\r\n' + body)


class Origins(Relay):
    def __init__(self) -> None:
        super().__init__(('127.0.0.1', 0), Origin)
        self.requested: list[str] = []
        self.release = threading.Event()


@contextlib.contextmanager
def serving_origins() -> Iterator[Origins]:
    with Origins() as origins:
        thread = threading.Thread(target=origins.serve_forever)
        thread.start()
        try:
            yield origins
        finally:
            origins.release.set()
            origins.shutdown()
            thread.join()


@dataclass(frozen=True)
class Signalled:
    """A shutdown signal, sent to the browser process or to its whole process group."""

    number: signal.Signals
    group: bool = False


SIGTERM, SIGINT, SIGHUP = map(Signalled, (signal.SIGTERM, signal.SIGINT, signal.SIGHUP))


@dataclass(frozen=True)
class Subject:
    executable: list[str]
    environment: dict[str, str]
    network_argument: bytes
    dropped_feature: str | None = None
    """A feature removed from the appliance's `--enable-features`. The frozen browser would
    otherwise keep its network service in the browser process, where the contract (3.5) does not."""


def alive(process: int) -> bool:
    try:
        return (Path('/proc') / str(process) / 'stat').read_bytes().rpartition(b')')[2].split()[0] != b'Z'
    except (FileNotFoundError, ProcessLookupError):
        return False


class Launch:
    """One browser process on a profile, started with the appliance's headless command line."""

    def __init__(self, subject: Subject, work: Path, relay: int, start_url: str, extra: tuple[str, ...]) -> None:
        self.subject, self.work = subject, work
        self.port = free_port()
        replaced = {'--remote-debugging-port': str(self.port), '--user-data-dir': f'{work}/profile',
                    '--disk-cache-dir': f'{work}/cache', '--proxy-server': f'socks5://127.0.0.1:{relay}'}
        switches = []
        for switch in appliance.argv('', 'headless', start_url, extra)[1:-1]:
            name, _, value = switch.partition('=')
            if name == '--enable-features' and subject.dropped_feature:
                switch = f'{name}={",".join(feature for feature in value.split(",") if feature != subject.dropped_feature)}'
            switches.append(f'{name}={replaced[name]}' if name in replaced else switch)
        self.log = work / f'stderr-{self.port}.log'
        with self.log.open('wb') as stderr:
            self.child = subprocess.Popen([*subject.executable, *switches, start_url], cwd=work,
                                          env=subject.environment | {'HOME': str(work)}, stdin=subprocess.DEVNULL,
                                          stdout=subprocess.DEVNULL, stderr=stderr, start_new_session=True)
        self.browser_url: str | None = None
        self.seen_children: set[int] = set()

    def ready(self) -> bool:
        try:
            self.browser_url = await_ready(self.child, self.port, self.log)
        except RuntimeError:
            return False
        return True

    def pages(self) -> list[dict[str, Any]]:
        return [target for target in get_json(f'http://127.0.0.1:{self.port}/json/list') if target['type'] == 'page']

    def settled_pages(self, url: str) -> list[str]:
        """The page URLs once one of them is `url`. Titles need a renderer, so they are not compared."""
        deadline = time.monotonic() + 10
        while True:
            pages = [page['url'] for page in self.pages()]
            if url in pages or time.monotonic() > deadline:
                return pages
            time.sleep(0.05)

    def session(self) -> Cdp:
        client = Cdp(self.pages()[0]['webSocketDebuggerUrl'])
        client.send('Network.enable')
        client.send('Page.enable')
        return client

    def network(self) -> list[int]:
        found = descendants(self.child.pid, self.subject.network_argument)
        return [process for process in found if alive(process)]

    def kill_network(self, fatal: int = signal.SIGKILL) -> bool:
        """Kills the network process and reports whether another one replaced it."""
        [old] = self.network()
        os.kill(old, fatal)
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline and self.child.poll() is None:
            if (found := self.network()) and old not in found:
                # The replacement is not usable until the browser has configured it.
                time.sleep(0.5)
                return self.network() == found
            time.sleep(0.05)
        return False

    def end(self, how: Signalled | None = None) -> dict[str, object]:
        """Ends the browser with a signal, or with `Browser.close` when there is none."""
        children = descendants(self.child.pid, b'')
        began = time.monotonic()
        if self.child.poll() is None:
            if how is None:
                Cdp(self.browser_url).send('Browser.close')
            elif how.group:
                os.killpg(self.child.pid, how.number)
            else:
                self.child.send_signal(how.number)
        try:
            status = self.child.wait(timeout=15)
        except subprocess.TimeoutExpired:
            status = None
        elapsed = time.monotonic() - began
        deadline = time.monotonic() + 2
        while any(map(alive, children)) and time.monotonic() < deadline:
            time.sleep(0.05)
        return {'exit_status': status, 'within_shutdown_deadline': elapsed < SHUTDOWN_DEADLINE,
                'surviving_processes': sum(map(alive, children))}

    def kill(self) -> None:
        with contextlib.suppress(ProcessLookupError):
            os.killpg(self.child.pid, signal.SIGKILL)
        self.child.wait()

    def errors(self) -> tuple[list[str], list[str]]:
        """The compared error messages, and every error line that is not one of them."""
        compared, others = [], []
        for line in self.log.read_text(errors='replace').splitlines():
            if not (match := ERROR_LINE.match(line)):
                continue
            if match[3].startswith(COMPARED_ERRORS):
                compared.append(match[3])
            else:
                others.append(line)
        return compared, others


@dataclass
class Run:
    subject: Subject
    work: Path
    origins: Origins
    launches: list[Launch]

    def launch(self, start_url: str = 'about:blank', extra: tuple[str, ...] = ()) -> Launch:
        launch = Launch(self.subject, self.work, self.origins.server_address[1], start_url, extra)
        self.launches.append(launch)
        return launch

    def ready(self, start_url: str = 'about:blank') -> Launch:
        launch = self.launch(start_url)
        if not launch.ready():
            raise RuntimeError(f'the browser did not become ready: {launch.log.read_text()}')
        return launch


@dataclass(frozen=True)
class Observation:
    shared: dict[str, object]
    """What both browsers must report alike."""
    required: dict[str, bool]
    """What the document service must satisfy whatever the frozen browser does."""


def awaited(condition: Callable[[], bool]) -> bool:
    deadline = time.monotonic() + 10
    while not condition() and time.monotonic() < deadline:
        time.sleep(0.02)
    return condition()


def navigate(client: Cdp, url: str) -> dict[str, object]:
    reply = client.send('Page.navigate', {'url': url}, timeout=10)
    return {'error': reply.get('errorText')}


def loaded(launch: Launch, path: str) -> dict[str, object]:
    client = launch.session()
    outcome = navigate(client, f'{SITE}/{path}')
    outcome['pages'] = launch.settled_pages(f'{SITE}/{path}')
    client.close()
    return outcome


def command_line(start_url: str, extra: tuple[str, ...] = ()) -> Callable[[Run], Observation]:
    def scenario(run: Run) -> Observation:
        launch = run.launch(start_url, extra)
        if not launch.ready():
            return Observation({'ready': False, 'exit_status': launch.child.poll()}, {})
        shared: dict[str, object] = {'ready': True, 'start_pages': launch.settled_pages(start_url)}
        if start_url != 'about:blank':
            shared['start_url_requested'] = awaited(lambda: '/' in run.origins.requested)
        shared['navigation'] = loaded(launch, 'after')
        shared |= launch.end()
        return Observation(shared, {})
    return scenario


def set_cookies(client: Cdp) -> None:
    for name, lifetime in (('persistent', 3600), ('session', None)):
        cookie = {'name': name, 'value': '1', 'url': f'{SITE}/'}
        if lifetime is not None:
            cookie['expires'] = int(time.time()) + lifetime
        client.send('Network.setCookie', cookie)


def cookie_names(client: Cdp) -> list[str]:
    return sorted(cookie['name'] for cookie in client.send('Network.getCookies', {'urls': [f'{SITE}/']})['cookies'])


def reopened_cookies(run: Run) -> list[str]:
    launch = run.ready()
    client = launch.session()
    names = cookie_names(client)
    client.close()
    launch.end()
    return names


def terminate_with_cookies(wait: float, how: Signalled = SIGTERM) -> Callable[[Run], Observation]:
    def scenario(run: Run) -> Observation:
        launch = run.ready()
        client = launch.session()
        navigate(client, f'{SITE}/cookies')
        set_cookies(client)
        set_before = cookie_names(client)
        client.close()
        time.sleep(wait)
        shared: dict[str, object] = {'cookies_set': set_before} | launch.end(how)
        names = reopened_cookies(run)
        if wait:
            shared['cookies_after_restart'] = names
        return Observation(shared, {f'a cookie set just before {how.number.name} is durable': 'persistent' in names})
    return scenario


def terminate_during_navigation(how: Signalled) -> Callable[[Run], Observation]:
    def scenario(run: Run) -> Observation:
        launch = run.ready()
        client = launch.session()
        client.socket.send_text(json.dumps({'id': 1000, 'method': 'Page.navigate', 'params': {'url': f'{SITE}/hang'}}))
        in_flight = awaited(lambda: '/hang' in run.origins.requested)
        return Observation({'request_in_flight': in_flight} | launch.end(how), {})
    return scenario


def terminate_after_load(how: Signalled) -> Callable[[Run], Observation]:
    def scenario(run: Run) -> Observation:
        launch = run.ready()
        loaded(launch, 'loaded')
        shared = launch.end(how)
        report = reported(launch)
        return Observation(shared | report.shared, report.required)
    return scenario


def reported(launch: Launch) -> Observation:
    compared, others = launch.errors()
    return Observation({'reported': compared}, {f'no other error line: {others}': not others
                                                  or launch.subject.network_argument != b'--network-role'})


def after_network_death(fatal: int, end: Signalled | None) -> Callable[[Run], Observation]:
    def scenario(run: Run) -> Observation:
        launch = run.ready()
        loaded(launch, 'before')
        replaced = launch.kill_network(fatal)
        shared: dict[str, object] = {'replaced': replaced}
        if replaced:
            shared['navigation'] = loaded(launch, 'after')
        shared |= launch.end(end)
        report = reported(launch)
        return Observation(shared | report.shared, report.required)
    return scenario


def during_navigation(path: str) -> Callable[[Run], Observation]:
    def scenario(run: Run) -> Observation:
        launch = run.ready()
        client = launch.session()
        client.socket.send_text(json.dumps({'id': 1000, 'method': 'Page.navigate', 'params': {'url': f'{SITE}/{path}'}}))
        messages: list[dict[str, Any]] = []

        def collect(seconds: float) -> None:
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                with contextlib.suppress(TimeoutError):
                    messages.append(client.next_message(deadline))

        collect(1)
        replaced = launch.kill_network()
        collect(2)
        shared: dict[str, object] = {
            'replaced': replaced,
            'replies': [message['result'].get('errorText') for message in messages if message.get('id') == 1000],
            'failures': [(message['params'].get('type'), message['params'].get('errorText'), message['params'].get('canceled'))
                         for message in messages if message.get('method') == 'Network.loadingFailed'],
            'pages': [page['url'] for page in launch.pages()],
        }
        client.close()
        if replaced:
            shared['next_navigation'] = loaded(launch, 'next')
        shared |= launch.end()
        report = reported(launch)
        return Observation(shared | report.shared, report.required)
    return scenario


def repeated_death(run: Run) -> Observation:
    launch = run.ready()
    replaced = 0
    while replaced < 9 and launch.kill_network():
        replaced += 1
    shared: dict[str, object] = {'replacements': replaced}
    if replaced == 9:
        shared['navigation'] = loaded(launch, 'survivor')
    shared |= launch.end()
    report = reported(launch)
    return Observation(shared | report.shared, report.required)


def cookies_across_restart(run: Run) -> Observation:
    launch = run.ready()
    client = launch.session()
    navigate(client, f'{SITE}/cookies')
    set_cookies(client)
    time.sleep(COMMIT_INTERVAL)
    shared: dict[str, object] = {'replaced': launch.kill_network()}
    if shared['replaced']:
        shared['cookies'] = cookie_names(client)
    client.close()
    shared |= launch.end()
    return Observation(shared, {})


def cache_across_restart(run: Run) -> Observation:
    launch = run.ready()
    loaded(launch, 'cached')
    loaded(launch, 'elsewhere')
    shared: dict[str, object] = {'replaced': launch.kill_network()}
    if shared['replaced']:
        shared['navigation'] = loaded(launch, 'cached')
        shared['requests_for_the_cached_page'] = run.origins.requested.count('/cached')
        loaded(launch, 'fresh')
        loaded(launch, 'cached')
        shared['requests_after_a_second_visit'] = run.origins.requested.count('/cached')
    shared |= launch.end()
    return Observation(shared, {})


UNKNOWN_SEEN = ('--no-such-switch', '--unknown-with-value=a value', '--enable-features=NoSuchFeature', '--disable-sync=1')
UNKNOWN_HOLDOUT = ('-single-dash-switch', '--variations-server-url=https://variations.launcher.test',
                   '--force-fieldtrials=Remote/Enabled/', '--no-sandbox', '--user-data-dir-suffix=x')

SEEN: dict[str, Callable[[Run], Observation]] = {
    'the appliance headless command line': command_line('about:blank'),
    'unknown switches are ignored': command_line('about:blank', UNKNOWN_SEEN),
    'SIGTERM just after setting cookies': terminate_with_cookies(0),
    'navigation after the network process is killed': after_network_death(signal.SIGKILL, None),
    'SIGTERM after the network process is killed': after_network_death(signal.SIGKILL, SIGTERM),
    'the network process is killed during an unanswered navigation': during_navigation('hang'),
    'a cached page after the network process is killed': cache_across_restart,
    'SIGINT after a page load': terminate_after_load(SIGINT),
    'SIGHUP after a page load': terminate_after_load(SIGHUP),
    'SIGINT to the whole process group': terminate_after_load(Signalled(signal.SIGINT, group=True)),
}
HOLDOUT: dict[str, Callable[[Run], Observation]] = {
    'a start URL ends the appliance command line': command_line(START_URL),
    'other unknown switches are ignored': command_line('about:blank', UNKNOWN_HOLDOUT),
    'SIGTERM during an unanswered navigation': terminate_during_navigation(SIGTERM),
    'SIGTERM to the whole process group': terminate_after_load(Signalled(signal.SIGTERM, group=True)),
    'SIGHUP to the whole process group': terminate_after_load(Signalled(signal.SIGHUP, group=True)),
    'SIGINT during an unanswered navigation': terminate_during_navigation(SIGINT),
    'SIGHUP during an unanswered navigation': terminate_during_navigation(SIGHUP),
    'SIGINT just after setting cookies': terminate_with_cookies(0, SIGINT),
    'SIGHUP just after setting cookies': terminate_with_cookies(0, SIGHUP),
    'SIGINT after the network process is killed': after_network_death(signal.SIGKILL, SIGINT),
    'SIGTERM after the cookie commit interval': terminate_with_cookies(COMMIT_INTERVAL),
    'SIGTERM after the network process aborts': after_network_death(signal.SIGABRT, SIGTERM),
    'the network process is killed during a response body': during_navigation('half'),
    'the network process is killed nine times': repeated_death,
    'committed cookies after the network process is killed': cookies_across_restart,
}


def observe(subject: Subject, scenario: Callable[[Run], Observation]) -> Observation:
    with tempfile.TemporaryDirectory() as directory, serving_origins() as origins:
        run = Run(subject, Path(directory), origins, [])
        try:
            return scenario(run)
        except Exception:
            logs = [launch.log.read_text(errors='replace')[-2000:] for launch in run.launches]
            return Observation({'failed': traceback.format_exc()}, {f'stderr: {logs}': False})
        finally:
            for launch in run.launches:
                launch.kill()


def compare(reference: Subject, candidate: Subject, scenarios: dict[str, Callable[[Run], Observation]]) -> None:
    failures = []
    for name, scenario in scenarios.items():
        expected = observe(reference, scenario)
        actual = observe(candidate, scenario)
        if 'failed' in expected.shared:
            raise RuntimeError(f'{name}: the reference could not be observed: {expected}')
        differences = {key: (expected.shared.get(key), actual.shared.get(key))
                       for key in expected.shared.keys() | actual.shared.keys()
                       if expected.shared.get(key) != actual.shared.get(key)}
        unmet = [requirement for requirement, met in actual.required.items() if not met]
        if differences or unmet:
            failures.append(name)
            print(f'DIFF {name}: (reference, candidate)={differences} unmet={unmet}')
        else:
            print(f'ok   {name}: {json.dumps(actual.shared, sort_keys=True)}')
    if failures:
        raise SystemExit(f'{len(failures)} of {len(scenarios)} launcher scenarios differ: {", ".join(failures)}')
    print(f'{len(scenarios)} of {len(scenarios)} launcher scenarios match')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('lane', choices=('seen', 'holdout'), help='the scenario set to compare')
    parser.add_argument('chrome', type=Path, help='the extracted Hydrogen browser executable')
    parser.add_argument('candidate', type=Path, help='the built document_service executable')
    args = parser.parse_args()
    chrome = args.chrome.resolve(strict=True)
    service = args.candidate.resolve(strict=True)
    anchor = ROOT / 'crates/asm-headless-fetch/data/rsa-root.der'
    reference = Subject([str(chrome), '--no-sandbox'], {'LD_LIBRARY_PATH': str(chrome.parent / 'lib'), 'PATH': '/usr/bin:/bin'},
                        b'network.mojom.NetworkService', dropped_feature='NetworkServiceInProcess2')
    candidate = Subject([str(service), str(anchor)], {'PATH': '/usr/bin:/bin'}, b'--network-role')
    compare(reference, candidate, SEEN if args.lane == 'seen' else HOLDOUT)


if __name__ == '__main__':
    run_interruptible(main)
