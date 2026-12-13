"""Compare the browser diagnostics of the frozen browser and the document service: the startup
trace file, the DevTools banner and the error lines on stderr.

Run inside a network namespace that owns its loopback interface.
"""

import argparse
from collections.abc import Callable, Iterator
import contextlib
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import signal
import socket
import socketserver
import stat
import subprocess
import sys
import tempfile
import threading
import time
from typing import Any
import urllib.request

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from cdp import Cdp
from witness_signals import run_interruptible

ERROR_LINE = re.compile(r'^\[(\d+):(\d+):\d{4}/\d{6}\.\d{6}:ERROR:[^\]]+:\d+\] (.*)$')
COMPARED_ERRORS = ('Startup tracing failed: ', 'Network service crashed or was terminated', 'Network service session failed')
ENTRY = 'Startup.BrowserMainEntryPoint'
STALE = b'stale' * 100_000
PAGE = b'<title>witness</title>'


class SocksOrigin(socketserver.BaseRequestHandler):
    """A SOCKS5 relay that answers every plaintext request itself."""

    def handle(self) -> None:
        stream = self.request.makefile('rb')
        _, methods = stream.read(2)
        stream.read(methods)
        self.request.sendall(b'\x05\x00')
        _, _, _, address_type = stream.read(4)
        length = {1: 4, 4: 16}.get(address_type) or stream.read(1)[0]
        stream.read(length + 2)
        self.request.sendall(b'\x05\x00\x00\x01' + bytes(6))
        if stream.peek(1)[:1] == b'\x16':
            return
        while stream.readline() not in (b'\r\n', b''):
            pass
        self.request.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n'
                             + f'Content-Length: {len(PAGE)}\r\n\r\n'.encode() + PAGE)


class Relay(socketserver.ThreadingTCPServer):
    daemon_threads = True
    allow_reuse_address = True


@contextlib.contextmanager
def serving_relay() -> Iterator[int]:
    """Yields the port of a relay that serves until the block ends."""
    with Relay(('127.0.0.1', 0), SocksOrigin) as relay:
        thread = threading.Thread(target=relay.serve_forever)
        thread.start()
        try:
            yield relay.server_address[1]
        finally:
            relay.shutdown()
            thread.join()


@dataclass(frozen=True)
class Appears:
    """Wait for the trace file while the browser runs; it must show up between the bounds."""
    earliest: float
    latest: float


@dataclass(frozen=True)
class Sleep:
    seconds: float


@dataclass(frozen=True)
class Scenario:
    name: str
    writes_file: bool
    wait: Appears | Sleep = Sleep(1)
    categories: str | None = 'startup,toplevel'
    duration: str | None = None
    trace_path: str = '{work}/startup.json'
    stale_file: bool = False
    end: int | None = None
    """A signal that ends the browser instead of `Browser.close`."""
    network_signal: int | None = None


SEEN = (
    Scenario('the appliance switches', True, Appears(1.5, 6), duration='2'),
    Scenario('close before expiry', True, duration='30'),
    Scenario('duration zero records until close', True, Sleep(7), duration='0'),
    Scenario('a trace file without --trace-startup', False, Sleep(3), categories=None, duration='1'),
    Scenario('a missing directory', False, Sleep(2.5), duration='1', trace_path='{work}/no/such/trace.json'),
    Scenario('the network process is killed', False, categories=None, network_signal=signal.SIGKILL),
)
HOLDOUT = (
    Scenario('the startup category alone', True, Appears(0.5, 5), categories='startup', duration='1'),
    Scenario('an absent duration records until close', True, Sleep(7)),
    Scenario('an unparseable duration', True, Appears(4, 9), duration='soon'),
    Scenario('a negative duration records until close', True, Sleep(7), duration='-3'),
    Scenario('a stale world-readable file', True, Sleep(3), duration='1', stale_file=True),
    Scenario('a relative trace path', True, Appears(0.5, 5), duration='1', trace_path='startup.json'),
    Scenario('SIGTERM before expiry', False, duration='30', end=signal.SIGTERM),
    Scenario('the network process aborts', False, categories=None, network_signal=signal.SIGABRT),
)


def free_port() -> int:
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', 0))
        return listener.getsockname()[1]


def descendants(root: int, argument: bytes) -> list[int]:
    parents: dict[int, int] = {}
    for process in Path('/proc').iterdir():
        if process.name.isdigit():
            with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                parents[int(process.name)] = int((process / 'stat').read_bytes().rpartition(b')')[2].split()[1])
    found = []
    for process in parents:
        ancestor = parents.get(process)
        while ancestor and ancestor != root:
            ancestor = parents.get(ancestor)
        if ancestor == root:
            with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                if argument in (Path('/proc') / str(process) / 'cmdline').read_bytes():
                    found.append(process)
    return found


def monotonic_us() -> int:
    return time.clock_gettime_ns(time.CLOCK_MONOTONIC) // 1000


def get_json(url: str) -> Any:
    with urllib.request.urlopen(url, timeout=1) as response:
        return json.load(response)


@dataclass(frozen=True)
class Subject:
    name: str
    command: Callable[[Path, list[str]], list[str]]
    environment: dict[str, str]
    network_argument: bytes


def await_ready(child: subprocess.Popen[bytes], port: int, log: Path) -> str:
    """Waits for `/json/version` and for the banner, which the document service prints once started."""
    deadline = time.monotonic() + 30
    while True:
        with contextlib.suppress(OSError):
            url = get_json(f'http://127.0.0.1:{port}/json/version')['webSocketDebuggerUrl']
            if b'DevTools listening on ' in log.read_bytes():
                return url
        if child.poll() is not None or time.monotonic() > deadline:
            raise RuntimeError(f'the browser did not become ready: exit {child.poll()}: {log.read_text()}')
        time.sleep(0.02)


def summarize_trace(path: Path, scenario: Scenario, browser: int, network: int, window: tuple[int, int]) -> dict[str, object]:
    trace = json.loads(path.read_bytes())
    events = trace['traceEvents']
    requested = set(scenario.categories.split(','))
    timed = [event for event in events if event['ph'] != 'M' and event['cat'] != '__metadata']
    # The frozen browser backdates its process load-time spans, so only the entry point and
    # the network process's events anchor the clock.
    anchored = [event for event in timed if event['name'] == ENTRY or event['pid'] == network]
    names = {(event['pid'], event['name'], event['args'].get('name')) for event in events if event['ph'] == 'M'}
    return {
        'top_level': sorted(trace),
        'clock_domain': trace['metadata'].get('clock-domain'),
        'every_event_has_the_common_fields': all({'name', 'cat', 'ph', 'pid', 'tid', 'ts'} <= event.keys() for event in events),
        'recorded_categories': sorted(requested & {name for event in timed for name in event['cat'].split(',')}),
        'only_requested_categories': all(requested & set(event['cat'].split(',')) for event in timed),
        'browser_named': (browser, 'process_name', 'Browser') in names,
        'browser_main_thread_named': any(event['ph'] == 'M' and event['pid'] == event['tid'] == browser
                                         and event['args'].get('name') == 'CrBrowserMain' for event in events),
        'network_named': (network, 'process_name', 'Service: network.mojom.NetworkService') in names,
        'main_entry_from_browser': any(event['name'] == ENTRY and event['pid'] == browser for event in timed),
        'network_events': any(event['pid'] == network for event in timed) if 'toplevel' in requested else None,
        'monotonic_timestamps': bool(anchored) and all(window[0] <= event['ts'] <= window[1] for event in anchored),
        'mode': oct(stat.S_IMODE(path.stat().st_mode)),
    }


def observe(subject: Subject, scenario: Scenario) -> tuple[dict[str, object], dict[str, object]]:
    """Returns the observations both browsers must share and those recorded without comparison."""
    with tempfile.TemporaryDirectory() as directory, serving_relay() as relay_port:
        work = Path(directory)
        port = free_port()
        written = scenario.trace_path.format(work=work)
        trace = work / written
        switches = [f'--remote-debugging-port={port}', f'--user-data-dir={work}/profile', f'--disk-cache-dir={work}/cache',
                    f'--proxy-server=socks5://127.0.0.1:{relay_port}', '--proxy-bypass-list=<-loopback>',
                    '--metrics-recording-only', '--disable-breakpad',
                    '--trace-startup-format=json', f'--trace-startup-file={written}']
        if scenario.categories is not None:
            switches.append(f'--trace-startup={scenario.categories}')
        if scenario.duration is not None:
            switches.append(f'--trace-startup-duration={scenario.duration}')
        if scenario.stale_file:
            trace.write_bytes(STALE)
            trace.chmod(0o644)
        log = work / 'stderr.log'
        began = time.monotonic()
        window_start = monotonic_us()
        with log.open('wb') as stderr:
            child = subprocess.Popen(subject.command(work, switches), cwd=work, env=subject.environment | {'HOME': str(work)},
                                     stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=stderr, start_new_session=True)
        try:
            browser_url = await_ready(child, port, log)
            [network] = descendants(child.pid, subject.network_argument)
            page = next(target for target in get_json(f'http://127.0.0.1:{port}/json/list') if target['url'] == 'about:blank')
            if scenario.network_signal is None:
                Cdp(page['webSocketDebuggerUrl']).send('Page.navigate', {'url': 'http://127.0.0.1:9/witness'})
            else:
                os.kill(network, scenario.network_signal)
            shared: dict[str, object] = {}
            match scenario.wait:
                case Appears(earliest, latest):
                    while not trace.exists() and time.monotonic() - began < latest:
                        time.sleep(0.05)
                    elapsed = time.monotonic() - began
                    shared['written_while_running'] = trace.exists() and earliest <= elapsed <= latest
                case Sleep(seconds):
                    time.sleep(seconds)
                    shared['written_while_running'] = trace.exists() and (not scenario.stale_file or trace.stat().st_size != len(STALE))
            if scenario.end is None:
                Cdp(browser_url).send('Browser.close')
            else:
                child.send_signal(scenario.end)
            status = child.wait(timeout=15)
        finally:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(child.pid, signal.SIGKILL)
            child.wait()
        stderr_text = log.read_text(errors='replace')
        banners = re.findall(r'\n?^DevTools listening on (ws://\S+)$', stderr_text, re.MULTILINE)
        errors = [match for line in stderr_text.splitlines() if (match := ERROR_LINE.match(line))]
        reported = [match for match in errors if match[3].startswith(COMPARED_ERRORS)]
        shared |= {
            'banner_is_the_browser_url': banners == [browser_url],
            'banner_follows_a_blank_line': '\nDevTools listening on ' in stderr_text,
            'errors': [match[3].split(' (')[0].split(',')[0].replace(str(work), '{work}') for match in reported],
            'errors_come_from_the_browser_process': all(int(match[1]) == child.pid for match in reported),
            'trace': summarize_trace(trace, scenario, child.pid, network, (window_start, monotonic_us()))
            if trace.is_file() else None,
        }
        unshared = {'exit_status': status, 'error_lines': [match[0] for match in errors]}
        if scenario.end is None and scenario.network_signal is None:
            shared['exit_status'] = status
        return shared, unshared


def compare(reference: Subject, candidate: Subject, scenarios: tuple[Scenario, ...]) -> None:
    failures = []
    for scenario in scenarios:
        expected, expected_unshared = observe(reference, scenario)
        actual, actual_unshared = observe(candidate, scenario)
        if (expected['trace'] is not None) is not scenario.writes_file:
            raise RuntimeError(f'{scenario.name}: the reference did not behave as the scenario assumes: {expected}')
        differences = {key: (expected.get(key), actual.get(key)) for key in expected.keys() | actual.keys()
                       if expected.get(key) != actual.get(key)}
        unexplained = [line for line in actual_unshared['error_lines'] if not any(prefix in line for prefix in COMPARED_ERRORS)]
        if differences or unexplained:
            failures.append(scenario.name)
            print(f'DIFF {scenario.name}: (reference, candidate)={differences} unexplained={unexplained}')
        else:
            print(f'ok   {scenario.name}: {json.dumps(actual, sort_keys=True)}')
        if scenario.end is not None or scenario.network_signal is not None:
            print(f'     not compared: exit status reference={expected_unshared["exit_status"]} '
                  f'candidate={actual_unshared["exit_status"]}')
    if failures:
        raise SystemExit(f'{len(failures)} of {len(scenarios)} scenarios differ: {", ".join(failures)}')
    print(f'{len(scenarios)} of {len(scenarios)} scenarios match')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('lane', choices=('seen', 'holdout'), help='the scenario set to compare')
    parser.add_argument('chrome', type=Path, help='the extracted Hydrogen browser executable')
    parser.add_argument('candidate', type=Path, help='the built document_service executable')
    args = parser.parse_args()
    chrome = args.chrome.resolve(strict=True)
    service = args.candidate.resolve(strict=True)
    anchor = ROOT / 'crates/asm-headless-fetch/data/rsa-root.der'
    reference = Subject('hydrogen', lambda _work, switches: [
        str(chrome), '--headless=new', '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--no-sandbox',
        *switches, 'about:blank',
    ], {'LD_LIBRARY_PATH': str(chrome.parent / 'lib'), 'PATH': '/usr/bin:/bin'}, b'network.mojom.NetworkService')
    candidate = Subject('manganese', lambda _work, switches: [str(service), str(anchor), *switches],
                        {'PATH': '/usr/bin:/bin'}, b'--network-role')
    compare(reference, candidate, SEEN if args.lane == 'seen' else HOLDOUT)


if __name__ == '__main__':
    run_interruptible(main)
